//! Bench testing a connected board without a simulator: see which configured item an
//! input event belongs to, and light up an output with a test pattern.

use crate::board::defs::PortCandidate;
use crate::board::device::Kind;
use crate::board::{Board, BoardApi, BoardEvent};
use crate::config::{Display, InputKind, Item, ItemKind, Project};
use anyhow::{anyhow, bail, Result};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Live connections to one or more boards.
pub struct Bench {
    pub boards: Vec<Arc<dyn BoardApi>>,
    rx: Receiver<BoardEvent>,
}

impl Bench {
    /// Connects to every detected MobiFlight board (or the given ports). Returns the
    /// bench plus one message per port that failed.
    pub fn connect(ports: &[PortCandidate]) -> (Bench, Vec<String>) {
        let (tx, rx) = channel();
        let mut boards: Vec<Arc<dyn BoardApi>> = Vec::new();
        let mut errors = Vec::new();
        for p in ports {
            match Board::connect(&p.port, p.board.as_ref(), boards.len(), tx.clone()) {
                Ok(b) => boards.push(b),
                Err(e) => errors.push(format!("{}: {e:#}", p.port)),
            }
        }
        (Bench { boards, rx }, errors)
    }

    /// For tests: a bench over existing boards with events fed through `rx`.
    pub fn from_parts(boards: Vec<Arc<dyn BoardApi>>, rx: Receiver<BoardEvent>) -> Bench {
        Bench { boards, rx }
    }

    /// Events received since the last call; never blocks.
    pub fn poll(&self) -> Vec<BoardEvent> {
        self.rx.try_iter().collect()
    }

    pub fn board_for(&self, controller: &str) -> Option<&Arc<dyn BoardApi>> {
        self.boards.iter().find(|b| b.info().matches_controller(controller))
    }
}

/// MobiFlight event name for a raw button/encoder state.
pub fn event_name(kind: InputKind, event: u32) -> Option<&'static str> {
    match (kind, event) {
        (InputKind::Button, 0) => Some("onPress"),
        (InputKind::Button, 1) => Some("onRelease"),
        (InputKind::Button, 2) => Some("onLongRelease"),
        (InputKind::Button, 3 | 4) => Some("onHold"),
        (InputKind::Encoder, 0) => Some("onLeft"),
        (InputKind::Encoder, 1) => Some("onLeftFast"),
        (InputKind::Encoder, 2) => Some("onRight"),
        (InputKind::Encoder, 3) => Some("onRightFast"),
        _ => None,
    }
}

/// What a board event means for the project: a log line and the index of the
/// matching input item, if one is configured for that device.
pub fn describe_event(ev: &BoardEvent, bench: &Bench, project: &Project) -> (String, Option<usize>) {
    let (board, key, kind, event) = match ev {
        BoardEvent::Button { board, key, event } => (*board, key, InputKind::Button, *event),
        BoardEvent::Encoder { board, key, event } => (*board, key, InputKind::Encoder, *event),
        BoardEvent::Debug { board, text } => return (format!("{}: debug {text}", board_name(bench, *board)), None),
        BoardEvent::Disconnected { board } => return (format!("{}: disconnected", board_name(bench, *board)), None),
    };
    let ev_name = event_name(kind, event).unwrap_or("?");
    let info = bench.boards.get(board).map(|b| b.info());
    let hit = project.items.iter().position(|it| match &it.kind {
        ItemKind::Input(i) => i.key == *key && info.is_some_and(|b| b.matches_controller(&it.controller)),
        _ => false,
    });
    let what = match hit.map(|i| &project.items[i]) {
        Some(Item {
            name,
            kind: ItemKind::Input(i),
            ..
        }) => match i.actions.get(ev_name) {
            Some(a) if a.command => format!("'{name}' -> cmd {}", a.path),
            Some(a) => format!("'{name}' -> set {} = {}", a.path, a.expression),
            None => format!("'{name}' (no action for {ev_name})"),
        },
        _ => "not used in this project".into(),
    };
    (format!("{}: {key} {ev_name}  {what}", board_name(bench, board)), hit)
}

fn board_name(bench: &Bench, i: usize) -> String {
    bench
        .boards
        .get(i)
        .map(|b| b.info().name.clone())
        .unwrap_or_else(|| format!("board {i}"))
}

fn bits(positions: &[u8]) -> u8 {
    positions
        .iter()
        .fold(0u8, |m, d| m | 1u8.checked_shl(*d as u32).unwrap_or(0))
}

