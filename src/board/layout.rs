//! Reading and writing a board's stored device layout (the `.mfmc` content) over serial.

use crate::board::defs;
use crate::board::mfmc::BoardConfig;
use crate::board::protocol::{cmd, encode, Decoder};
use crate::board::{handshake, read_until, BoardInfo};
use anyhow::{bail, Context, Result};
use std::collections::VecDeque;
use std::io::Write;
use std::time::Duration;

const CHUNK: usize = 60;

struct Link {
    reader: Box<dyn serialport::SerialPort>,
    writer: Box<dyn serialport::SerialPort>,
    dec: Decoder,
    info: BoardInfo,
}

fn open(port: &str) -> Result<Link> {
    let definition = defs::discover()
        .into_iter()
        .find(|p| p.port == port)
        .and_then(|p| p.board);
    let conn = definition.map(|b| b.connection).unwrap_or_default();
    let mut sp = serialport::new(port, 115_200)
        .timeout(Duration::from_millis(50))
        .open()
        .with_context(|| format!("cannot open {port}"))?;
    sp.write_data_terminal_ready(conn.dtr_enable).ok();
    std::thread::sleep(Duration::from_millis(conn.connection_delay));
    sp.clear(serialport::ClearBuffer::All).ok();
    let mut reader = sp.try_clone().context("cannot clone serial port")?;
    let mut dec = Decoder::default();
    let attempts = if conn.extra_connection_retry { 4 } else { 2 };
    let info = handshake(
        &mut reader,
        &mut sp,
        &mut dec,
        port,
        attempts,
        Duration::from_millis(1500),
    )?;
    Ok(Link {
        reader,
        writer: sp,
        dec,
        info,
    })
}

/// Reads the board's identity and stored device layout.
pub fn read(port: &str) -> Result<(BoardInfo, BoardConfig)> {
    let link = open(port)?;
    let cfg = BoardConfig::from_wire(&link.info.kind, &link.info.name, &link.info.raw_config)?;
    Ok((link.info, cfg))
}

fn send<W: Write>(w: &mut W, id: u32, args: &[String]) -> Result<()> {
    w.write_all(&encode(id, args))?;
    w.flush()?;
    Ok(())
}

pub fn chunks(wire: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for entry in wire.split_inclusive(':') {
        if !cur.is_empty() && cur.len() + entry.len() > CHUNK {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(entry);
        while cur.len() > CHUNK {
            let rest = cur.split_off(CHUNK);
            out.push(std::mem::replace(&mut cur, rest));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Writes `cfg` to the board's EEPROM and verifies it by reading it back.
/// The board's module type must match the file's.
pub fn write(port: &str, cfg: &BoardConfig) -> Result<BoardInfo> {
    let wire = cfg.to_wire()?;
    let mut link = open(port)?;
    if !cfg.module_type.is_empty() && cfg.module_type != link.info.kind {
        bail!(
            "config is for '{}' but the board on {port} is '{}'",
            cfg.module_type,
            link.info.kind
        );
    }
    let w = &mut link.writer;
    send(w, cmd::RESET_CONFIG, &[])?;
    for c in chunks(&wire) {
        send(w, cmd::SET_CONFIG, &[c])?;
        std::thread::sleep(Duration::from_millis(50));
    }
    send(w, cmd::SAVE_CONFIG, &[])?;
    let mut pending = VecDeque::new();
    // The firmware acknowledges with ConfigSaved; older builds may not, so verify by read-back instead.
    read_until(
        &mut link.reader,
        &mut link.dec,
        &mut pending,
        cmd::CONFIG_SAVED,
        Duration::from_secs(3),
    );
    if !cfg.module_name.is_empty() && cfg.module_name != link.info.name {
        send(&mut link.writer, cmd::SET_NAME, std::slice::from_ref(&cfg.module_name))?;
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(link);

    std::thread::sleep(Duration::from_millis(1500));
    let (info, readback) = read(port)?;
    if readback.to_wire()? != wire {
        bail!(
            "verification failed: board reports '{}', expected '{wire}'",
            info.raw_config
        );
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_split_on_device_boundaries_when_possible() {
        let wire = "16.0.2.3.4.1.1.LedModule:8.6.5.0.Encoder:8.8.7.0.Encoder 1:1.9.xrf:16.0.10.11.12.1.1.VOR2:8.15.16.0.encVOR2:";
        let c = chunks(wire);
        assert!(c.iter().all(|s| s.len() <= CHUNK && s.ends_with(':')));
        assert_eq!(c.concat(), wire);
    }

    #[test]
    fn oversized_entry_is_split_but_lossless() {
        let wire = format!("1.5.{}:", "x".repeat(150));
        let c = chunks(&wire);
        assert!(c.iter().all(|s| s.len() <= CHUNK));
        assert_eq!(c.concat(), wire);
    }
}
