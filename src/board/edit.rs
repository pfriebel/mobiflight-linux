//! Rules for editing a board's device layout ([`BoardConfig`]) before it is written:
//! which pins each device uses, what conflicts with what, and sensible defaults for
//! new devices. UI-independent so the GUI can stay thin.

use crate::board::defs::Board;
use crate::board::mfmc::{BoardConfig, ConfigDevice};
use std::collections::BTreeMap;

/// MAX7219/MAX7221 7-segment driver, the only LED module type mfx creates.
pub const LED_MODEL_MAX72XX: u32 = 0;

/// MobiFlight encoder types, indexed by `encoder_type`.
pub const ENCODER_TYPES: [&str; 5] = [
    "1 detent per cycle (00)",
    "1 detent per cycle (11)",
    "2 detents per cycle (00, 11)",
    "2 detents per cycle (01, 10)",
    "4 detents per cycle",
];

/// Device kinds that can be added to a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NewKind {
    Button,
    Output,
    Encoder,
    LedModule,
}

impl NewKind {
    pub const ALL: [NewKind; 4] = [NewKind::Button, NewKind::Encoder, NewKind::Output, NewKind::LedModule];

    pub fn label(self) -> &'static str {
        match self {
            NewKind::Button => "Button",
            NewKind::Output => "Output / LED",
            NewKind::Encoder => "Encoder",
            NewKind::LedModule => "7-segment (MAX7219)",
        }
    }

    pub fn of(d: &ConfigDevice) -> Option<NewKind> {
        Some(match d {
            ConfigDevice::Button { .. } => NewKind::Button,
            ConfigDevice::Output { .. } => NewKind::Output,
            ConfigDevice::Encoder { .. } => NewKind::Encoder,
            ConfigDevice::LedModule { .. } => NewKind::LedModule,
            ConfigDevice::Other { .. } => return None,
        })
    }

    fn base_name(self) -> &'static str {
        match self {
            NewKind::Button => "Button",
            NewKind::Output => "Output",
            NewKind::Encoder => "Encoder",
            NewKind::LedModule => "LedModule",
        }
    }

    fn limit(self, b: &Board) -> usize {
        let l = &b.module_limits;
        match self {
            NewKind::Button => l.max_buttons,
            NewKind::Output => l.max_outputs,
            NewKind::Encoder => l.max_encoders,
            NewKind::LedModule => l.max_led_segments,
        }
    }
}

/// Pins a device occupies, with the role of each (`"DIN"`, `"left"`, ...).
pub fn pins(d: &ConfigDevice) -> Vec<(u32, &'static str)> {
    match d {
        ConfigDevice::Button { pin, .. } | ConfigDevice::Output { pin, .. } => vec![(*pin, "pin")],
        ConfigDevice::Encoder {
            pin_left, pin_right, ..
        } => vec![(*pin_left, "left"), (*pin_right, "right")],
        ConfigDevice::LedModule {
            model_type,
            din_pin,
            cls_pin,
            clk_pin,
            ..
        } => {
            let mut v = vec![(*din_pin, "DIN"), (*clk_pin, "CLK")];
            // TM1637 modules have no chip-select line; the field is unused there.
            if *model_type == LED_MODEL_MAX72XX {
                v.insert(1, (*cls_pin, "CS"));
            }
            v
        }
        // Unknown devices: any attribute ending in "Pin" is a pin.
        ConfigDevice::Other { attrs, .. } => attrs
            .iter()
            .filter(|(k, _)| k.ends_with("Pin"))
            .filter_map(|(_, v)| v.trim().parse().ok())
            .map(|p| (p, "pin"))
            .collect(),
    }
}

/// Which device (index) uses each pin. Pins used twice keep the first user.
pub fn pin_owners(cfg: &BoardConfig) -> BTreeMap<u32, usize> {
    let mut m = BTreeMap::new();
    for (i, d) in cfg.devices.iter().enumerate() {
        for (p, _) in pins(d) {
            m.entry(p).or_insert(i);
        }
    }
    m
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Device the problem belongs to; `None` for the whole layout.
    pub device: Option<usize>,
    pub message: String,
}

fn problem(device: Option<usize>, message: String) -> Problem {
    Problem { device, message }
}

