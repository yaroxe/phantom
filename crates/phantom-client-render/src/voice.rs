//! Proximity Voice Chat: lightweight 16 kHz G.711 µ-law capture and 3D spatial playback
//! over `cpal`, carried through the existing `CustomPayload` play channel (`phantom:voice`)
//! so it works seamlessly over LAN and Playit.gg without extra ports.

pub const CHANNEL: &str = "phantom:voice";
pub const SAMPLE_RATE: u32 = 16_000;
pub const FRAME_SAMPLES: usize = 320; // 20 ms at 16 kHz
pub const MAX_DISTANCE: f32 = 36.0;

#[inline]
pub fn mu_encode(sample: i16) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 32635;
    let mut pcm = i32::from(sample);
    let sign = if pcm < 0 {
        pcm = -pcm;
        0x80
    } else {
        0
    };
    if pcm > CLIP {
        pcm = CLIP;
    }
    pcm += BIAS;
    let mut exp = 7i32;
    let mut mask = 0x4000;
    while (pcm & mask) == 0 && exp > 0 {
        exp -= 1;
        mask >>= 1;
    }
    let mantissa = (pcm >> (exp + 3)) & 0x0f;
    !(sign | (exp << 4) | mantissa) as u8
}

#[inline]
pub fn mu_decode(ulaw: u8) -> i16 {
    let u = !ulaw;
    let sign = u & 0x80;
    let exp = ((u >> 4) & 0x07) as i32;
    let mantissa = i32::from(u & 0x0f);
    let mut sample = ((mantissa << 3) + 0x84) << exp;
    sample -= 0x84;
    if sign != 0 {
        (-sample) as i16
    } else {
        sample as i16
    }
}

#[cfg(feature = "audio")]
mod imp {
    use super::{FRAME_SAMPLES, MAX_DISTANCE, SAMPLE_RATE, mu_decode, mu_encode};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::{
        collections::{HashMap, VecDeque},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        time::Instant,
    };

    struct SpeakerBuffer {
        samples: VecDeque<f32>,
        pos: [f64; 3],
        last_heard: Instant,
        resample_pos: f64,
        last_sample: f32,
    }

    impl SpeakerBuffer {
        fn new(pos: [f64; 3]) -> Self {
            Self {
                samples: VecDeque::with_capacity(SAMPLE_RATE as usize / 2),
                pos,
                last_heard: Instant::now(),
                resample_pos: 0.0,
                last_sample: 0.0,
            }
        }
    }

    struct PlaybackState {
        speakers: HashMap<i32, SpeakerBuffer>,
        listener_pos: [f64; 3],
        listener_yaw_rad: f32,
    }

    impl Default for PlaybackState {
        fn default() -> Self {
            Self {
                speakers: HashMap::new(),
                listener_pos: [0.0; 3],
                listener_yaw_rad: 0.0,
            }
        }
    }

    pub struct VoiceChat {
        talking: Arc<AtomicBool>,
        outgoing: Arc<Mutex<VecDeque<Vec<u8>>>>,
        playback: Arc<Mutex<PlaybackState>>,
        input_stream: Option<cpal::Stream>,
        output_stream: Option<cpal::Stream>,
        input_tried: bool,
        output_tried: bool,
        pub available: bool,
    }

    impl Default for VoiceChat {
        fn default() -> Self {
            Self {
                talking: Arc::new(AtomicBool::new(false)),
                outgoing: Arc::new(Mutex::new(VecDeque::with_capacity(16))),
                playback: Arc::new(Mutex::new(PlaybackState::default())),
                input_stream: None,
                output_stream: None,
                input_tried: false,
                output_tried: false,
                available: true,
            }
        }
    }

    impl VoiceChat {
        pub fn set_talking(&mut self, active: bool) {
            self.talking.store(active, Ordering::Relaxed);
            if active && !self.input_tried {
                self.init_input();
            }
        }

        pub fn set_listener(&self, pos: [f64; 3], yaw_deg: f32) {
            if let Ok(mut st) = self.playback.lock() {
                st.listener_pos = pos;
                st.listener_yaw_rad = yaw_deg.to_radians();
            }
        }

