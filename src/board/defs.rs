//! Embedded MobiFlight board definitions and USB matching.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Connection {
    #[serde(default = "default_delay")]
    pub connection_delay: u64,
    #[serde(default = "default_true")]
    pub dtr_enable: bool,
    #[serde(default)]
    pub extra_connection_retry: bool,
    #[serde(default)]
    pub delay_after_firmware_update: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Info {
    pub friendly_name: String,
    pub mobi_flight_type: String,
    #[serde(default)]
    pub firmware_base_name: String,
    #[serde(default)]
    pub latest_firmware_version: String,
    #[serde(default)]
    pub reset_firmware_file: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AvrDudeSettings {
    pub device: String,
    pub programmer: String,
    #[serde(default)]
    pub baud_rates: Vec<String>,
    #[serde(default)]
    pub timeout: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Board {
    pub connection: Connection,
    pub hardware_ids: Vec<String>,
    pub info: Info,
    #[serde(default)]
    pub avr_dude_settings: Option<AvrDudeSettings>,
}

fn default_delay() -> u64 {
    2000
}
fn default_true() -> bool {
    true
}

impl Default for Connection {
    fn default() -> Self {
        Connection {
            connection_delay: 2000,
            dtr_enable: true,
            extra_connection_retry: true,
            delay_after_firmware_update: 0,
        }
    }
}

const BOARD_FILES: [&str; 4] = [
    include_str!("../../boards/arduino_mega.board.json"),
    include_str!("../../boards/arduino_micro.board.json"),
    include_str!("../../boards/arduino_nano.board.json"),
    include_str!("../../boards/arduino_uno.board.json"),
];

pub fn all() -> Vec<Board> {
    BOARD_FILES
        .iter()
        .map(|s| serde_json::from_str(s).expect("embedded board definition is valid"))
        .collect()
}

/// Looks up a board by its firmware family: `nano`, `uno`, `mega` or `micro`.
pub fn by_key(key: &str) -> Option<Board> {
    let base = format!("mobiflight_{}", key.to_lowercase());
    all().into_iter().find(|b| b.info.firmware_base_name == base)
}

/// Extracts (vid, pid) from hardware id patterns like `^VID_2341&PID_0010`.
fn vid_pid(pattern: &str) -> Option<(u16, u16)> {
    let hex = |marker: &str| {
        let i = pattern.find(marker)? + marker.len();
        u16::from_str_radix(pattern.get(i..i + 4)?, 16).ok()
    };
    Some((hex("VID_")?, hex("PID_")?))
}

/// Finds the board definition for a USB id. Generic USB-serial chips (FTDI, CH340, ...)
/// are listed by several definitions; then the result is a merged definition named after
/// all of them, with the most patient connection settings. The real board type is only
/// known after the handshake, from the firmware.
pub fn match_usb(vid: u16, pid: u16) -> Option<Board> {
    let mut matches = all().into_iter().filter(|b| {
        b.hardware_ids
            .iter()
            .filter_map(|p| vid_pid(&p.to_uppercase()))
            .any(|(v, p)| v == vid && p == pid)
    });
    let mut board = matches.next()?;
    for other in matches {
        board.info.friendly_name = format!("{} / {}", board.info.friendly_name, other.info.friendly_name);
        let (c, o) = (&mut board.connection, &other.connection);
        c.connection_delay = c.connection_delay.max(o.connection_delay);
        c.extra_connection_retry |= o.extra_connection_retry;
        c.delay_after_firmware_update = c.delay_after_firmware_update.max(o.delay_after_firmware_update);
        board.avr_dude_settings = None; // ambiguous; flashing needs an explicit --type
    }
    Some(board)
}

#[derive(Debug, Clone)]
pub struct PortCandidate {
    pub port: String,
    pub description: String,
    pub board: Option<Board>,
}

/// Lists serial ports, flagging those whose USB ids match a known MobiFlight board.
pub fn discover() -> Vec<PortCandidate> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let (board, description) = match &p.port_type {
                serialport::SerialPortType::UsbPort(u) => (
                    match_usb(u.vid, u.pid),
                    format!(
                        "USB {:04x}:{:04x} {}",
                        u.vid,
                        u.pid,
                        u.product.clone().unwrap_or_default()
                    ),
                ),
                _ => (None, "non-USB".to_string()),
            };
            PortCandidate {
                port: p.port_name,
                description,
                board,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_boards_parse() {
        assert_eq!(all().len(), 4);
    }

    #[test]
    fn matches_mega_and_nano_ids() {
        assert_eq!(
            match_usb(0x2341, 0x0042).unwrap().info.friendly_name,
            "Arduino Mega 2560"
        );
        assert!(match_usb(0x1a86, 0x7523).unwrap().info.friendly_name.contains("Nano"));
        assert!(match_usb(0x1234, 0x5678).is_none());
    }

    #[test]
    fn shared_ftdi_id_is_ambiguous() {
        let b = match_usb(0x0403, 0x6001).unwrap();
        for name in ["Mega", "Nano", "Uno"] {
            assert!(b.info.friendly_name.contains(name), "{}", b.info.friendly_name);
        }
        assert_eq!(b.connection.connection_delay, 2000);
        assert!(b.connection.extra_connection_retry);
        assert!(b.avr_dude_settings.is_none());
    }
}
