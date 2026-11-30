//! Application wiring: connects boards + X-Plane and pumps events into the engine.

use crate::board::defs;
use crate::board::{Board, BoardApi, BoardEvent};
use crate::config::Project;
use crate::engine::Engine;
use crate::sim::xplane::{SimApi, SimEvent, XPlane};
use anyhow::Result;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

pub enum Msg {
    Board(BoardEvent),
    Sim(SimEvent),
}

pub struct Options {
    pub host: String,
    /// Explicit serial ports; empty means auto-detect MobiFlight boards.
    pub ports: Vec<String>,
}

pub struct App {
    pub engine: Engine,
    pub boards: Vec<Arc<dyn BoardApi>>,
    pub sim_connected: bool,
    pub disconnected: Vec<usize>,
    pub startup_notes: Vec<String>,
    rx: Receiver<Msg>,
}

impl App {
    pub fn start(project: Project, opts: &Options) -> Result<App> {
        let (tx, rx) = channel::<Msg>();
        let mut notes = Vec::new();

        let (sim_tx, sim_rx) = channel();
        let sim = XPlane::connect(&opts.host, sim_tx)?;
        let t = tx.clone();
        std::thread::spawn(move || {
            while let Ok(e) = sim_rx.recv() {
                if t.send(Msg::Sim(e)).is_err() {
                    break;
                }
            }
        });

        let (board_tx, board_rx) = channel();
        let t = tx.clone();
        std::thread::spawn(move || {
            while let Ok(e) = board_rx.recv() {
                if t.send(Msg::Board(e)).is_err() {
                    break;
                }
            }
        });

        let targets: Vec<(String, Option<defs::Board>)> = if opts.ports.is_empty() {
            defs::discover()
                .into_iter()
                .filter(|c| c.board.is_some())
                .map(|c| (c.port, c.board))
                .collect()
        } else {
            opts.ports.iter().map(|p| (p.clone(), None)).collect()
        };
        if targets.is_empty() {
            notes.push("no MobiFlight boards found (use --port to force a port)".to_string());
        }
        let mut connected: Vec<Arc<dyn BoardApi>> = Vec::new();
        for (port, def) in targets {
            match Board::connect(&port, def.as_ref(), connected.len(), board_tx.clone()) {
                Ok(b) => {
                    let i = b.info();
                    notes.push(format!(
                        "{port}: {} '{}' {} ({} devices)",
                        i.kind,
                        i.name,
                        i.serial,
                        i.devices.len()
                    ));
                    connected.push(b);
                }
                Err(e) => notes.push(format!("{port}: {e:#}")),
            }
        }

        let engine = Engine::new(project, connected.clone(), sim as Arc<dyn SimApi>);
        Ok(App {
            engine,
            boards: connected,
            sim_connected: false,
            disconnected: vec![],
            startup_notes: notes,
            rx,
        })
    }

    /// Waits up to `timeout` for a message, then drains whatever else is queued.
    pub fn pump(&mut self, timeout: Duration) -> usize {
        let mut n = 0;
        let mut next = match self.rx.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        };
        while let Some(m) = next {
            n += 1;
            match m {
                Msg::Sim(SimEvent::Value { path, value }) => self.engine.on_sim_value(&path, value),
                Msg::Sim(SimEvent::Connected) => {
                    self.sim_connected = true;
                    self.engine.refresh();
                }
                Msg::Sim(SimEvent::Lost) => self.sim_connected = false,
                Msg::Board(ev) => {
                    if let BoardEvent::Disconnected { board } = &ev {
                        self.disconnected.push(*board);
                    }
                    self.engine.on_board_event(&ev);
                }
            }
            next = self.rx.try_recv().ok();
        }
        n
    }
}