        pub fn drain_outgoing(&self) -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            if let Ok(mut q) = self.outgoing.lock() {
                while let Some(pkt) = q.pop_front() {
                    out.push(pkt);
                }
            }
            out
        }

        pub fn push_incoming(&mut self, speaker_id: i32, pos: [f64; 3], ulaw_bytes: &[u8]) {
            if ulaw_bytes.is_empty() {
                return;
            }
            if !self.output_tried {
                self.init_output();
            }
            if let Ok(mut st) = self.playback.lock() {
                let buf = st
                    .speakers
                    .entry(speaker_id)
                    .or_insert_with(|| SpeakerBuffer::new(pos));
                buf.pos = pos;
                buf.last_heard = Instant::now();
                // Cap jitter buffer at ~250ms to prevent drift/latency buildup
                let max_buf = (SAMPLE_RATE as usize) / 4;
                if buf.samples.len() > max_buf {
                    let drop_n = buf.samples.len() - max_buf / 2;
                    buf.samples.drain(..drop_n);
                }
                for &b in ulaw_bytes {
                    buf.samples.push_back(f32::from(mu_decode(b)) / 32768.0);
                }
            }
        }

        pub fn active_speakers(&self) -> usize {
            if let Ok(st) = self.playback.lock() {
                let now = Instant::now();
                st.speakers
                    .values()
                    .filter(|s| now.duration_since(s.last_heard).as_millis() < 350)
                    .count()
            } else {
                0
            }
        }

        pub fn active_speaker_ids(&self) -> Vec<i32> {
            if let Ok(st) = self.playback.lock() {
                let now = Instant::now();
                st.speakers
                    .iter()
                    .filter(|(_, s)| now.duration_since(s.last_heard).as_millis() < 350)
                    .map(|(&id, _)| id)
                    .collect()
            } else {
                Vec::new()
            }
        }

        fn init_input(&mut self) {
            self.input_tried = true;
            let host = cpal::default_host();
            let Some(device) = host.default_input_device() else {
                self.available = false;
                return;
            };
            let Ok(supported) = device.default_input_config() else {
                self.available = false;
                return;
            };
            let in_rate = supported.sample_rate().0;
            let channels = usize::from(supported.channels()).max(1);
            let talking = Arc::clone(&self.talking);
            let outgoing = Arc::clone(&self.outgoing);
            let mut accum: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 2);
            let mut phase: f64 = 0.0;
            let step = f64::from(SAMPLE_RATE) / f64::from(in_rate.max(1));

            let config: cpal::StreamConfig = supported.into();
            let err_fn = |err| log::debug!("Voice input error: {err}");

