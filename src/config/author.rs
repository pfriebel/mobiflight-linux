//! Helpers for building project items from the command line.

use crate::config::{Action, Display, Input, InputKind, Item, ItemKind, Modifier, Output, Project};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;

pub fn new_guid() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub enum Target {
    Pin {
        pin: String,
        pwm: bool,
    },
    /// MAX7219 module: `address` is the device name from the board, `connector` is 1-based.
    Segments {
        address: String,
        connector: u8,
        digits: Vec<u8>,
    },
}

pub fn parse_target(pin: Option<&str>, pwm: bool, seg: Option<&str>, digits: &[u8]) -> Result<Target> {
    match (pin, seg) {
        (Some(p), None) => Ok(Target::Pin {
            pin: p.to_string(),
            pwm,
        }),
        (None, Some(s)) => {
            let (address, connector) = match s.rsplit_once(':') {
                Some((a, c)) => (a.to_string(), c.parse().context("segment connector must be a number")?),
                None => (s.to_string(), 1),
            };
            if digits.is_empty() {
                bail!("--digits is required with --seg (e.g. --digits 0,1,2)");
            }
            Ok(Target::Segments {
                address,
                connector,
                digits: digits.to_vec(),
            })
        }
        _ => bail!("give exactly one of --pin or --seg"),
    }
}

pub fn output_item(name: &str, controller: &str, dataref: &str, target: Target, transform: Option<&str>) -> Item {
    let display = match target {
        Target::Pin { pin, pwm } => Display::Pin {
            pin,
            brightness: 255,
            pwm,
        },
        Target::Segments {
            address,
            connector,
            digits,
        } => Display::Led {
            address,
            connector,
            digits,
            points: vec![],
            padding: false,
            padding_char: '0',
            reverse: false,
            brightness_ref: None,
        },
    };
    Item {
        guid: new_guid(),
        name: name.to_string(),
        active: true,
        controller: controller.to_string(),
        kind: ItemKind::Output(Output {
            dataref: dataref.to_string(),
            modifiers: transform
                .map(|e| vec![Modifier::Transformation(e.to_string())])
                .unwrap_or_default(),
            display,
        }),
        preconditions: vec![],
        config_refs: vec![],
        file: 0,
        origin: None,
    }
}

/// Parses `EVENT=cmd:PATH` or `EVENT=set:PATH:EXPRESSION` (EXPRESSION defaults to `$`).
pub fn parse_action(spec: &str) -> Result<(String, Action)> {
    let (event, rest) = spec
        .split_once('=')
        .context("expected EVENT=cmd:PATH or EVENT=set:PATH[:EXPR]")?;
    let (kind, rest) = rest.split_once(':').context("expected cmd:PATH or set:PATH[:EXPR]")?;
    let action = match kind {
        "cmd" => Action {
            command: true,
            path: rest.to_string(),
            expression: "$".into(),
        },
        "set" => {
            let (path, expr) = rest.split_once(':').unwrap_or((rest, "$"));
            Action {
                command: false,
                path: path.to_string(),
                expression: expr.to_string(),
            }
        }
        other => bail!("unknown action kind '{other}' (use cmd or set)"),
    };
    Ok((event.to_string(), action))
}

pub fn input_item(name: &str, controller: &str, key: &str, encoder: bool, actions: &[String]) -> Result<Item> {
    let valid: &[&str] = if encoder {
        &["onLeft", "onLeftFast", "onRight", "onRightFast"]
    } else {
        &["onPress", "onRelease", "onLongRelease", "onHold", "onRepeat"]
    };
    let mut map = BTreeMap::new();
    for spec in actions {
        let (event, action) = parse_action(spec)?;
        if !valid.contains(&event.as_str()) {
            bail!("event '{event}' is not valid here; use one of {}", valid.join(", "));
        }
        map.insert(event, action);
    }
    if map.is_empty() {
        bail!("at least one --on EVENT=... is required");
    }
    Ok(Item {
        guid: new_guid(),
        name: name.to_string(),
        active: true,
        controller: controller.to_string(),
        kind: ItemKind::Input(Input {
            key: key.to_string(),
            kind: if encoder { InputKind::Encoder } else { InputKind::Button },
            actions: map,
        }),
        preconditions: vec![],
        config_refs: vec![],
        file: 0,
        origin: None,
    })
}

pub fn remove_by_name(project: &mut Project, name: &str) -> usize {
    let before = project.items.len();
    project.items.retain(|i| i.name != name);
    before - project.items.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_items_survive_mfproj_export() {
        let mut p = Project::new("t");
        let t = parse_target(None, false, Some("MAX1:2"), &[0, 1, 2]).unwrap();
        p.items
            .push(output_item("Alt", "Board/ SN-1", "sim/alt", t, Some("$ / 10")));
        p.items
            .push(input_item("Gear", "Board/ SN-1", "GearSw", false, &["onPress=cmd:sim/gear".into()]).unwrap());
        let back = crate::config::import_mfproj(&p.to_mfproj().to_string()).unwrap();
        assert!(back.warnings.is_empty(), "{:?}", back.warnings);
        assert_eq!(back.project.items.len(), 2);
        assert_eq!(back.project.items[0].controller, "Board/ SN-1");
    }

    #[test]
    fn rejects_bad_specs() {
        assert!(parse_action("onPress=bogus:x").is_err());
        assert!(input_item("x", "c", "k", true, &["onPress=cmd:a".into()]).is_err());
        assert!(parse_target(Some("1"), false, Some("M"), &[1]).is_err());
    }
}
