//! Direct P2P UDP NAT punch-through & low-latency voice transport.
//!
//! Uses a lightweight RFC 5389 STUN Binding Request to discover the client's public
//! UDP `ip:port`, exchanges endpoints over the existing `CustomPayload` channel (`phantom:p2p`),
//! and punches direct UDP paths between peers. Voice frames use direct UDP once punched,
//! seamlessly falling back to TCP `CustomPayload` if behind symmetric NAT or disabled.

use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const CHANNEL: &str = "phantom:p2p";
const MAGIC_PUNCH: &[u8; 4] = b"PHNT";
const MAGIC_VOICE: &[u8; 4] = b"VOIC";

const STUN_SERVERS: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];

/// Minimal RFC 5389 STUN Binding Request: discovers our public reflexive `SocketAddr`.
pub fn stun_discover(sock: &UdpSocket) -> Option<SocketAddr> {
    let mut req = [0u8; 20];
    // Binding Request (0x0001), length 0, magic cookie 0x2112A442
    req[0] = 0x00;
    req[1] = 0x01;
    req[4] = 0x21;
    req[5] = 0x12;
    req[6] = 0xA4;
    req[7] = 0x42;
    // Transaction ID (12 bytes)
    let tid: [u8; 12] = *b"PHANTOMP2P01";
    req[8..20].copy_from_slice(&tid);

    let _ = sock.set_read_timeout(Some(Duration::from_millis(800)));
    for server in STUN_SERVERS {
        if sock.send_to(&req, server).is_err() {
            continue;
        }
        let mut buf = [0u8; 256];
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some(addr) = parse_stun_response(&buf[..n], &tid) {
                let _ = sock.set_read_timeout(None);
                return Some(addr);
            }
        }
    }
    let _ = sock.set_read_timeout(None);
    None
}

fn parse_stun_response(buf: &[u8], tid: &[u8; 12]) -> Option<SocketAddr> {
    if buf.len() < 20 || buf[0] != 0x01 || buf[1] != 0x01 || &buf[8..20] != tid {
        return None;
    }
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let end = (20 + msg_len).min(buf.len());
    let mut i = 20usize;
    while i + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[i], buf[i + 1]]);
        let attr_len = u16::from_be_bytes([buf[i + 2], buf[i + 3]]) as usize;
        i += 4;
        if i + attr_len > end {
            break;
        }
        // 0x0020 = XOR-MAPPED-ADDRESS, 0x0001 = MAPPED-ADDRESS
        if attr_type == 0x0020 && attr_len >= 8 && buf[i + 1] == 0x01 {
            let port = u16::from_be_bytes([buf[i + 2], buf[i + 3]]) ^ 0x2112;
            let ip = std::net::Ipv4Addr::new(
                buf[i + 4] ^ 0x21,
                buf[i + 5] ^ 0x12,
                buf[i + 6] ^ 0xA4,
                buf[i + 7] ^ 0x42,
            );
            return Some(SocketAddr::from((ip, port)));
        }
        if attr_type == 0x0001 && attr_len >= 8 && buf[i + 1] == 0x01 {
            let port = u16::from_be_bytes([buf[i + 2], buf[i + 3]]);
            let ip = std::net::Ipv4Addr::new(buf[i + 4], buf[i + 5], buf[i + 6], buf[i + 7]);
            return Some(SocketAddr::from((ip, port)));
        }
        i += (attr_len + 3) & !3;
    }
    None
}

#[derive(Clone, Debug)]
struct PeerState {
    addr: SocketAddr,
    punched: bool,
    last_rx: Option<Instant>,
    last_punch: Instant,
}

#[derive(Default)]
pub struct P2pTransport {
    sock: Option<UdpSocket>,
    pub local_entity_id: i32,
    public_addr: Arc<Mutex<Option<SocketAddr>>>,
    announced_addr: Option<SocketAddr>,
    discovering: bool,
    peers: HashMap<i32, PeerState>,
}