/// Drives an output item's device with a test pattern (`on`) or clears it.
/// Returns a description of what was sent.
pub fn test_output(bench: &Bench, item: &Item, on: bool) -> Result<String> {
    let ItemKind::Output(o) = &item.kind else {
        bail!("'{}' is not an output", item.name)
    };
    let board = bench
        .board_for(&item.controller)
        .ok_or_else(|| anyhow!("board '{}' is not connected", item.controller))?;
    let state = if on { "on" } else { "off" };
    match &o.display {
        Display::None => bail!("'{}' has no output device", item.name),
        Display::Pin { pin, brightness, .. } => {
            let v = if on { *brightness as i32 } else { 0 };
            for p in pin.split('|').filter(|p| !p.is_empty()) {
                board.set_output(p, v)?;
            }
            Ok(format!("{pin} {state}"))
        }
        Display::Led {
            address,
            connector,
            digits,
            points,
            reverse,
            ..
        } => {
            let text: String = if on { "8" } else { " " }.repeat(digits.len());
            let (mut mask, mut pts) = (bits(digits), if on { bits(points) } else { 0 });
            if *reverse {
                (mask, pts) = (mask.reverse_bits(), pts.reverse_bits());
            }
            board.set_display(address, connector.saturating_sub(1) as u32, &text, pts, mask)?;
            Ok(format!("{address}:{connector} digits {digits:?} {state}"))
        }
        Display::Lcd { address, .. } => {
            let dev = board
                .info()
                .devices
                .iter()
                .find(|d| d.kind == Kind::Lcd && &d.name == address)
                .ok_or_else(|| anyhow!("LCD '{address}' not found on the board"))?;
            let (cols, rows) = (
                dev.pins.get(1).copied().unwrap_or(16) as usize,
                dev.pins.get(2).copied().unwrap_or(2) as usize,
            );
            let text: String = (0..rows)
                .map(|r| {
                    let line = if on {
                        format!("mfx test {}", r + 1)
                    } else {
                        String::new()
                    };
                    format!("{line:<cols$.cols$}")
                })
                .collect();
            board.set_lcd(address, &text)?;
            Ok(format!("{address} {state}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::BoardInfo;
    use crate::config::author::{self, Target};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        info: BoardInfo,
        sent: Mutex<Vec<String>>,
    }

    impl BoardApi for Fake {
        fn info(&self) -> &BoardInfo {
            &self.info
        }
        fn set_output(&self, n: &str, v: i32) -> Result<()> {
            self.sent.lock().unwrap().push(format!("out {n}={v}"));
            Ok(())
        }
        fn set_display(&self, n: &str, s: u32, v: &str, p: u8, m: u8) -> Result<()> {
            self.sent
                .lock()
                .unwrap()
                .push(format!("seg {n}/{s} '{v}' p{p:b} m{m:b}"));
            Ok(())
        }
        fn set_brightness(&self, _: &str, _: u32, _: i32) -> Result<()> {
            Ok(())
        }
        fn set_lcd(&self, n: &str, t: &str) -> Result<()> {
            self.sent.lock().unwrap().push(format!("lcd {n} '{t}'"));
            Ok(())
        }
    }

    fn bench() -> (Bench, Arc<Fake>, std::sync::mpsc::Sender<BoardEvent>) {
        let fake = Arc::new(Fake {
            info: BoardInfo {
                name: "Panel".into(),
                serial: "SN-1".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let (tx, rx) = channel();
        (Bench::from_parts(vec![fake.clone() as Arc<dyn BoardApi>], rx), fake, tx)
    }

    #[test]
    fn input_events_find_their_item() {
        let (bench, _, tx) = bench();
        let mut p = Project::new("t");
        p.items.push(
            author::input_item(
                "Gear",
                "Panel/ SN-1",
                "GearSw",
                false,
                &["onPress=cmd:sim/gear_down".into()],
            )
            .unwrap(),
        );
        tx.send(BoardEvent::Button {
            board: 0,
            key: "GearSw".into(),
            event: 0,
        })
        .unwrap();
        tx.send(BoardEvent::Button {
            board: 0,
            key: "Other".into(),
            event: 1,
        })
        .unwrap();
        let evs = bench.poll();
        let (line, hit) = describe_event(&evs[0], &bench, &p);
        assert_eq!(hit, Some(0));
        assert_eq!(line, "Panel: GearSw onPress  'Gear' -> cmd sim/gear_down");
        let (line, hit) = describe_event(&evs[1], &bench, &p);
        assert_eq!(
            (line.as_str(), hit),
            ("Panel: Other onRelease  not used in this project", None)
        );
    }

    #[test]
    fn test_patterns() {
        let (bench, fake, _tx) = bench();
        let led = author::output_item(
            "L",
            "Panel/ SN-1",
            "sim/x",
            Target::Pin {
                pin: "LED 1".into(),
                pwm: false,
            },
            None,
        );
        let seg = author::output_item(
            "S",
            "Panel/ SN-1",
            "sim/x",
            Target::Segments {
                address: "MAX1".into(),
                connector: 2,
                digits: vec![0, 1, 2],
            },
            None,
        );
        test_output(&bench, &led, true).unwrap();
        test_output(&bench, &led, false).unwrap();
        test_output(&bench, &seg, true).unwrap();
        assert_eq!(
            *fake.sent.lock().unwrap(),
            ["out LED 1=255", "out LED 1=0", "seg MAX1/1 '888' p0 m111"]
        );
        let mut other = led.clone();
        other.controller = "Else/ SN-2".into();
        assert!(test_output(&bench, &other, true)
            .unwrap_err()
            .to_string()
            .contains("not connected"));
    }
}