/// Everything that would stop `cfg` from working on `board` (when its definition is
/// known). An empty result means the layout can be written.
pub fn check(cfg: &BoardConfig, board: Option<&Board>) -> Vec<Problem> {
    let mut out = Vec::new();
    if cfg.module_name.trim().is_empty() {
        out.push(problem(None, "the board needs a name".into()));
    } else if cfg.module_name.contains([':', ';', ',']) {
        out.push(problem(None, "the board name can't contain : ; or ,".into()));
    }

    let mut seen_names: BTreeMap<&str, usize> = BTreeMap::new();
    let mut seen_pins: BTreeMap<u32, usize> = BTreeMap::new();
    for (i, d) in cfg.devices.iter().enumerate() {
        let name = d.name();
        if name.trim().is_empty() {
            out.push(problem(Some(i), "device has no name".into()));
        } else if name.contains([':', ';', ',']) {
            out.push(problem(Some(i), format!("'{name}': names can't contain : ; or ,")));
        } else if let Some(&first) = seen_names.get(name) {
            out.push(problem(
                Some(i),
                format!("'{name}' is also the name of device {}", first + 1),
            ));
        } else {
            seen_names.insert(name, i);
        }

        if let ConfigDevice::Other { element, .. } = d {
            out.push(problem(
                Some(i),
                format!("'{name}': {element} devices can't be written by mfx yet; remove it to write this layout"),
            ));
        }

        let mut own = Vec::new();
        for (p, role) in pins(d) {
            if own.contains(&p) {
                out.push(problem(Some(i), format!("'{name}' uses {} twice", pin_name(board, p))));
                continue;
            }
            own.push(p);
            if let Some(&other) = seen_pins.get(&p) {
                out.push(problem(
                    Some(i),
                    format!(
                        "'{name}' {role}: {} is already used by '{}'",
                        pin_name(board, p),
                        cfg.devices[other].name()
                    ),
                ));
            } else {
                seen_pins.insert(p, i);
            }
            if let Some(b) = board {
                if !b.pins.is_empty() && !b.pins.iter().any(|bp| bp.pin == p) {
                    out.push(problem(
                        Some(i),
                        format!("'{name}': pin {p} doesn't exist on the {}", b.info.friendly_name),
                    ));
                } else if NewKind::of(d).is_some() && !digital_capable(board, p) {
                    out.push(problem(
                        Some(i),
                        format!(
                            "'{name}' {role}: {} can only read analog values; pick another pin",
                            pin_name(board, p)
                        ),
                    ));
                }
            }
        }

        match d {
            ConfigDevice::LedModule {
                brightness,
                num_modules,
                ..
            } => {
                if *brightness > 15 {
                    out.push(problem(Some(i), format!("'{name}': brightness must be 0-15")));
                }
                if !(1..=8).contains(num_modules) {
                    out.push(problem(Some(i), format!("'{name}': 1-8 chained modules")));
                }
            }
            ConfigDevice::Encoder { encoder_type, .. } if *encoder_type as usize >= ENCODER_TYPES.len() => {
                out.push(problem(
                    Some(i),
                    format!("'{name}': unknown encoder type {encoder_type}"),
                ));
            }
            _ => {}
        }
    }

    if let Some(b) = board {
        for kind in NewKind::ALL {
            let n = count(cfg, kind);
            let max = kind.limit(b);
            if max > 0 && n > max {
                out.push(problem(
                    None,
                    format!("{n} × {} but the {} allows {max}", kind.label(), b.info.friendly_name),
                ));
            }
        }
        if let (Some(size), Ok(wire)) = (b.connection.eeprom_size, cfg.to_wire()) {
            if wire.len() > size {
                out.push(problem(
                    None,
                    format!(
                        "layout needs {} bytes but the board stores {size}; shorten device names or remove devices",
                        wire.len()
                    ),
                ));
            }
        }
    }
    out
}

fn count(cfg: &BoardConfig, kind: NewKind) -> usize {
    cfg.devices.iter().filter(|d| NewKind::of(d) == Some(kind)).count()
}

/// First name `base`, `base 2`, `base 3`, ... not used in `cfg`.
pub fn unique_name(cfg: &BoardConfig, base: &str) -> String {
    let taken = |n: &str| cfg.devices.iter().any(|d| d.name() == n);
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|i| format!("{base} {i}"))
        .find(|n| !taken(n))
        .expect("some name is free")
}

/// Digital pins on `board` (or 2..=13 when unknown) that no device uses.
pub fn free_pins(cfg: &BoardConfig, board: Option<&Board>) -> Vec<u32> {
    let used = pin_owners(cfg);
    digital_pins(board)
        .into_iter()
        .filter(|p| !used.contains_key(p))
        .collect()
}

/// Every pin on the board, including analog-only ones.
pub fn all_pins(board: Option<&Board>) -> Vec<u32> {
    match board {
        Some(b) if !b.pins.is_empty() => b.pins.iter().map(|p| p.pin).collect(),
        _ => (2..=13).collect(),
    }
}

