//! Non-blocking UDP network thread for the `72.60.255.96:7777` relay (VCPH/VCPR/VCP3/VCPN/VCPE)
//! + asynchronous HTTP query of public rooms (`GET http://<host>:7778/salas`).

use coop_proto::{
    CoopEvent, EntitySnap, MAX_UDP_PACKET, PlayerState, Roster, decode_entity_batch,
    encode_entity_batch, encode_hello, room_key_from_code,
};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct PublicRoom {
    pub name: String,
    pub room_key: u64,
    pub host: String,
    pub online: u8,
    pub max: u8,
    pub has_save: bool,
}

pub enum NetIn {
    Roster(Roster),
    Player(PlayerState),
    Entities { _seq: u32, items: Vec<EntitySnap> },
    Event(CoopEvent),
}

pub enum NetOut {
    Player(PlayerState),
    Entities { seq: u32, items: Vec<EntitySnap> },
    Event(CoopEvent),
}

pub struct NetClient {
    pub tx: Sender<NetOut>,
    pub rx: Receiver<NetIn>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl NetClient {
    pub fn start(
        relay_addr: String,
        room_code: String,
        player_name: String,
        public_room_name: String,
    ) -> Result<Self, String> {
        let room_key = room_key_from_code(&room_code);
        Self::start_with_key(relay_addr, room_key, player_name, public_room_name)
    }

    pub fn start_with_key(
        relay_addr: String,
        room_key: u64,
        player_name: String,
        public_room_name: String,
    ) -> Result<Self, String> {
        let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("udp bind failed: {e}"))?;
        sock.connect(&relay_addr)
            .map_err(|e| format!("udp connect to {relay_addr} failed: {e}"))?;
        sock.set_nonblocking(true)
            .map_err(|e| format!("set_nonblocking failed: {e}"))?;

        let (out_tx, out_rx) = mpsc::channel::<NetOut>();
        let (in_tx, in_rx) = mpsc::channel::<NetIn>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let hello_pkt = encode_hello(room_key, &player_name, &public_room_name);

        let handle = std::thread::Builder::new()
            .name("coop-net-udp".into())
            .spawn(move || {
                let mut buf = [0u8; MAX_UDP_PACKET + 64];
                let mut last_hello = Instant::now() - Duration::from_secs(10);
                while !stop_bg.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    if now.duration_since(last_hello) >= Duration::from_secs(2) {
                        let _ = sock.send(&hello_pkt);
                        last_hello = now;
                    }

                    // Drains sends from the main thread
                    for _ in 0..32 {
                        match out_rx.try_recv() {
                            Ok(NetOut::Player(st)) => {
                                let pkt = st.encode();
                                let _ = sock.send(&pkt);
                            }
                            Ok(NetOut::Entities { seq, items }) => {
                                let pkt = encode_entity_batch(seq, &items);
                                let _ = sock.send(&pkt);
                            }
                            Ok(NetOut::Event(ev)) => {
                                let pkt = ev.encode();
                                let _ = sock.send(&pkt);
                            }
                            Err(_) => break,
                        }
                    }

                    // Drains receives from the relay
                    let mut got_any = false;
                    for _ in 0..64 {
                        match sock.recv(&mut buf) {
                            Ok(n) if n >= 4 => {
                                got_any = true;
                                let pkt = &buf[..n];
                                if let Some(r) = Roster::decode(pkt) {
                                    let _ = in_tx.send(NetIn::Roster(r));
                                } else if let Some(ps) = PlayerState::decode(pkt) {
                                    let _ = in_tx.send(NetIn::Player(ps));
                                } else if let Some((_seq, items)) = decode_entity_batch(pkt) {
                                    let _ = in_tx.send(NetIn::Entities { _seq, items });
                                } else if let Some(ev) = CoopEvent::decode(pkt) {
                                    let _ = in_tx.send(NetIn::Event(ev));
                                }
                            }
                            _ => break,
                        }
                    }

                    if !got_any {
                        std::thread::sleep(Duration::from_millis(4));
                    }
                }
            })
            .map_err(|e| format!("net thread spawn failed: {e}"))?;

        Ok(Self {
            tx: out_tx,
            rx: in_rx,
            stop,
            handle: Some(handle),
        })
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Queries `GET http://<host>:7778/salas` in the background without freezing the game.
pub fn fetch_public_rooms_async(relay_addr: &str) -> Receiver<Vec<PublicRoom>> {
    let host = relay_addr
        .split(':')
        .next()
        .unwrap_or("72.60.255.96")
        .to_string();
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("coop-http-rooms".into())
        .spawn(move || {
            let rooms = fetch_public_rooms_blocking(&host, 7778);
            let _ = tx.send(rooms);
        });
    rx
}

fn fetch_public_rooms_blocking(host: &str, port: u16) -> Vec<PublicRoom> {
    let addr_str = format!("{host}:{port}");
    let Ok(mut addrs) = addr_str.to_socket_addrs() else {
        return Vec::new();
    };
    let Some(addr) = addrs.next() else {
        return Vec::new();
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return Vec::new();
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "GET /salas HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return Vec::new();
    }
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or(&raw);
    parse_rooms_json(body)
}

fn parse_rooms_json(body: &str) -> Vec<PublicRoom> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('{') {
        let slice = &rest[open + 1..];
        let Some(close) = slice.find('}') else {
            break;
        };
        let obj = &slice[..close];
        rest = &slice[close + 1..];

        let name = extract_json_str(obj, "sala").unwrap_or_default();
        let key_hex = extract_json_str(obj, "room_key").unwrap_or_default();
        let Ok(room_key) = u64::from_str_radix(key_hex.trim(), 16) else {
            continue;
        };
        let host = extract_json_str(obj, "host").unwrap_or_else(|| "Host".into());
        let online = extract_json_u64(obj, "online").unwrap_or(1).min(255) as u8;
        let max = extract_json_u64(obj, "max").unwrap_or(4).min(255) as u8;
        let has_save = extract_json_bool(obj, "tem_save").unwrap_or(false);
        if !name.is_empty() {
            out.push(PublicRoom {
                name,
                room_key,
                host,
                online,
                max,
                has_save,
            });
        }
    }
    out
}

fn extract_json_str(obj: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let pos = obj.find(&pat)?;
    let after = obj[pos + pat.len()..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    let after = after.strip_prefix('"')?;
    let end = after.find('"')?;
    Some(after[..end].to_string())
}

fn extract_json_u64(obj: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\"");
    let pos = obj.find(&pat)?;
    let after = obj[pos + pat.len()..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

fn extract_json_bool(obj: &str, key: &str) -> Option<bool> {
    let pat = format!("\"{key}\"");
    let pos = obj.find(&pat)?;
    let after = obj[pos + pat.len()..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    if after.starts_with("true") {
        Some(true)
    } else if after.starts_with("false") {
        Some(false)
    } else {
        None
    }
}
