//! MobiFlight board configuration (`.mfmc`): the device layout stored in the board's EEPROM.
//! Reads/writes the XML file and converts to/from the firmware wire format
//! (`16.0.2.3.4.1.1.Name:8.6.5.0.Enc:1.9.Btn:`).

use crate::board::device::parse_config;
use anyhow::{anyhow, bail, Context, Result};
use std::fmt::Write as _;
use std::path::Path;

const TYPE_BUTTON: u8 = 1;
const TYPE_OUTPUT: u8 = 3;
const TYPE_ENCODER: u8 = 8;
const TYPE_LED_MODULE: u8 = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigDevice {
    Button {
        name: String,
        pin: u32,
    },
    Output {
        name: String,
        pin: u32,
    },
    LedModule {
        name: String,
        model_type: u32,
        din_pin: u32,
        cls_pin: u32,
        clk_pin: u32,
        brightness: u32,
        num_modules: u32,
    },
    Encoder {
        name: String,
        pin_left: u32,
        pin_right: u32,
        encoder_type: u32,
    },
    /// Device kinds this tool cannot upload; preserved verbatim so `.mfmc` files round-trip.
    Other {
        element: String,
        attrs: Vec<(String, String)>,
    },
}

impl ConfigDevice {
    pub fn name(&self) -> &str {
        match self {
            Self::Button { name, .. }
            | Self::Output { name, .. }
            | Self::LedModule { name, .. }
            | Self::Encoder { name, .. } => name,
            Self::Other { attrs, .. } => attrs.iter().find(|(k, _)| k == "Name").map_or("", |(_, v)| v),
        }
    }

