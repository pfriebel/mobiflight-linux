//! Internal configuration model. Importers live in [`mcc`] (MobiFlight XML)
//! and [`mfproj`] (MobiFlight JSON, import and export); only X-Plane content is kept.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::path::Path;

pub mod author;
pub mod expr;
mod mcc;
mod mfproj;

pub use mcc::import_mcc;
pub use mfproj::import_mfproj;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub guid: String,
    pub name: String,
    pub active: bool,
    /// Controller id as written by MobiFlight, e.g. `"My Board/ SN-123-abc"`.
    pub controller: String,
    pub kind: ItemKind,
    pub preconditions: Vec<Precondition>,
    pub config_refs: Vec<ConfigRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ItemKind {
    Output(Output),
    Input(Input),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Output {
    pub dataref: String,
    pub modifiers: Vec<Modifier>,
    pub display: Display,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Modifier {
    Transformation(String),
    Comparison {
        operand: String,
        value: String,
        if_value: String,
        else_value: String,
    },
    Interpolation(Vec<(f64, f64)>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Display {
    /// Value only tracked (used by config references / preconditions).
    None,
    Pin {
        pin: String,
        brightness: u8,
        pwm: bool,
    },
    Led {
        address: String,
        connector: u8,
        digits: Vec<u8>,
        points: Vec<u8>,
        padding: bool,
        padding_char: char,
        reverse: bool,
        brightness_ref: Option<String>,
    },
    Lcd {
        address: String,
        lines: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputKind {
    Button,
    Encoder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Input {
    /// Event key as emitted by the board: device name, or `"device:channel"`.
    pub key: String,
    pub kind: InputKind,
    /// Keyed by MobiFlight event name: `onPress`, `onRelease`, `onLeft`, ...
    pub actions: BTreeMap<String, Action>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    pub command: bool,
    pub path: String,
    pub expression: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Precondition {
    pub kind: String,
    pub reference: String,
    pub operand: String,
    pub value: String,
    pub logic: String,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigRef {
    pub reference: String,
    pub placeholder: String,
    pub active: bool,
}

pub struct Import {
    pub project: Project,
    pub warnings: Vec<String>,
}

impl Project {
    pub fn load_native(path: &Path) -> Result<Project> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save_native(&self, path: &Path) -> Result<()> {
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

/// Loads a `.mcc`, `.mfproj` or native project file.
pub fn load_any(path: &Path) -> Result<Import> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let text = text.trim_start_matches('\u{feff}');
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if text.trim_start().starts_with('<') {
        import_mcc(text, &name)
    } else if let Ok(project) = serde_json::from_str::<Project>(text) {
        Ok(Import {
            project,
            warnings: vec![],
        })
    } else {
        import_mfproj(text)
    }
}

fn skip_note(warnings: &mut Vec<String>, name: &str, why: &str) {
    warnings.push(format!("skipped '{name}': {why}"));
}

/// Splits `"MAX1:2"` into name + connector (1-based, default 1).
fn normalize_led(d: Display) -> Display {
    match d {
        Display::Led {
            address,
            digits,
            points,
            padding,
            padding_char,
            reverse,
            brightness_ref,
            ..
        } => {
            let (name, connector) = match address.rsplit_once(':') {
                Some((n, c)) if c.parse::<u8>().is_ok() => (n.to_string(), c.parse().unwrap()),
                _ => (address, 1),
            };
            Display::Led {
                address: name,
                connector,
                digits,
                points,
                padding,
                padding_char,
                reverse,
                brightness_ref,
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Import {
        load_any(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
    }

    #[test]
    fn imports_real_xplane_mcc() {
        let imp = fixture("zibo_ovh_xp12.mcc");
        let outputs = imp
            .project
            .items
            .iter()
            .filter(|i| matches!(i.kind, ItemKind::Output(_)))
            .count();
        let inputs = imp
            .project
            .items
            .iter()
            .filter(|i| matches!(i.kind, ItemKind::Input(_)))
            .count();
        assert!(outputs > 5 && inputs > 20, "outputs={outputs} inputs={inputs}");

        let yaw = imp
            .project
            .items
            .iter()
            .find(|i| i.name == "Yaw Damper Switch")
            .unwrap();
        let ItemKind::Input(inp) = &yaw.kind else { panic!() };
        assert_eq!(inp.key, "INPUT_SR_1:29");
        assert_eq!(inp.actions["onPress"].expression, "0");
        assert!(!inp.actions["onPress"].command);
    }

    #[test]
    fn imports_led_modules_and_modifiers() {
        let imp = fixture("zibo_mcp_xp11.mcc");
        let crs = imp
            .project
            .items
            .iter()
            .find(|i| i.name.contains("Captain's CRS"))
            .unwrap();
        let ItemKind::Output(o) = &crs.kind else { panic!() };
        assert_eq!(o.dataref, "laminar/B738/autopilot/course_pilot");
        assert!(matches!(o.modifiers[0], Modifier::Comparison { .. }));
        let Display::Led {
            address,
            connector,
            digits,
            padding_char,
            ..
        } = &o.display
        else {
            panic!()
        };
        assert_eq!((address.as_str(), *connector, *padding_char), ("MAX1", 1, '0'));
        assert_eq!(digits, &[5, 6, 7]);
    }

    #[test]
    fn imports_encoders_and_precondition_refs() {
        let imp = fixture("zibo_efis_xp11.mcc");
        let enc = imp
            .project
            .items
            .iter()
            .find(|i| i.name.contains("MINS Encoder"))
            .unwrap();
        let ItemKind::Input(inp) = &enc.kind else { panic!() };
        assert_eq!(inp.kind, InputKind::Encoder);
        assert_eq!(inp.actions.len(), 4);
        assert!(inp.actions["onRight"].command);
        assert!(imp.project.items.iter().any(|i| !i.preconditions.is_empty()));
    }

    #[test]
    fn imports_mfproj_and_reports_skips() {
        let imp = fixture("toliss_mini_ovh.mfproj");
        let bat = imp.project.items.iter().find(|i| i.name == "Battery 1").unwrap();
        let ItemKind::Input(inp) = &bat.kind else { panic!() };
        assert_eq!(inp.key, "Battery");
        assert_eq!(bat.controller, "SN-E46534B723383D36");
        assert_eq!(inp.actions["onPress"].path, "toliss_airbus/eleccommands/Bat1Toggle");
        // MobiFlight-variable and shift-register items cannot be mapped.
        assert!(imp.warnings.iter().any(|w| w.contains("not X-Plane")));
    }

    #[test]
    fn mfproj_export_roundtrips() {
        for f in ["zibo_mcp_xp11.mcc", "zibo_efis_xp11.mcc", "toliss_mini_ovh.mfproj"] {
            let imp = fixture(f);
            let doc = imp.project.to_mfproj();
            let back = import_mfproj(&doc.to_string()).unwrap();
            assert!(back.warnings.is_empty(), "{f}: {:?}", back.warnings);
            assert_eq!(back.project.items.len(), imp.project.items.len(), "{f}");
            for (a, b) in imp.project.items.iter().zip(&back.project.items) {
                assert_eq!((&a.guid, &a.name, a.active), (&b.guid, &b.name, b.active));
                assert_eq!(
                    serde_json::to_string(&a.kind).unwrap(),
                    serde_json::to_string(&b.kind).unwrap(),
                    "{}",
                    a.name
                );
                assert_eq!(a.preconditions.len(), b.preconditions.len());
            }
        }
    }

    #[test]
    fn native_roundtrip() {
        let imp = fixture("zibo_efis_xp11.mcc");
        let json = serde_json::to_string(&imp.project).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back.items.len(), imp.project.items.len());
    }
}
