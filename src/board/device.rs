//! Parsing of the firmware device list returned by GetConfig,
//! e.g. `1.5.Btn:3.13.Led:8.2.3.0.Enc:`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Button,
    Output,
    LedSegment,
    Lcd,
    Encoder,
    InputShiftRegister,
    InputMultiplexer,
    Other(u8),
}

impl Kind {
    fn from_code(code: u8) -> Self {
        match code {
            1 => Kind::Button,
            2 | 8 => Kind::Encoder,
            3 => Kind::Output,
            4 | 16 => Kind::LedSegment,
            7 => Kind::Lcd,
            12 => Kind::InputShiftRegister,
            14 => Kind::InputMultiplexer,
            c => Kind::Other(c),
        }
    }

    fn pin_count(code: u8) -> Option<usize> {
        match code {
            1 | 3 => Some(1),
            2 => Some(2),
            4 => Some(5),
            16 => Some(6),
            7 | 8 => Some(3),
            10 | 12 | 13 => Some(4),
            11 => Some(2),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub kind: Kind,
    pub name: String,
    pub pins: Vec<u32>,
}

pub fn parse_config(s: &str) -> Vec<Device> {
    s.split(':')
        .filter_map(|item| {
            let item = item.trim_matches(|c: char| c.is_whitespace() || c == ';');
            let mut parts = item.split('.');
            let code: u8 = parts.next()?.parse().ok()?;
            let rest: Vec<&str> = parts.collect();
            let limit = Kind::pin_count(code).unwrap_or(rest.len());
            let mut pins = Vec::new();
            for tok in rest.iter().take(limit) {
                match tok.parse::<u32>() {
                    Ok(p) => pins.push(p),
                    Err(_) => break,
                }
            }
            let name = rest[pins.len()..].join(".");
            (!name.is_empty()).then(|| Device {
                kind: Kind::from_code(code),
                name,
                pins,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed_devices() {
        let d = parse_config("1.5.Btn A:3.13.Led:4.2.3.4.1.15.MAX1:7.39.16.2.LCD1:8.2.3.0.Enc.1:");
        assert_eq!(d.len(), 5);
        assert_eq!(
            d[0],
            Device {
                kind: Kind::Button,
                name: "Btn A".into(),
                pins: vec![5]
            }
        );
        assert_eq!(d[2].kind, Kind::LedSegment);
        assert_eq!(d[2].pins, vec![2, 3, 4, 1, 15]);
        assert_eq!(d[3].pins, vec![39, 16, 2]);
        assert_eq!(d[4].name, "Enc.1");
    }

    #[test]
    fn empty_config() {
        assert!(parse_config("").is_empty());
    }
}