impl P2pTransport {
    pub fn start(&mut self, entity_id: i32) {
        if self.sock.is_some() && self.local_entity_id == entity_id {
            return;
        }
        self.local_entity_id = entity_id;
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
            return;
        };
        let Ok(probe_sock) = sock.try_clone() else {
            return;
        };
        let _ = sock.set_nonblocking(true);
        self.sock = Some(sock);
        if !self.discovering {
            self.discovering = true;
            let out = Arc::clone(&self.public_addr);
            std::thread::spawn(move || {
                let discovered = stun_discover(&probe_sock);
                if let Ok(mut guard) = out.lock() {
                    *guard = discovered;
                }
            });
        }
    }

    pub fn stop(&mut self) {
        self.sock = None;
        self.peers.clear();
        self.announced_addr = None;
        self.discovering = false;
        if let Ok(mut g) = self.public_addr.lock() {
            *g = None;
        }
    }

    /// Returns our discovered public `SocketAddr` once when ready to announce to the server.
    pub fn take_announce_addr(&mut self) -> Option<SocketAddr> {
        let addr = *self.public_addr.lock().ok()?;
        let addr = addr?;
        if self.announced_addr == Some(addr) {
            return None;
        }
        self.announced_addr = Some(addr);
        Some(addr)
    }

    pub fn add_peer(&mut self, entity_id: i32, addr: SocketAddr) {
        if entity_id == self.local_entity_id {
            return;
        }
        self.peers
            .entry(entity_id)
            .and_modify(|p| p.addr = addr)
            .or_insert_with(|| PeerState {
                addr,
                punched: false,
                last_rx: None,
                last_punch: Instant::now() - Duration::from_secs(10),
            });
    }

    pub fn has_direct_peers(&self) -> bool {
        let now = Instant::now();
        self.peers
            .values()
            .any(|p| p.punched && p.last_rx.is_some_and(|t| now.duration_since(t).as_secs() < 12))
    }

    /// Periodically sends UDP punch packets and drains incoming voice/punch packets.
    /// Returns `(speaker_entity_id, ulaw_bytes)` received directly over UDP.
    pub fn poll(&mut self) -> Vec<(i32, Vec<u8>)> {
        let Some(sock) = self.sock.as_ref() else {
            return Vec::new();
        };
        let now = Instant::now();
        for peer in self.peers.values_mut() {
            if now.duration_since(peer.last_punch).as_millis() >= 1500 {
                peer.last_punch = now;
                let mut pkt = [0u8; 8];
                pkt[..4].copy_from_slice(MAGIC_PUNCH);
                pkt[4..8].copy_from_slice(&self.local_entity_id.to_be_bytes());
                let _ = sock.send_to(&pkt, peer.addr);
            }
        }

        let mut received = Vec::new();
        let mut buf = [0u8; 2048];
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            if n < 8 {
                continue;
            }
            let sender_id = i32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
            if let Some(peer) = self.peers.get_mut(&sender_id) {
                peer.addr = from;
                peer.punched = true;
                peer.last_rx = Some(now);
            }
            if &buf[..4] == MAGIC_VOICE && n > 8 {
                received.push((sender_id, buf[8..n].to_vec()));
            }
        }
        received
    }

    /// Sends a voice frame directly over UDP to all punched peers. Returns true if sent to at least one direct peer.
    pub fn send_voice(&self, ulaw: &[u8]) -> bool {
        let Some(sock) = self.sock.as_ref() else {
            return false;
        };
        if ulaw.is_empty() || ulaw.len() > 1500 {
            return false;
        }
        let now = Instant::now();
        let mut pkt = Vec::with_capacity(8 + ulaw.len());
        pkt.extend_from_slice(MAGIC_VOICE);
        pkt.extend_from_slice(&self.local_entity_id.to_be_bytes());
        pkt.extend_from_slice(ulaw);

        let mut sent_any = false;
        for peer in self.peers.values() {
            if peer.punched && peer.last_rx.is_some_and(|t| now.duration_since(t).as_secs() < 12) {
                if sock.send_to(&pkt, peer.addr).is_ok() {
                    sent_any = true;
                }
            }
        }
        sent_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_xor_mapped_address_parses_cleanly() {
        let tid = *b"PHANTOMP2P01";
        let mut pkt = Vec::new();
        // Binding Success Response 0x0101, length 12, magic 0x2112A442
        pkt.extend_from_slice(&[0x01, 0x01, 0x00, 0x0C, 0x21, 0x12, 0xA4, 0x42]);
        pkt.extend_from_slice(&tid);
        // XOR-MAPPED-ADDRESS (0x0020), len 8, family IPv4 (0x01), port 12345 ^ 0x2112, IP 1.2.3.4 ^ magic
        let xport = 12345u16 ^ 0x2112;
        pkt.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01]);
        pkt.extend_from_slice(&xport.to_be_bytes());
        pkt.extend_from_slice(&[1 ^ 0x21, 2 ^ 0x12, 3 ^ 0xA4, 4 ^ 0x42]);

        let addr = parse_stun_response(&pkt, &tid).expect("valid STUN response");
        assert_eq!(addr, "1.2.3.4:12345".parse().unwrap());
    }
}
