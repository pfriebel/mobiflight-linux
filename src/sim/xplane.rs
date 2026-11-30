//! X-Plane UDP interface: RREF subscriptions, DREF writes and CMND commands.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 49000;
const SILENCE_BEFORE_RESUBSCRIBE: Duration = Duration::from_secs(3);

/// Everything the engine needs from the simulator.
pub trait SimApi: Send + Sync {
    fn subscribe(&self, path: &str, hz: u32) -> Result<()>;
    fn value(&self, path: &str) -> Option<f32>;
    fn write_dataref(&self, path: &str, value: f32) -> Result<()>;
    fn command(&self, path: &str) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum SimEvent {
    Value { path: String, value: f32 },
    Connected,
    Lost,
}

fn padded(path: &str, len: usize) -> Vec<u8> {
    let mut v = path.as_bytes().to_vec();
    v.truncate(len - 1);
    v.resize(len, 0);
    v
}

pub fn rref_packet(hz: u32, index: i32, path: &str) -> Vec<u8> {
    let mut p = b"RREF\0".to_vec();
    p.extend((hz as i32).to_le_bytes());
    p.extend(index.to_le_bytes());
    p.extend(padded(path, 400));
    p
}

pub fn dref_packet(path: &str, value: f32) -> Vec<u8> {
    let mut p = b"DREF\0".to_vec();
    p.extend(value.to_le_bytes());
    p.extend(padded(path, 500));
    p
}

pub fn cmnd_packet(path: &str) -> Vec<u8> {
    let mut p = b"CMND\0".to_vec();
    p.extend(path.as_bytes());
    p.push(0);
    p
}

pub fn parse_rref(buf: &[u8]) -> Vec<(i32, f32)> {
    if buf.len() < 5 || &buf[..4] != b"RREF" {
        return Vec::new();
    }
    buf[5..]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| {
            (
                i32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                f32::from_le_bytes([c[4], c[5], c[6], c[7]]),
            )
        })
        .collect()
}

#[derive(Default)]
struct State {
    subs: Vec<(String, u32)>,
    values: HashMap<i32, f32>,
    last_rx: Option<Instant>,
    connected: bool,
}

pub struct XPlane {
    socket: UdpSocket,
    target: SocketAddr,
    state: Arc<Mutex<State>>,
}

impl XPlane {
    pub fn connect(host: &str, events: Sender<SimEvent>) -> Result<Arc<XPlane>> {
        let target = if host.contains(':') {
            host.to_string()
        } else {
            format!("{host}:{DEFAULT_PORT}")
        }
        .to_socket_addrs()?
        .next()
        .context("cannot resolve X-Plane host")?;
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;
        let xp = Arc::new(XPlane {
            socket,
            target,
            state: Arc::default(),
        });

        let rx = xp.clone();
        std::thread::spawn(move || rx.receive_loop(events));
        Ok(xp)
    }

    fn send_subscriptions(&self) {
        let subs = self.state.lock().unwrap().subs.clone();
        for (i, (path, hz)) in subs.iter().enumerate() {
            let _ = self.socket.send_to(&rref_packet(*hz, i as i32, path), self.target);
        }
    }

    fn receive_loop(&self, events: Sender<SimEvent>) {
        let mut buf = [0u8; 4096];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, _)) => {
                    let mut out = Vec::new();
                    {
                        let mut st = self.state.lock().unwrap();
                        st.last_rx = Some(Instant::now());
                        if !st.connected {
                            st.connected = true;
                            out.push(SimEvent::Connected);
                        }
                        for (i, v) in parse_rref(&buf[..n]) {
                            st.values.insert(i, v);
                            if let Some((path, _)) = st.subs.get(i as usize) {
                                out.push(SimEvent::Value {
                                    path: path.clone(),
                                    value: v,
                                });
                            }
                        }
                    }
                    for e in out {
                        if events.send(e).is_err() {
                            return;
                        }
                    }
                }
                Err(_) => {
                    let lost = {
                        let mut st = self.state.lock().unwrap();
                        let silent = st.last_rx.is_none_or(|t| t.elapsed() > SILENCE_BEFORE_RESUBSCRIBE);
                        let lost = st.connected && silent;
                        if lost {
                            st.connected = false;
                        }
                        lost
                    };
                    if lost && events.send(SimEvent::Lost).is_err() {
                        return;
                    }
                    // X-Plane forgets subscriptions when it restarts, so keep asking.
                    self.send_subscriptions();
                }
            }
        }
    }
}