/// Pins buttons, encoders, outputs and displays can use.
pub fn digital_pins(board: Option<&Board>) -> Vec<u32> {
    all_pins(board)
        .into_iter()
        .filter(|p| digital_capable(board, *p))
        .collect()
}

/// The Arduino label of an analog pin (`A0`, ...): analog pins are numbered in board order.
pub fn analog_name(board: Option<&Board>, pin: u32) -> Option<String> {
    let b = board?;
    let i = b.pins.iter().filter(|p| p.analog).position(|p| p.pin == pin)?;
    Some(format!("A{i}"))
}

/// `A3 (pin 17)` for analog pins, `pin 9` otherwise.
pub fn pin_name(board: Option<&Board>, pin: u32) -> String {
    match analog_name(board, pin) {
        Some(a) => format!("{a} (pin {pin})"),
        None => format!("pin {pin}"),
    }
}

/// Whether a pin works as a digital input/output. The Nano's A6 and A7 (ATmega328P
/// ADC6/ADC7) are analog inputs only; the board definitions don't say so.
pub fn digital_capable(board: Option<&Board>, pin: u32) -> bool {
    !(board.is_some_and(|b| b.key() == "nano") && matches!(pin, 20 | 21))
}

/// Whether a pin is shared with the I2C bus (used by LCDs).
pub fn is_i2c(board: Option<&Board>, pin: u32) -> bool {
    board.is_some_and(|b| b.pins.iter().any(|p| p.pin == pin && p.i2c))
}

/// A new device of `kind` with a unique name, placed on the lowest free pins.
/// Pins fall back to the lowest board pins when the board is full; `check` then reports it.
pub fn new_device(cfg: &BoardConfig, board: Option<&Board>, kind: NewKind) -> ConfigDevice {
    let name = unique_name(cfg, kind.base_name());
    let mut free = free_pins(cfg, board).into_iter().chain(digital_pins(board));
    let mut pin = || free.next().unwrap_or(2);
    match kind {
        NewKind::Button => ConfigDevice::Button { name, pin: pin() },
        NewKind::Output => {
            // Prefer a PWM pin so the output can be dimmed.
            let pwm = board.and_then(|b| {
                let free = free_pins(cfg, Some(b));
                b.pins.iter().find(|p| p.pwm && free.contains(&p.pin)).map(|p| p.pin)
            });
            ConfigDevice::Output {
                name,
                pin: pwm.unwrap_or_else(pin),
            }
        }
        NewKind::Encoder => ConfigDevice::Encoder {
            name,
            pin_left: pin(),
            pin_right: pin(),
            encoder_type: 0,
        },
        NewKind::LedModule => ConfigDevice::LedModule {
            name,
            model_type: LED_MODEL_MAX72XX,
            din_pin: pin(),
            cls_pin: pin(),
            clk_pin: pin(),
            brightness: 15,
            num_modules: 1,
        },
    }
}

