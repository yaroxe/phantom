//! Skin & Cape synchronization between Phantom clients (`phantom:skin_sync`),
//! compressed with `lz4_flex` so custom offline skins and capes show for all
//! Phantom friends on LAN / Playit.gg / dedicated servers without Mojang auth.

use super::{Game, lan::LanHost};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use phantom_protocol::packets::{
    configuration::CustomPayload,
    play::{Clientbound, Serverbound},
};
use std::io::{Read, Write};

pub const CHANNEL: &str = "phantom:skin_sync";
const MAX_COMPRESSED: usize = 48 * 1024;

fn compress_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw).ok()?;
    enc.finish().ok()
}

fn decompress_bytes(comp: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    let dec = DeflateDecoder::new(comp);
    let mut out = Vec::with_capacity(expected_len);
    dec.take((expected_len as u64) + 1)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() == expected_len { Some(out) } else { None }
}

impl Game<'_> {
    /// Client: send local custom offline skin & cape once after joining if `extras.skin_sync` is enabled.
    pub(super) fn tick_skin_sync(&mut self) {
        if !self.settings.extras.skin_sync || self.skin_sync_sent {
            return;
        }
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        if !r.joined {
            return;
        }
        self.skin_sync_sent = true;

        let skin = phantom_client::skins::offline_skin();
        let cape = phantom_client::skins::offline_cape();
        if skin.is_none() && cape.is_none() {
            return;
        }

        let mut payload = Vec::with_capacity(4096);
        // Flags: bit 0 = has_skin, bit 1 = is_slim, bit 2 = has_cape
        let mut flags = 0u8;
        if let Some((_, is_slim)) = skin {
            flags |= 1;
            if *is_slim {
                flags |= 2;
            }
        }
        if cape.is_some() {
            flags |= 4;
        }
        payload.push(flags);

        if let Some((rgba, _)) = skin {
            let Some(comp) = compress_bytes(rgba) else {
                return;
            };
            if comp.len() > MAX_COMPRESSED {
                return;
            }
            payload.extend_from_slice(&(comp.len() as u32).to_be_bytes());
            payload.extend_from_slice(&comp);
        }
        if let Some(rgba) = cape {
            if let Some(comp) = compress_bytes(rgba)
                && comp.len() <= MAX_COMPRESSED
            {
                payload.extend_from_slice(&(comp.len() as u32).to_be_bytes());
                payload.extend_from_slice(&comp);
            }
        }

        self.send(Serverbound::CustomPayload(CustomPayload {
            channel: CHANNEL.into(),
            data: payload,
        }));
    }

    /// Server/LAN host: store a guest's skin/cape payload and relay it to other guests (and vice versa).
    pub(super) fn guest_skin_sync(&mut self, host: &LanHost, conn: u32, data: &[u8]) {
        if data.is_empty() || data.len() > MAX_COMPRESSED * 2 {
            return;
        }
        let Some(sender) = host.hub.guest(conn) else {
            return;
        };
        let sender_uuid = sender.uuid;

        // Send all previously cached skins to the newly announcing guest.
        for (&uuid, cached_payload) in &self.host_skin_cache {
            if uuid != sender_uuid {
                let mut pkt = Vec::with_capacity(16 + cached_payload.len());
                pkt.extend_from_slice(&uuid.to_be_bytes());
                pkt.extend_from_slice(cached_payload);
                sender.sender.send(
                    Clientbound::CustomPayload(CustomPayload {
                        channel: CHANNEL.into(),
                        data: pkt,
                    })
                    .encode(),
                );
            }
        }

        // Cache and broadcast sender's skin/cape to all other guests.
        self.host_skin_cache.insert(sender_uuid, data.to_vec());
        let mut broadcast = Vec::with_capacity(16 + data.len());
        broadcast.extend_from_slice(&sender_uuid.to_be_bytes());
        broadcast.extend_from_slice(data);
        let encoded = Clientbound::CustomPayload(CustomPayload {
            channel: CHANNEL.into(),
            data: broadcast,
        })
        .encode();
        for g in &host.hub.guests {
            if g.conn != conn {
                g.sender.send(encoded.clone());
            }
        }
    }

    /// Client: receive another Phantom player's custom skin/cape.
    pub(super) fn remote_skin_sync(&mut self, data: &[u8]) {
        if !self.settings.extras.skin_sync || data.len() < 17 {
            return;
        }
        let uuid = u128::from_be_bytes(data[0..16].try_into().unwrap_or([0; 16]));
        if self.remote.as_ref().is_some_and(|r| r.profile() == uuid) {
            return;
        }
        let flags = data[16];
        let has_skin = (flags & 1) != 0;
        let is_slim = (flags & 2) != 0;
        let has_cape = (flags & 4) != 0;
        let mut pos = 17usize;

        let skin_rgba = if has_skin {
            if pos + 4 > data.len() {
                return;
            }
            let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap_or([0; 4])) as usize;
            pos += 4;
            if pos + len > data.len() {
                return;
            }
            let Some(dec) = decompress_bytes(&data[pos..pos + len], 64 * 64 * 4) else {
                return;
            };
            pos += len;
            dec
        } else {
            Vec::new()
        };

        let cape_rgba = if has_cape && pos + 4 <= data.len() {
            let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap_or([0; 4])) as usize;
            pos += 4;
            if pos + len <= data.len() {
                decompress_bytes(&data[pos..pos + len], 64 * 32 * 4)
            } else {
                None
            }
        } else {
            None
        };

        self.synced_skins
            .insert(uuid, (skin_rgba, is_slim, cape_rgba));
    }
}
