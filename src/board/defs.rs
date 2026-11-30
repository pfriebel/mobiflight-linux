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
    /// Bytes available for the stored device layout.
    #[serde(default, rename = "EEPROMSize")]
    pub eeprom_size: Option<usize>,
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
    #[serde(default)]
    pub module_limits: ModuleLimits,
    #[serde(default)]
    pub pins: Vec<Pin>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ModuleLimits {
    #[serde(default)]
    pub max_buttons: usize,
    #[serde(default)]
    pub max_outputs: usize,
    #[serde(default)]
    pub max_encoders: usize,
    #[serde(default)]
    pub max_led_segments: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pin {
    #[serde(rename = "Pin")]
    pub pin: u32,
    #[serde(rename = "isPWM", default)]
    pub pwm: bool,
    #[serde(rename = "isAnalog", default)]
    pub analog: bool,
    #[serde(rename = "isI2C", default)]
    pub i2c: bool,
}

impl Board {
    /// Firmware family used by `by_key` and flashing: `nano`, `uno`, `mega` or `micro`.
    pub fn key(&self) -> &str {
        self.info
            .firmware_base_name
            .strip_prefix("mobiflight_")
            .unwrap_or(&self.info.firmware_base_name)
    }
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
            eeprom_size: None,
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

/// Looks up a board by the type its firmware reports, e.g. `MobiFlight Nano`.
pub fn by_mobiflight_type(kind: &str) -> Option<Board> {
    all().into_iter().find(|b| b.info.mobi_flight_type == kind)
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
    fn pins_and_limits_are_loaded() {
        let nano = by_mobiflight_type("MobiFlight Nano").unwrap();
        assert_eq!(nano.key(), "nano");
        assert_eq!(nano.pins.len(), 20);
        assert!(nano.pins.iter().any(|p| p.pin == 3 && p.pwm));
        assert_eq!(nano.module_limits.max_buttons, 18);
        assert_eq!(nano.connection.eeprom_size, Some(286));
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
