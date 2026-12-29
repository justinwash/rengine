use crate::Rng;
use ggrs::{Message, NonBlockingSocket};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const HANDSHAKE_RESEND: Duration = Duration::from_millis(100);
const SYNC_REQUEST: u32 = 0;
const SYNC_REPLY: u32 = 1;

pub trait Transport {
    fn send(&mut self, data: &[u8], to: &str);
    fn receive(&mut self) -> Vec<(String, Vec<u8>)>;
}

pub struct UdpTransport {
    socket: UdpSocket,
    addr_cache: HashMap<String, SocketAddr>,
}

impl UdpTransport {
    pub fn bind(port: u16) -> std::io::Result<Self> {
        Self::over(UdpSocket::bind(("0.0.0.0", port))?)
    }

    pub fn over(socket: UdpSocket) -> std::io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            addr_cache: HashMap::new(),
        })
    }

    fn resolve(&mut self, addr: &str) -> SocketAddr {
        if let Some(&cached) = self.addr_cache.get(addr) {
            return cached;
        }
        let sock_addr: SocketAddr = addr.parse().expect("invalid socket address");
        self.addr_cache.insert(addr.to_string(), sock_addr);
        sock_addr
    }
}

impl Transport for UdpTransport {
    fn send(&mut self, data: &[u8], to: &str) {
        let addr = self.resolve(to);
        let _ = self.socket.send_to(data, addr);
    }

    fn receive(&mut self) -> Vec<(String, Vec<u8>)> {
        let mut packets = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((len, src)) => packets.push((src.to_string(), buf[..len].to_vec())),
                Err(e) if e.kind() == ErrorKind::ConnectionReset => continue,
                Err(_) => break,
            }
        }
        packets
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetworkConditions {
    pub latency_ms: f32,
    pub jitter_ms: f32,
    pub loss: f32,
    pub seed: u64,
}

struct Pending {
    data: Vec<u8>,
    to: String,
    value: u32,
    sent: Instant,
}

pub(crate) struct PacketSocket {
    transport: Box<dyn Transport>,
    conditions: Option<(NetworkConditions, Rng)>,
    delayed: Vec<(Instant, String, Vec<u8>)>,
    handshake: Option<Pending>,
}

impl PacketSocket {
    pub fn new(transport: Box<dyn Transport>, conditions: Option<NetworkConditions>) -> Self {
        Self {
            transport,
            conditions: conditions.map(|c| (c, Rng::new(c.seed))),
            delayed: Vec::new(),
            handshake: None,
        }
    }

    fn send(&mut self, data: Vec<u8>, to: &str) {
        let Some((conditions, rng)) = &mut self.conditions else {
            self.transport.send(&data, to);
            return;
        };
        if rng.chance(conditions.loss) {
            return;
        }
        let jitter = rng.f32_range(-1.0, 1.0) * conditions.jitter_ms;
        let delay = (conditions.latency_ms + jitter).max(0.0) / 1000.0;
        let due = Instant::now() + Duration::from_secs_f32(delay);
        self.delayed.push((due, to.to_string(), data));
    }

    fn release_delayed(&mut self) {
        let now = Instant::now();
        let (mut due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.delayed)
            .into_iter()
            .partition(|(at, _, _)| *at <= now);
        self.delayed = waiting;
        due.sort_by_key(|(at, _, _)| *at);
        for (_, to, data) in due {
            self.transport.send(&data, &to);
        }
    }

    fn resend_handshake(&mut self) {
        let Some(pending) = &mut self.handshake else {
            return;
        };
        if pending.sent.elapsed() < HANDSHAKE_RESEND {
            return;
        }
        pending.sent = Instant::now();
        let (data, to) = (pending.data.clone(), pending.to.clone());
        self.send(data, &to);
    }
}

fn handshake_part(data: &[u8]) -> Option<(u32, u32)> {
    let kind = u32::from_le_bytes(data.get(2..6)?.try_into().ok()?);
    let value = u32::from_le_bytes(data.get(6..10)?.try_into().ok()?);
    matches!(kind, SYNC_REQUEST | SYNC_REPLY).then_some((kind, value))
}

impl NonBlockingSocket<String> for PacketSocket {
    fn send_to(&mut self, msg: &Message, addr: &String) {
        let Ok(data) = bincode::serialize(msg) else {
            return;
        };
        if let Some((SYNC_REQUEST, value)) = handshake_part(&data) {
            self.handshake = Some(Pending {
                data: data.clone(),
                to: addr.clone(),
                value,
                sent: Instant::now(),
            });
        }
        self.send(data, addr);
        self.release_delayed();
    }

    fn receive_all_messages(&mut self) -> Vec<(String, Message)> {
        let mut messages = Vec::new();
        for (from, data) in self.transport.receive() {
            let Ok(msg) = bincode::deserialize::<Message>(&data) else {
                continue;
            };
            if let (Some((SYNC_REPLY, value)), Some(pending)) =
                (handshake_part(&data), &self.handshake)
            {
                if pending.value == value {
                    self.handshake = None;
                }
            }
            messages.push((from, msg));
        }
        self.resend_handshake();
        self.release_delayed();
        messages
    }
}
