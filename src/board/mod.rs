//! Serial session with a MobiFlight board, plus the submodules that deal with
//! the board: wire protocol, device list, board definitions, stored layout
//! (`.mfmc`) and firmware flashing.

pub mod bench;
pub mod defs;
pub mod device;
pub mod edit;
pub mod flash;
pub mod layout;
pub mod mfmc;
pub mod protocol;

use crate::board::device::{parse_config, Device, Kind};
use crate::board::protocol::{cmd, encode, Decoder, Message};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Opens a board's serial port, explaining the usual Linux failures.
pub(crate) fn open_port(port: &str) -> Result<Box<dyn serialport::SerialPort>> {
    serialport::new(port, 115_200)
        .timeout(Duration::from_millis(50))
        .open()
        .map_err(|e| {
            let hint = match e.kind() {
                serialport::ErrorKind::Io(ErrorKind::PermissionDenied) => {
                    "\nyour user can't access serial ports: run `sudo usermod -aG dialout $USER` \
                     (`uucp` on Arch), then log out and back in (or run mfx via `sg dialout -c \"mfx ...\"`)"
                }
                serialport::ErrorKind::NoDevice | serialport::ErrorKind::Io(ErrorKind::NotFound) => {
                    "\nthe board was unplugged or the port name is wrong (see `mfx ports`)"
                }
                _ if e.to_string().to_lowercase().contains("busy") => {
                    "\nthe port is in use, probably by another mfx or the Arduino IDE"
                }
                _ => "",
            };
            anyhow!("cannot open {port}: {e}{hint}")
        })
}

#[derive(Debug, Clone, Default)]
pub struct BoardInfo {
    pub port: String,
    pub kind: String,
    pub name: String,
    pub serial: String,
    pub version: String,
    pub devices: Vec<Device>,
    /// GetConfig reply exactly as the firmware sent it.
    pub raw_config: String,
}

