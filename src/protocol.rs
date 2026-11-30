//! CmdMessenger wire codec used by MobiFlight firmware: `id,arg,arg;`
//! with `\` escaping `,` `;` and `\`.

pub const FIELD_SEP: u8 = b',';
pub const CMD_END: u8 = b';';
pub const ESCAPE: u8 = b'\\';

/// Command ids from `MobiFlightModule.Command`.
pub mod cmd {
    pub const SET_MODULE: u32 = 1;
    pub const SET_PIN: u32 = 2;
    pub const STATUS: u32 = 5;
    pub const SET_CONFIG: u32 = 11;
    pub const RESET_CONFIG: u32 = 13;
    pub const SAVE_CONFIG: u32 = 14;
    pub const CONFIG_SAVED: u32 = 15;
    pub const SET_NAME: u32 = 19;
    pub const ENCODER_CHANGE: u32 = 6;
    pub const BUTTON_CHANGE: u32 = 7;
    pub const GET_INFO: u32 = 9;
    pub const INFO: u32 = 10;
    pub const GET_CONFIG: u32 = 12;
    pub const SET_LCD_DISPLAY_I2C: u32 = 25;
    pub const SET_MODULE_BRIGHTNESS: u32 = 26;
    pub const ANALOG_CHANGE: u32 = 28;
    pub const INPUT_SHIFT_REGISTER_CHANGE: u32 = 29;
    pub const INPUT_MULTIPLEXER_CHANGE: u32 = 30;
    pub const DEBUG_PRINT: u32 = 0xFF;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: u32,
    pub args: Vec<String>,
}

pub fn escape(value: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    for b in value.bytes() {
        if matches!(b, FIELD_SEP | CMD_END | ESCAPE) {
            out.push(ESCAPE);
        }
        out.push(b);
    }
    out
}

pub fn encode(id: u32, args: &[String]) -> Vec<u8> {
    let mut out = id.to_string().into_bytes();
    for a in args {
        out.push(FIELD_SEP);
        out.extend(escape(a));
    }
    out.push(CMD_END);
    out
}

/// Incremental decoder; feed it raw serial bytes.
#[derive(Default)]
pub struct Decoder {
    fields: Vec<Vec<u8>>,
    current: Vec<u8>,
    escaped: bool,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Message> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.escaped {
                self.current.push(b);
                self.escaped = false;
                continue;
            }
            match b {
                ESCAPE => self.escaped = true,
                FIELD_SEP => self.fields.push(std::mem::take(&mut self.current)),
                CMD_END => {
                    self.fields.push(std::mem::take(&mut self.current));
                    let fields = std::mem::take(&mut self.fields);
                    if let Some(m) = Self::build(fields) {
                        out.push(m);
                    }
                }
                b'\r' | b'\n' => {}
                _ => self.current.push(b),
            }
        }
        out
    }

    fn build(fields: Vec<Vec<u8>>) -> Option<Message> {
        let mut it = fields.into_iter();
        let id = String::from_utf8_lossy(&it.next()?).trim().parse().ok()?;
        let args = it.map(|f| String::from_utf8_lossy(&f).into_owned()).collect();
        Some(Message { id, args })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_escapes() {
        let args = vec!["a,b".to_string(), "c;d\\e".to_string(), String::new()];
        let wire = encode(25, &args);
        assert_eq!(wire, b"25,a\\,b,c\\;d\\\\e,;");
        let msgs = Decoder::default().push(&wire);
        assert_eq!(msgs, vec![Message { id: 25, args }]);
    }

    #[test]
    fn decodes_split_chunks_and_newlines() {
        let mut d = Decoder::default();
        assert!(d.push(b"10,MobiFlight Me").is_empty());
        let m = d.push(b"ga,Name,SN-1,3.1.4;\r\n7,Btn,0;\n");
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].args, ["MobiFlight Mega", "Name", "SN-1", "3.1.4"]);
        assert_eq!(m[1], Message { id: 7, args: vec!["Btn".into(), "0".into()] });
    }

    #[test]
    fn drops_garbage_id() {
        assert!(Decoder::default().push(b"hello,1;").is_empty());
    }
}