            let stream = match device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    if !talking.load(Ordering::Relaxed) {
                        accum.clear();
                        return;
                    }
                    for frame in data.chunks(channels) {
                        let mono = frame.iter().copied().sum::<f32>() / channels as f32;
                        phase += step;
                        if phase >= 1.0 {
                            phase -= 1.0;
                            accum.push(mono);
                            if accum.len() >= FRAME_SAMPLES {
                                let mut encoded = Vec::with_capacity(FRAME_SAMPLES);
                                for s in accum.drain(..FRAME_SAMPLES) {
                                    let i = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                                    encoded.push(mu_encode(i));
                                }
                                if let Ok(mut q) = outgoing.lock() {
                                    if q.len() >= 16 {
                                        q.pop_front();
                                    }
                                    q.push_back(encoded);
                                }
                            }
                        }
                    }
                },
                err_fn,
                None,
            ) {
                Ok(s) => s,
                Err(e) => {
                    log::debug!("Failed to open voice input stream: {e}");
                    self.available = false;
                    return;
                }
            };
            if stream.play().is_ok() {
                self.input_stream = Some(stream);
            }
        }

        fn init_output(&mut self) {
            self.output_tried = true;
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                return;
            };
            let Ok(supported) = device.default_output_config() else {
                return;
            };
            let out_rate = supported.sample_rate().0;
            let channels = usize::from(supported.channels()).max(1);
            let ratio = f64::from(SAMPLE_RATE) / f64::from(out_rate.max(1));
            let playback = Arc::clone(&self.playback);
            let config: cpal::StreamConfig = supported.into();
            let err_fn = |err| log::debug!("Voice output error: {err}");

            let stream = match device.build_output_stream(
                &config,
                move |output: &mut [f32], _| {
                    output.fill(0.0);
                    let Ok(mut st) = playback.lock() else {
                        return;
                    };
                    let lpos = st.listener_pos;
                    let yaw = st.listener_yaw_rad;
                    // Right vector in Minecraft coords (+X east, +Z south, yaw=0 faces +Z)
                    let right_x = -yaw.cos();
                    let right_z = -yaw.sin();
                    let now = Instant::now();
                    st.speakers
                        .retain(|_, s| now.duration_since(s.last_heard).as_secs_f32() < 2.0);

                    for sp in st.speakers.values_mut() {
                        if sp.samples.is_empty() {
                            continue;
                        }
                        let dx = (sp.pos[0] - lpos[0]) as f32;
                        let dy = (sp.pos[1] - lpos[1]) as f32;
                        let dz = (sp.pos[2] - lpos[2]) as f32;
                        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                        if dist >= MAX_DISTANCE {
                            // Consume samples without playing
                            let advance = (output.len() / channels) as f64 * ratio;
                            let drop_n = (advance as usize).min(sp.samples.len());
                            sp.samples.drain(..drop_n);
                            continue;
                        }
                        let atten = (1.0 - dist / MAX_DISTANCE).powi(2) * 1.4;
                        let pan = if dist > 0.25 {
                            ((dx * right_x + dz * right_z) / dist).clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let gain_l = atten * ((1.0 - pan) * 0.5).sqrt();
                        let gain_r = atten * ((1.0 + pan) * 0.5).sqrt();

                        for frame in output.chunks_mut(channels) {
                            sp.resample_pos += ratio;
                            while sp.resample_pos >= 1.0 {
                                sp.resample_pos -= 1.0;
                                if let Some(s) = sp.samples.pop_front() {
                                    sp.last_sample = s;
                                } else {
                                    sp.last_sample *= 0.9;
                                }
                            }
                            let s = sp.last_sample;
                            if channels == 1 {
                                frame[0] = (frame[0] + s * atten).clamp(-1.0, 1.0);
                            } else {
                                frame[0] = (frame[0] + s * gain_l).clamp(-1.0, 1.0);
                                frame[1] = (frame[1] + s * gain_r).clamp(-1.0, 1.0);
                            }
                        }
                    }
                },
                err_fn,
                None,
            ) {
                Ok(s) => s,
                Err(e) => {
                    log::debug!("Failed to open voice output stream: {e}");
                    return;
                }
            };
            if stream.play().is_ok() {
                self.output_stream = Some(stream);
            }
        }
    }
}

#[cfg(not(feature = "audio"))]
mod imp {
    #[derive(Default)]
    pub struct VoiceChat {
        pub available: bool,
    }
    impl VoiceChat {
        pub fn set_talking(&mut self, _active: bool) {}
        pub fn set_listener(&self, _pos: [f64; 3], _yaw_deg: f32) {}
        pub fn drain_outgoing(&self) -> Vec<Vec<u8>> {
            Vec::new()
        }
        pub fn push_incoming(&mut self, _speaker_id: i32, _pos: [f64; 3], _ulaw_bytes: &[u8]) {}
        pub fn active_speakers(&self) -> usize {
            0
        }
        pub fn active_speaker_ids(&self) -> Vec<i32> {
            Vec::new()
        }
    }
}

pub use imp::VoiceChat;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ulaw_round_trip_preserves_sign_and_range() {
        for &v in &[-20000i16, -4000, -500, 0, 500, 4000, 20000] {
            let dec = mu_decode(mu_encode(v));
            assert!(
                (i32::from(dec) - i32::from(v)).abs() <= (i32::from(v.abs()) / 12).max(16),
                "v={v}, dec={dec}"
            );
        }
    }
}
