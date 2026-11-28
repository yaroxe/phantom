//! Proximity Voice Chat + P2P UDP Punch-Through + Waypoints gameplay wiring:
//! - Respects `settings.extras.voice_chat`, `settings.extras.p2p_udp`, and `settings.extras.waypoints`.
//! - Server/LAN host relays `phantom:voice` and `phantom:p2p` peer endpoints.
//! - Client prefers direct P2P UDP when punched, falling back seamlessly to `CustomPayload`.

use super::{Game, Screen, lan::LanHost};
use phantom_client::{
    p2p::CHANNEL as P2P_CHANNEL,
    voice::{CHANNEL, MAX_DISTANCE},
};
use phantom_protocol::packets::{
    configuration::CustomPayload,
    play::{Clientbound, Serverbound},
};
use std::net::SocketAddr;
use winit::keyboard::KeyCode;

impl Game<'_> {
    /// Handle `V` (Push-to-Talk) and `M` (Mute toggle) while playing.
    pub(super) fn voice_key(&mut self, key: KeyCode, pressed: bool) {
        if !self.settings.extras.voice_chat {
            self.voice_ptt = false;
            self.voice.set_talking(false);
            return;
        }
        let playing = self.screen == Screen::Playing
            && self.title.is_none()
            && self.sign_edit.is_none()
            && self.book.is_none()
            && !self.dialog_open();

        if !playing {
            if !pressed && key == KeyCode::KeyV {
                self.voice_ptt = false;
                self.voice.set_talking(false);
            }
            return;
        }

        match key {
            KeyCode::KeyV => {
                self.voice_ptt = pressed;
                self.voice.set_talking(pressed && !self.voice_muted);
            }
            KeyCode::KeyM if pressed => {
                self.voice_muted = !self.voice_muted;
                if self.voice_muted {
                    self.voice_ptt = false;
                    self.voice.set_talking(false);
                }
                let msg = if self.voice_muted {
                    "Голосовой чат: микрофон выключен [M]"
                } else {
                    "Голосовой чат: микрофон включён (удерживайте [V] для разговора)"
                };
                self.system_message(phantom_client::text::Text::literal(msg));
            }
            _ => {}
        }
    }

    /// Handle `N` key to place or clear a personal waypoint at the player's current position.
    pub(super) fn waypoint_key(&mut self, key: KeyCode, pressed: bool) {
        if !pressed || key != KeyCode::KeyN || !self.settings.extras.waypoints {
            return;
        }
        let playing = self.screen == Screen::Playing
            && self.title.is_none()
            && self.sign_edit.is_none()
            && self.book.is_none()
            && !self.dialog_open();
        if !playing {
            return;
        }
        if self.custom_waypoint.is_some() {
            self.custom_waypoint = None;
            self.system_message(phantom_client::text::Text::literal("Метка удалена [N]"));
        } else if let Some(p) = &self.player {
            self.custom_waypoint = Some(([p.position.x, p.position.y, p.position.z], self.dim));
            let msg = format!(
                "Метка установлена: {} {} {} [N]",
                p.position.x.round() as i32,
                p.position.y.round() as i32,
                p.position.z.round() as i32
            );
            self.system_message(phantom_client::text::Text::literal(msg));
        }
    }

    /// Save the player's death coordinates automatically when `extras.waypoints` is enabled.
    pub(super) fn record_death_waypoint(&mut self) {
        if !self.settings.extras.waypoints {
            return;
        }
        if let Some(p) = &self.player {
            self.death_waypoint = Some(([p.position.x, p.position.y, p.position.z], self.dim));
        }
    }

    /// Server/LAN host: relay a guest's voice frame to all other nearby guests in the same dimension.
    pub(super) fn guest_voice(&self, host: &LanHost, conn: u32, data: &[u8]) {
        if data.is_empty() || data.len() > 2048 {
            return;
        }
        let Some(sender) = host.hub.guest(conn) else {
            return;
        };
        let sender_id = sender.entity_id;
        let sender_pos = sender.position;
        let sender_dim = &sender.dimension;
        let max_dist_sq = f64::from(MAX_DISTANCE + 12.0).powi(2);

        let mut payload = Vec::with_capacity(4 + data.len());
        payload.extend_from_slice(&sender_id.to_be_bytes());
        payload.extend_from_slice(data);

        let encoded = Clientbound::CustomPayload(CustomPayload {
            channel: CHANNEL.into(),
            data: payload,
        })
        .encode();

        for g in &host.hub.guests {
            if g.conn != conn && g.dimension == *sender_dim {
                let dx = g.position[0] - sender_pos[0];
                let dy = g.position[1] - sender_pos[1];
                let dz = g.position[2] - sender_pos[2];
                if dx * dx + dy * dy + dz * dz <= max_dist_sq {
                    g.sender.send(encoded.clone());
                }
            }
        }
    }

    /// Server/LAN host: exchange a guest's public UDP `SocketAddr` with all other guests.
    pub(super) fn guest_p2p(&mut self, host: &LanHost, conn: u32, data: &[u8]) {
        let Ok(addr_str) = std::str::from_utf8(data) else {
            return;
        };
        if addr_str.parse::<SocketAddr>().is_err() {
            return;
        }
        let Some(sender) = host.hub.guest(conn) else {
            return;
        };
        let sender_id = sender.entity_id;
        let mut out = Vec::with_capacity(4 + addr_str.len());
        out.extend_from_slice(&sender_id.to_be_bytes());
        out.extend_from_slice(addr_str.as_bytes());
        let encoded = Clientbound::CustomPayload(CustomPayload {
            channel: P2P_CHANNEL.into(),
            data: out,
        })
        .encode();
        for g in &host.hub.guests {
            if g.conn != conn {
                g.sender.send(encoded.clone());
            }
        }
    }

    /// Client: receive a peer's public UDP `SocketAddr` for P2P NAT punch-through.
    pub(super) fn remote_p2p(&mut self, data: &[u8]) {
        if !self.settings.extras.p2p_udp || !self.settings.extras.voice_chat || data.len() <= 4 {
            return;
        }
        let peer_id = i32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        if let Ok(addr_str) = std::str::from_utf8(&data[4..]) {
            if let Ok(addr) = addr_str.parse::<SocketAddr>() {
                self.p2p.add_peer(peer_id, addr);
            }
        }
    }

    /// Client: receive another player's voice frame and place it at their 3D position.
    pub(super) fn remote_voice(&mut self, data: &[u8]) {
        if !self.settings.extras.voice_chat || data.len() <= 4 {
            return;
        }
        let speaker_id = i32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        self.push_speaker_audio(speaker_id, &data[4..]);
    }

    fn push_speaker_audio(&mut self, speaker_id: i32, ulaw: &[u8]) {
        let pos = self
            .mobs
            .iter()
            .find(|m| !m.removed && m.id as i32 == speaker_id)
            .map(|m| [m.position.x, m.position.y + f64::from(m.eye_height()), m.position.z])
            .or_else(|| {
                self.player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y + 1.62, p.position.z])
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        self.voice.push_incoming(speaker_id, pos, ulaw);
    }

    /// Client tick: update P2P UDP transport, listener ear position/yaw, and flush outgoing audio.
    pub(super) fn tick_voice(&mut self) {
        if !self.settings.extras.voice_chat {
            if self.voice_ptt {
                self.voice_ptt = false;
                self.voice.set_talking(false);
            }
            self.p2p.stop();
            return;
        }

        if let Some(p) = &self.player {
            self.voice
                .set_listener([p.position.x, p.position.y + 1.62, p.position.z], p.yaw);
        }

        // Direct P2P UDP STUN & hole-punching
        if self.settings.extras.p2p_udp {
            if let Some(r) = self.remote.as_ref().filter(|r| r.joined && r.entity_id != 0) {
                self.p2p.start(r.entity_id);
                if let Some(addr) = self.p2p.take_announce_addr() {
                    self.send(Serverbound::CustomPayload(CustomPayload {
                        channel: P2P_CHANNEL.into(),
                        data: addr.to_string().into_bytes(),
                    }));
                }
            }
            for (speaker_id, ulaw) in self.p2p.poll() {
                self.push_speaker_audio(speaker_id, &ulaw);
            }
        } else {
            self.p2p.stop();
        }

        let playing = self.screen == Screen::Playing && self.title.is_none();
        if !playing && self.voice_ptt {
            self.voice_ptt = false;
            self.voice.set_talking(false);
        }
        if self.voice_ptt && !self.voice_muted {
            for frame in self.voice.drain_outgoing() {
                // Prefer direct P2P UDP if punched; fall back to TCP CustomPayload otherwise.
                let sent_p2p = self.settings.extras.p2p_udp && self.p2p.send_voice(&frame);
                if !sent_p2p {
                    self.send(Serverbound::CustomPayload(CustomPayload {
                        channel: CHANNEL.into(),
                        data: frame,
                    }));
                }
            }
        }
    }

    /// Resolve a speaker's display name for the Voice Chat HUD.
    pub(super) fn speaker_name(&self, speaker_id: i32) -> String {
        if let Some(r) = self.remote.as_ref() {
            if let Some(uuid) = r.level_players.get(&speaker_id) {
                if let Some(name) = r.players.get(uuid) {
                    return name.clone();
                }
            }
        }
        format!("Player #{speaker_id}")
    }
}