/// A fresh, empty layout for a board type.
pub fn empty_layout(board: &Board, name: &str) -> BoardConfig {
    BoardConfig {
        module_type: board.info.mobi_flight_type.clone(),
        module_name: name.to_string(),
        power_saving_time: None,
        devices: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::defs;

    fn sample() -> BoardConfig {
        BoardConfig::parse(include_str!("../../samples/adf.mfmc")).unwrap()
    }

    fn nano() -> Board {
        defs::by_key("nano").unwrap()
    }

    #[test]
    fn real_layout_has_no_problems() {
        assert_eq!(check(&sample(), Some(&nano())), vec![]);
    }

    #[test]
    fn pin_conflicts_and_bad_names_are_reported() {
        let mut cfg = sample();
        let first = cfg.devices[0].name().to_string();
        cfg.devices.push(ConfigDevice::Button {
            name: first.clone(),
            pin: 2,
        });
        let p = check(&cfg, Some(&nano()));
        let last = cfg.devices.len() - 1;
        assert!(p
            .iter()
            .any(|p| p.device == Some(last) && p.message.contains("also the name")));
        assert!(p
            .iter()
            .any(|p| p.device == Some(last) && p.message.contains("pin 2 is already used")));
    }

    #[test]
    fn missing_pins_and_limits() {
        let nano = nano();
        let mut cfg = empty_layout(&nano, "t");
        cfg.devices.push(ConfigDevice::Button {
            name: "b".into(),
            pin: 40,
        });
        assert!(check(&cfg, Some(&nano))[0].message.contains("doesn't exist"));
        assert!(check(&cfg, None).is_empty());

        let mut cfg = empty_layout(&nano, "t");
        for _ in 0..19 {
            let d = new_device(&cfg, Some(&nano), NewKind::Button);
            cfg.devices.push(d);
        }
        assert!(check(&cfg, Some(&nano)).iter().any(|p| p.message.contains("allows 18")));
    }

    #[test]
    fn eeprom_size_is_enforced() {
        let nano = nano();
        let mut cfg = empty_layout(&nano, "t");
        for i in 0..6 {
            cfg.devices.push(ConfigDevice::Button {
                name: format!("{i}{}", "x".repeat(50)),
                pin: 2 + i,
            });
        }
        assert!(check(&cfg, Some(&nano)).iter().any(|p| p.message.contains("bytes")));
    }

    #[test]
    fn new_devices_get_unique_names_and_free_pins() {
        let nano = nano();
        let mut cfg = sample();
        let used = pin_owners(&cfg);
        // The sample leaves 5 digital pins free (13, A0, A3, A4, A5): enough for these 4.
        for kind in [NewKind::Button, NewKind::Encoder, NewKind::Output] {
            let d = new_device(&cfg, Some(&nano), kind);
            assert!(pins(&d).iter().all(|(p, _)| !used.contains_key(p)), "{d:?}");
            cfg.devices.push(d);
        }
        assert_eq!(check(&cfg, Some(&nano)), vec![]);
        // The sample already has "Encoder" and "Encoder 1".
        assert!(cfg.devices.iter().any(|d| d.name() == "Encoder 2"));
        // A 7-segment module needs 3 more pins; only 1 is left, so check() reports the clash
        // instead of using A6/A7.
        let d = new_device(&cfg, Some(&nano), NewKind::LedModule);
        assert!(pins(&d).iter().all(|(p, _)| *p != 20 && *p != 21));
        cfg.devices.push(d);
        assert!(check(&cfg, Some(&nano))
            .iter()
            .any(|p| p.message.contains("already used")));
        // The sample uses every PWM pin; on an empty board an output gets one.
        let ConfigDevice::Output { pin, .. } = new_device(&empty_layout(&nano, "t"), Some(&nano), NewKind::Output)
        else {
            unreachable!()
        };
        assert_eq!(pin, 3);
    }

    #[test]
    fn analog_pins_are_named_and_a6_a7_are_not_digital() {
        let nano = nano();
        let n = Some(&nano);
        assert_eq!(analog_name(n, 17).as_deref(), Some("A3"));
        assert_eq!(pin_name(n, 17), "A3 (pin 17)");
        assert_eq!(pin_name(n, 9), "pin 9");
        assert!(is_i2c(n, 18) && !is_i2c(n, 17));
        assert!(digital_capable(n, 19) && !digital_capable(n, 20));
        assert!(!digital_pins(n).contains(&21) && all_pins(n).contains(&21));
        let mega = defs::by_key("mega").unwrap();
        assert_eq!(analog_name(Some(&mega), 54).as_deref(), Some("A0"));
        assert!(digital_capable(Some(&mega), 20));

        let mut cfg = empty_layout(&nano, "t");
        cfg.devices.push(ConfigDevice::Button {
            name: "b".into(),
            pin: 20,
        });
        assert!(check(&cfg, n)[0].message.contains("A6 (pin 20) can only read analog"));
        // A full board never hands out A6/A7.
        let mut cfg = empty_layout(&nano, "t");
        for _ in 0..18 {
            let d = new_device(&cfg, n, NewKind::Button);
            cfg.devices.push(d);
        }
        assert!(cfg
            .devices
            .iter()
            .all(|d| pins(d).iter().all(|(p, _)| *p != 20 && *p != 21)));
    }

    #[test]
    fn tm1637_has_no_cs_pin() {
        let d = ConfigDevice::LedModule {
            name: "t".into(),
            model_type: 253,
            din_pin: 2,
            cls_pin: 0,
            clk_pin: 3,
            brightness: 7,
            num_modules: 1,
        };
        assert_eq!(pins(&d), vec![(2, "DIN"), (3, "CLK")]);
    }

    #[test]
    fn unsupported_devices_block_writing() {
        let xml = "<Config><ModuleType>MobiFlight Nano</ModuleType><ModuleName>n</ModuleName><Servo Name=\"s\" DataPin=\"3\" /></Config>";
        let cfg = BoardConfig::parse(xml).unwrap();
        assert_eq!(pins(&cfg.devices[0]), vec![(3, "pin")]);
        assert!(check(&cfg, Some(&nano()))[0].message.contains("can't be written"));
    }
}