impl SimApi for XPlane {
    fn subscribe(&self, path: &str, hz: u32) -> Result<()> {
        let index = {
            let mut st = self.state.lock().unwrap();
            if st.subs.iter().any(|(p, _)| p == path) {
                return Ok(());
            }
            st.subs.push((path.to_string(), hz));
            st.subs.len() - 1
        };
        self.socket.send_to(&rref_packet(hz, index as i32, path), self.target)?;
        Ok(())
    }

    fn value(&self, path: &str) -> Option<f32> {
        let st = self.state.lock().unwrap();
        let i = st.subs.iter().position(|(p, _)| p == path)?;
        st.values.get(&(i as i32)).copied()
    }

    fn write_dataref(&self, path: &str, value: f32) -> Result<()> {
        self.socket.send_to(&dref_packet(path, value), self.target)?;
        Ok(())
    }

    fn command(&self, path: &str) -> Result<()> {
        self.socket.send_to(&cmnd_packet(path), self.target)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn packet_layouts() {
        let r = rref_packet(10, 3, "sim/x");
        assert_eq!(r.len(), 413);
        assert_eq!(&r[..5], b"RREF\0");
        assert_eq!(&r[5..9], &10i32.to_le_bytes());
        assert_eq!(&r[9..13], &3i32.to_le_bytes());
        assert_eq!(&r[13..18], b"sim/x");
        assert_eq!(dref_packet("a", 1.5).len(), 509);
        assert_eq!(cmnd_packet("sim/cmd"), b"CMND\0sim/cmd\0");
    }

    #[test]
    fn parses_rref_reply() {
        let mut b = b"RREF,".to_vec();
        b.extend(2i32.to_le_bytes());
        b.extend(0.5f32.to_le_bytes());
        b.extend(7i32.to_le_bytes());
        b.extend((-1.0f32).to_le_bytes());
        assert_eq!(parse_rref(&b), vec![(2, 0.5), (7, -1.0)]);
        assert!(parse_rref(b"XXXX,").is_empty());
    }

    /// Fake X-Plane on localhost: answers subscriptions and records DREF/CMND.
    #[test]
    fn talks_to_mock_xplane() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let addr = server.local_addr().unwrap().to_string();

        let (tx, rx) = channel();
        let xp = XPlane::connect(&addr, tx).unwrap();
        xp.subscribe("sim/test[2]", 5).unwrap();
        xp.write_dataref("sim/w", 2.0).unwrap();
        xp.command("sim/c").unwrap();

        let mut buf = [0u8; 600];
        let mut client = None;
        let mut seen = Vec::new();
        for _ in 0..3 {
            let (n, from) = server.recv_from(&mut buf).unwrap();
            client = Some(from);
            seen.push(buf[..4].to_vec());
            if &buf[..4] == b"RREF" {
                assert_eq!(&buf[13..24], b"sim/test[2]");
            }
            let _ = n;
        }
        assert!(
            seen.contains(&b"RREF".to_vec()) && seen.contains(&b"DREF".to_vec()) && seen.contains(&b"CMND".to_vec())
        );

        let mut reply = b"RREF,".to_vec();
        reply.extend(0i32.to_le_bytes());
        reply.extend(42.0f32.to_le_bytes());
        server.send_to(&reply, client.unwrap()).unwrap();

        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), SimEvent::Connected);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            SimEvent::Value {
                path: "sim/test[2]".into(),
                value: 42.0
            }
        );
        assert_eq!(xp.value("sim/test[2]"), Some(42.0));
    }
}