    /// Wire-format entry (without the trailing `:`).
    fn to_wire(&self) -> Result<String> {
        let name = self.name();
        if name.is_empty() || name.contains([':', ';', ',']) {
            bail!("invalid device name '{name}' (must be non-empty and not contain : ; ,)");
        }
        Ok(match self {
            Self::Button { name, pin } => format!("{TYPE_BUTTON}.{pin}.{name}"),
            Self::Output { name, pin } => format!("{TYPE_OUTPUT}.{pin}.{name}"),
            Self::LedModule {
                name,
                model_type,
                din_pin,
                cls_pin,
                clk_pin,
                brightness,
                num_modules,
            } => {
                format!(
                    "{TYPE_LED_MODULE}.{model_type}.{din_pin}.{cls_pin}.{clk_pin}.{brightness}.{num_modules}.{name}"
                )
            }
            Self::Encoder {
                name,
                pin_left,
                pin_right,
                encoder_type,
            } => {
                format!("{TYPE_ENCODER}.{pin_left}.{pin_right}.{encoder_type}.{name}")
            }
            Self::Other { element, .. } => bail!("cannot upload unsupported device type <{element}> '{name}'"),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardConfig {
    pub module_type: String,
    pub module_name: String,
    pub power_saving_time: Option<u32>,
    pub devices: Vec<ConfigDevice>,
}

fn attr<'a>(n: &'a roxmltree::Node, key: &str) -> Result<&'a str> {
    n.attribute(key)
        .ok_or_else(|| anyhow!("<{}> is missing attribute {key}", n.tag_name().name()))
}

fn num(n: &roxmltree::Node, key: &str) -> Result<u32> {
    attr(n, key)?
        .trim()
        .parse()
        .with_context(|| format!("<{}> attribute {key} is not a number", n.tag_name().name()))
}

impl BoardConfig {
    pub fn parse(xml: &str) -> Result<Self> {
        let doc = roxmltree::Document::parse(xml).context("invalid .mfmc XML")?;
        let root = doc.root_element();
        if root.tag_name().name() != "Config" {
            bail!("not a MobiFlight board config (root <{}>)", root.tag_name().name());
        }
        let text = |tag: &str| {
            root.children()
                .find(|c| c.has_tag_name(tag))
                .and_then(|c| c.text())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let mut cfg = BoardConfig {
            module_type: text("ModuleType"),
            module_name: text("ModuleName"),
            power_saving_time: text("PowerSavingTime").parse().ok(),
            devices: vec![],
        };
        for n in root.children().filter(|c| c.is_element()) {
            let name = || attr(&n, "Name").map(str::to_string);
            let dev = match n.tag_name().name() {
                "ModuleType" | "ModuleName" | "PowerSavingTime" => continue,
                "Button" => ConfigDevice::Button {
                    name: name()?,
                    pin: num(&n, "Pin")?,
                },
                "Output" => ConfigDevice::Output {
                    name: name()?,
                    pin: num(&n, "Pin")?,
                },
                "LedModule" => ConfigDevice::LedModule {
                    name: name()?,
                    model_type: num(&n, "ModelType")?,
                    din_pin: num(&n, "DinPin")?,
                    cls_pin: num(&n, "ClsPin")?,
                    clk_pin: num(&n, "ClkPin")?,
                    brightness: num(&n, "Brightness")?,
                    num_modules: num(&n, "NumModules")?,
                },
                "Encoder" => ConfigDevice::Encoder {
                    name: name()?,
                    pin_left: num(&n, "PinLeft")?,
                    pin_right: num(&n, "PinRight")?,
                    encoder_type: num(&n, "EncoderType")?,
                },
                other => ConfigDevice::Other {
                    element: other.to_string(),
                    attrs: n
                        .attributes()
                        .map(|a| (a.name().to_string(), a.value().to_string()))
                        .collect(),
                },
            };
            cfg.devices.push(dev);
        }
        Ok(cfg)
    }

    pub fn to_xml(&self) -> String {
        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
        };
        let mut o = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<Config xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">\n",
        );
        let _ = writeln!(o, "  <ModuleType>{}</ModuleType>", esc(&self.module_type));
        let _ = writeln!(o, "  <ModuleName>{}</ModuleName>", esc(&self.module_name));
        if let Some(t) = self.power_saving_time {
            let _ = writeln!(o, "  <PowerSavingTime>{t}</PowerSavingTime>");
        }
        for d in &self.devices {
            let _ = match d {
                ConfigDevice::Button { name, pin } => writeln!(o, "  <Button Name=\"{}\" Pin=\"{pin}\" />", esc(name)),
                ConfigDevice::Output { name, pin } => writeln!(o, "  <Output Name=\"{}\" Pin=\"{pin}\" />", esc(name)),
                ConfigDevice::LedModule { name, model_type, din_pin, cls_pin, clk_pin, brightness, num_modules } => writeln!(
                    o,
                    "  <LedModule Name=\"{}\" ModelType=\"{model_type}\" DinPin=\"{din_pin}\" ClsPin=\"{cls_pin}\" ClkPin=\"{clk_pin}\" Brightness=\"{brightness}\" NumModules=\"{num_modules}\" />",
                    esc(name)
                ),
                ConfigDevice::Encoder { name, pin_left, pin_right, encoder_type } => writeln!(
                    o,
                    "  <Encoder Name=\"{}\" PinLeft=\"{pin_left}\" PinRight=\"{pin_right}\" EncoderType=\"{encoder_type}\" />",
                    esc(name)
                ),
                ConfigDevice::Other { element, attrs } => {
                    let a: String = attrs.iter().map(|(k, v)| format!(" {k}=\"{}\"", esc(v))).collect();
                    writeln!(o, "  <{element}{a} />")
                }
            };
        }
        o.push_str("</Config>");
        o
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        std::fs::write(path, self.to_xml()).with_context(|| format!("cannot write {}", path.display()))
    }

    /// Firmware config string, e.g. `1.9.xrf:8.6.5.0.Enc:`.
    pub fn to_wire(&self) -> Result<String> {
        let mut s = String::new();
        for d in &self.devices {
            s.push_str(&d.to_wire()?);
            s.push(':');
        }
        Ok(s)
    }

    /// Builds a config from a board's GetInfo/GetConfig data. Fails on device types it cannot represent.
    pub fn from_wire(module_type: &str, module_name: &str, wire: &str) -> Result<Self> {
        let mut devices = Vec::new();
        for item in wire
            .split(':')
            .map(|i| i.trim_matches(|c: char| c.is_whitespace() || c == ';'))
        {
            if item.is_empty() {
                continue;
            }
            devices.push(device_from_wire(item)?);
        }
        Ok(BoardConfig {
            module_type: module_type.to_string(),
            module_name: module_name.to_string(),
            power_saving_time: None,
            devices,
        })
    }
}

fn device_from_wire(item: &str) -> Result<ConfigDevice> {
    let parsed = parse_config(&format!("{item}:"));
    let d = parsed.first().ok_or_else(|| anyhow!("cannot parse device '{item}'"))?;
    let code: u8 = item.split('.').next().unwrap_or("").parse()?;
    let p = &d.pins;
    let need = |n: usize| -> Result<()> {
        if p.len() < n {
            bail!("device '{item}' has {} pin fields, expected {n}", p.len());
        }
        Ok(())
    };
    let name = d.name.clone();
    Ok(match code {
        TYPE_BUTTON => {
            need(1)?;
            ConfigDevice::Button { name, pin: p[0] }
        }
        TYPE_OUTPUT => {
            need(1)?;
            ConfigDevice::Output { name, pin: p[0] }
        }
        TYPE_ENCODER => {
            need(3)?;
            ConfigDevice::Encoder {
                name,
                pin_left: p[0],
                pin_right: p[1],
                encoder_type: p[2],
            }
        }
        TYPE_LED_MODULE => {
            need(6)?;
            ConfigDevice::LedModule {
                name,
                model_type: p[0],
                din_pin: p[1],
                cls_pin: p[2],
                clk_pin: p[3],
                brightness: p[4],
                num_modules: p[5],
            }
        }
        c => bail!("device type {c} ('{name}') is not supported yet"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../samples/adf.mfmc");
    const LIVE: &str =
        "16.0.2.3.4.1.1.LedModule:8.6.5.0.Encoder:8.8.7.0.Encoder 1:1.9.xrf:16.0.10.11.12.1.1.VOR2:8.15.16.0.encVOR2:";

    #[test]
    fn sample_matches_what_the_board_reports() {
        let cfg = BoardConfig::parse(SAMPLE).unwrap();
        assert_eq!(cfg.module_type, "MobiFlight Nano");
        assert_eq!(cfg.module_name, "adf");
        assert_eq!(cfg.power_saving_time, Some(600));
        assert_eq!(cfg.to_wire().unwrap(), LIVE);
    }

    #[test]
    fn wire_roundtrip() {
        let cfg = BoardConfig::from_wire("MobiFlight Nano", "adf", LIVE).unwrap();
        assert_eq!(cfg.devices, BoardConfig::parse(SAMPLE).unwrap().devices);
    }

    #[test]
    fn xml_roundtrip_is_stable() {
        let cfg = BoardConfig::parse(SAMPLE).unwrap();
        assert_eq!(cfg.to_xml(), SAMPLE.replace("\r\n", "\n"));
        assert_eq!(BoardConfig::parse(&cfg.to_xml()).unwrap(), cfg);
    }

    #[test]
    fn unknown_elements_survive_but_cannot_upload() {
        let xml =
            "<Config><ModuleType>M</ModuleType><ModuleName>n</ModuleName><Servo Name=\"s\" DataPin=\"3\" /></Config>";
        let cfg = BoardConfig::parse(xml).unwrap();
        assert!(cfg.to_xml().contains("<Servo Name=\"s\" DataPin=\"3\" />"));
        assert!(cfg.to_wire().is_err());
    }

    #[test]
    fn rejects_bad_names() {
        let d = ConfigDevice::Button {
            name: "a:b".into(),
            pin: 1,
        };
        assert!(d.to_wire().is_err());
    }
}