impl BoardInfo {
    /// Matches the `"<name>/ <serial>"` controller id used by config files.
    pub fn matches_controller(&self, controller_serial: &str) -> bool {
        let want = controller_serial
            .rsplit("/ ")
            .next()
            .unwrap_or(controller_serial)
            .trim();
        !want.is_empty() && want == self.serial
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardEvent {
    /// `key` is the device name, or `"<device>:<channel>"` for shift registers / multiplexers.
    Button {
        board: usize,
        key: String,
        event: u32,
    },
    Encoder {
        board: usize,
        key: String,
        event: u32,
    },
    Debug {
        board: usize,
        text: String,
    },
    Disconnected {
        board: usize,
    },
}

/// Output side of a board, abstracted so bench tests can run without hardware.
pub trait BoardApi: Send + Sync {
    fn info(&self) -> &BoardInfo;
    fn set_output(&self, name: &str, value: i32) -> Result<()>;
    fn set_display(&self, name: &str, sub_module: u32, value: &str, points: u8, mask: u8) -> Result<()>;
    fn set_brightness(&self, name: &str, sub_module: u32, value: i32) -> Result<()>;
    fn set_lcd(&self, name: &str, text: &str) -> Result<()>;
}

pub struct Board {
    info: BoardInfo,
    writer: Mutex<Box<dyn Write + Send>>,
    /// Tells the reader thread to exit (and release the port) when the board is dropped.
    stop: Arc<AtomicBool>,
}

impl Drop for Board {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn read_until<R: Read>(
    r: &mut R,
    dec: &mut Decoder,
    pending: &mut VecDeque<Message>,
    id: u32,
    timeout: Duration,
) -> Option<Message> {
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 256];
    loop {
        if let Some(pos) = pending.iter().position(|m| m.id == id) {
            return pending.remove(pos);
        }
        if Instant::now() >= deadline {
            return None;
        }
        match r.read(&mut buf) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => pending.extend(dec.push(&buf[..n])),
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
            Err(_) => return None,
        }
    }
}

/// Runs GetInfo + GetConfig against an open link.
pub fn handshake<R: Read, W: Write>(
    r: &mut R,
    w: &mut W,
    dec: &mut Decoder,
    port: &str,
    attempts: usize,
    timeout: Duration,
) -> Result<BoardInfo> {
    let mut pending = VecDeque::new();
    let mut request = |w: &mut W, r: &mut R, dec: &mut Decoder, id: u32| -> Result<Message> {
        for _ in 0..attempts {
            w.write_all(&encode(id, &[]))?;
            w.flush()?;
            if let Some(m) = read_until(r, dec, &mut pending, cmd::INFO, timeout) {
                return Ok(m);
            }
        }
        bail!("no reply from board on {port} (wrong port, or a blank board that needs `mfx board-flash`)")
    };

    let info = request(w, r, dec, cmd::GET_INFO)?;
    if info.args.len() < 4 {
        bail!("unexpected Info reply: {:?}", info.args);
    }
    let cfg = request(w, r, dec, cmd::GET_CONFIG)?;
    Ok(BoardInfo {
        port: port.to_string(),
        kind: info.args[0].clone(),
        name: info.args[1].clone(),
        serial: info.args[2].clone(),
        version: info.args[3].clone(),
        devices: parse_config(cfg.args.first().map(String::as_str).unwrap_or("")),
        raw_config: cfg.args.first().cloned().unwrap_or_default(),
    })
}

impl Board {
    pub fn new(info: BoardInfo, writer: Box<dyn Write + Send>) -> Self {
        Board {
            info,
            writer: Mutex::new(writer),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Opens `port`, performs the handshake and starts the reader thread.
    pub fn connect(
        port: &str,
        definition: Option<&defs::Board>,
        index: usize,
        events: Sender<BoardEvent>,
    ) -> Result<Arc<Board>> {
        let conn = definition.map(|b| b.connection.clone()).unwrap_or_default();
        let mut sp = open_port(port)?;
        sp.write_data_terminal_ready(conn.dtr_enable).ok();
        std::thread::sleep(Duration::from_millis(conn.connection_delay));
        sp.clear(serialport::ClearBuffer::All).ok();

        let mut reader = sp.try_clone().context("cannot clone serial port")?;
        let mut writer = sp;
        let mut dec = Decoder::default();
        let attempts = if conn.extra_connection_retry { 4 } else { 2 };
        let info = handshake(
            &mut reader,
            &mut writer,
            &mut dec,
            port,
            attempts,
            Duration::from_millis(1500),
        )?;

        let board = Arc::new(Board::new(info, Box::new(writer)));
        let stop = board.stop.clone();
        std::thread::spawn(move || reader_loop(index, reader, dec, events, &stop));
        Ok(board)
    }

    fn send(&self, id: u32, args: &[String]) -> Result<()> {
        let mut w = self.writer.lock().map_err(|_| anyhow!("serial writer poisoned"))?;
        w.write_all(&encode(id, args))?;
        w.flush()?;
        Ok(())
    }

    fn device(&self, kind: Kind, name: &str) -> Result<(usize, &Device)> {
        self.info
            .devices
            .iter()
            .filter(|d| d.kind == kind)
            .enumerate()
            .find(|(_, d)| d.name == name)
            .ok_or_else(|| anyhow!("{} has no {:?} named '{}'", self.info.name, kind, name))
    }
}

fn lcd_escape(value: &str) -> String {
    value.replace('/', "//").replace(',', "/,").replace(';', "/;")
}

impl BoardApi for Board {
    fn info(&self) -> &BoardInfo {
        &self.info
    }

    fn set_output(&self, name: &str, value: i32) -> Result<()> {
        let (_, d) = self.device(Kind::Output, name)?;
        self.send(cmd::SET_PIN, &[d.pins[0].to_string(), value.to_string()])
    }

    fn set_display(&self, name: &str, sub_module: u32, value: &str, points: u8, mask: u8) -> Result<()> {
        let (module, _) = self.device(Kind::LedSegment, name)?;
        self.send(
            cmd::SET_MODULE,
            &[
                module.to_string(),
                sub_module.to_string(),
                value.into(),
                points.to_string(),
                mask.to_string(),
            ],
        )
    }

    fn set_brightness(&self, name: &str, sub_module: u32, value: i32) -> Result<()> {
        let (module, _) = self.device(Kind::LedSegment, name)?;
        self.send(
            cmd::SET_MODULE_BRIGHTNESS,
            &[module.to_string(), sub_module.to_string(), value.to_string()],
        )
    }

    fn set_lcd(&self, name: &str, text: &str) -> Result<()> {
        let (address, _) = self.device(Kind::Lcd, name)?;
        self.send(cmd::SET_LCD_DISPLAY_I2C, &[address.to_string(), lcd_escape(text)])
    }
}

fn to_events(board: usize, m: Message) -> Option<BoardEvent> {
    let num = |s: &String| s.trim().parse::<u32>().ok();
    match (m.id, m.args.as_slice()) {
        (cmd::BUTTON_CHANGE, [name, state]) => Some(BoardEvent::Button {
            board,
            key: name.clone(),
            event: num(state)?,
        }),
        (cmd::ENCODER_CHANGE, [name, pos]) => Some(BoardEvent::Encoder {
            board,
            key: name.clone(),
            event: num(pos)?,
        }),
        (cmd::INPUT_SHIFT_REGISTER_CHANGE | cmd::INPUT_MULTIPLEXER_CHANGE, [dev, ch, state]) => {
            Some(BoardEvent::Button {
                board,
                key: format!("{dev}:{ch}"),
                event: num(state)?,
            })
        }
        (cmd::DEBUG_PRINT, [text, ..]) => Some(BoardEvent::Debug {
            board,
            text: text.clone(),
        }),
        _ => None,
    }
}

fn reader_loop<R: Read>(board: usize, mut r: R, mut dec: Decoder, tx: Sender<BoardEvent>, stop: &AtomicBool) {
    let mut buf = [0u8; 256];
    while !stop.load(Ordering::Relaxed) {
        match r.read(&mut buf) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => {
                for m in dec.push(&buf[..n]) {
                    if let Some(ev) = to_events(board, m) {
                        if tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
            Err(_) => {
                let _ = tx.send(BoardEvent::Disconnected { board });
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc::channel;

    /// Reader that replays canned bytes, then times out forever.
    struct Script(Cursor<Vec<u8>>, ErrorKind);
    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(self.1.into()),
                n => Ok(n),
            }
        }
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn info() -> BoardInfo {
        BoardInfo {
            name: "Test".into(),
            serial: "SN-1".into(),
            devices: parse_config("3.13.Led:3.12.Led2:4.2.3.4.1.15.MAX1:4.5.6.7.1.15.MAX2:7.39.16.2.LCD1:"),
            ..Default::default()
        }
    }

    #[test]
    fn handshake_reads_info_and_config() {
        let mut r = Script(
            Cursor::new(b"10,MobiFlight Mega,My Board,SN-1,3.1.4;10,1.5.Btn:3.13.Led:;".to_vec()),
            ErrorKind::TimedOut,
        );
        let mut w = Capture::default();
        let info = handshake(
            &mut r,
            &mut w,
            &mut Decoder::default(),
            "/dev/ttyACM0",
            1,
            Duration::from_millis(200),
        )
        .unwrap();
        assert_eq!(info.serial, "SN-1");
        assert_eq!(info.devices.len(), 2);
        assert_eq!(w.0.lock().unwrap().as_slice(), b"9;12;");
    }

    #[test]
    fn handshake_times_out() {
        let mut r = Script(Cursor::new(vec![]), ErrorKind::TimedOut);
        let err = handshake(
            &mut r,
            &mut Capture::default(),
            &mut Decoder::default(),
            "p",
            1,
            Duration::from_millis(30),
        );
        assert!(err.is_err());
    }

    #[test]
    fn output_commands_use_device_indexes() {
        let cap = Capture::default();
        let b = Board::new(info(), Box::new(cap.clone()));
        b.set_output("Led2", 1).unwrap();
        b.set_display("MAX2", 0, "1234", 0, 15).unwrap();
        b.set_lcd("LCD1", "a,b").unwrap();
        assert!(b.set_output("Nope", 1).is_err());
        let wire = String::from_utf8(cap.0.lock().unwrap().clone()).unwrap();
        assert_eq!(wire, "2,12,1;1,1,0,1234,0,15;25,0,a/\\,b;");
    }

    #[test]
    fn maps_input_events() {
        let (tx, rx) = channel();
        let mut dec = Decoder::default();
        let r = Script(
            Cursor::new(b"7,Btn,0;6,Enc,2;29,SR,4,1;".to_vec()),
            ErrorKind::BrokenPipe,
        );
        let handle =
            std::thread::spawn(move || reader_loop(0, r, std::mem::take(&mut dec), tx, &AtomicBool::new(false)));
        let evs: Vec<_> = (0..3)
            .map(|_| rx.recv_timeout(Duration::from_secs(1)).unwrap())
            .collect();
        drop(rx);
        let _ = handle.join();
        assert_eq!(
            evs[0],
            BoardEvent::Button {
                board: 0,
                key: "Btn".into(),
                event: 0
            }
        );
        assert_eq!(
            evs[1],
            BoardEvent::Encoder {
                board: 0,
                key: "Enc".into(),
                event: 2
            }
        );
        assert_eq!(
            evs[2],
            BoardEvent::Button {
                board: 0,
                key: "SR:4".into(),
                event: 1
            }
        );
    }

    #[test]
    fn controller_serial_matching() {
        let i = info();
        assert!(i.matches_controller("My Board/ SN-1"));
        assert!(i.matches_controller("SN-1"));
        assert!(!i.matches_controller("X/ SN-2"));
    }
}
