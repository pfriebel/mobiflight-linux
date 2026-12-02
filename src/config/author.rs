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

// ---- assigning X-Plane actions to a board's controls ----
//
// MobiFlight recognises a board by the serial number in `Controller`; the name part is only
// shown. So items are matched to boards by serial, and renaming a board keeps them.

/// Controller id as MobiFlight writes it: `"<board name>/ <serial>"`.
pub fn controller_id(board_name: &str, serial: &str) -> String {
    format!("{board_name}/ {serial}")
}

/// The serial part of a controller id.
pub fn serial_of(controller: &str) -> &str {
    controller.rsplit_once("/ ").map_or(controller, |(_, s)| s)
}

/// The board name part of a controller id.
pub fn board_name_of(controller: &str) -> &str {
    controller.rsplit_once("/ ").map_or("", |(n, _)| n)
}

/// Items that belong to the board with this serial.
pub fn items_for_board<'a>(project: &'a Project, serial: &'a str) -> impl Iterator<Item = (usize, &'a Item)> + 'a {
    project
        .items
        .iter()
        .enumerate()
        .filter(move |(_, it)| serial_of(&it.controller) == serial)
}

fn button_input(it: &Item) -> Option<&Input> {
    match &it.kind {
        ItemKind::Input(i) if i.kind == InputKind::Button && !i.key.contains(':') => Some(i),
        _ => None,
    }
}

/// The item for button `device` on the board with this serial.
pub fn find_button(project: &Project, serial: &str, device: &str) -> Option<usize> {
    items_for_board(project, serial)
        .find(|(_, it)| button_input(it).is_some_and(|i| i.key == device))
        .map(|(i, _)| i)
}

/// Button events mfx edits (MobiFlight also has onHold, onLongRelease, onRepeat).
pub const BUTTON_EVENTS: [&str; 2] = ["onPress", "onRelease"];

/// Sets (`Some`) or clears (`None`) what one button event does. Creates the item when
/// needed (named after the control) and removes it when no event is left. The board name
/// in the item's controller id is brought up to date.
pub fn set_button_event(
    project: &mut Project,
    board_name: &str,
    serial: &str,
    device: &str,
    event: &str,
    action: Option<Action>,
) {
    let idx = match (find_button(project, serial, device), &action) {
        (Some(i), _) => i,
        (None, None) => return,
        (None, Some(_)) => {
            project.items.push(Item {
                guid: new_guid(),
                name: device.to_string(),
                active: true,
                controller: controller_id(board_name, serial),
                kind: ItemKind::Input(Input {
                    key: device.to_string(),
                    kind: InputKind::Button,
                    actions: BTreeMap::new(),
                }),
                preconditions: vec![],
                config_refs: vec![],
                file: 0,
                origin: None,
            });
            project.items.len() - 1
        }
    };
    let item = &mut project.items[idx];
    item.controller = controller_id(board_name, serial);
    let ItemKind::Input(input) = &mut item.kind else { return };
    match action {
        Some(a) => {
            input.actions.insert(event.to_string(), a);
        }
        None => {
            input.actions.remove(event);
        }
    }
    if input.actions.is_empty() {
        project.items.remove(idx);
    }
}

/// Points an item at another control of the same board (after a rename in the layout).
pub fn reassign(project: &mut Project, idx: usize, device: &str) {
    if let Some(ItemKind::Input(i)) = project.items.get_mut(idx).map(|it| &mut it.kind) {
        i.key = device.to_string();
    }
}

/// Where an item names its board control: the input key (`device` or `device:channel`)
/// or the output's pin / module name.
fn control_slot(it: &mut Item) -> Option<&mut String> {
    match &mut it.kind {
        ItemKind::Input(i) => Some(&mut i.key),
        ItemKind::Output(o) => match &mut o.display {
            Display::Pin { pin, .. } => Some(pin),
            Display::Led { address, .. } | Display::Lcd { address, .. } => Some(address),
            Display::None => None,
        },
        ItemKind::Unsupported { .. } => None,
    }
}

/// The control part of an input key or output target (without `:channel`).
fn control_of(key: &str) -> &str {
    key.split_once(':').map_or(key, |(d, _)| d)
}

/// GUIDs of the items of the board with this serial that use control `device`.
pub fn items_using(project: &Project, serial: &str, device: &str) -> Vec<String> {
    items_for_board(project, serial)
        .filter(|(_, it)| {
            let key = match &it.kind {
                ItemKind::Input(i) => &i.key,
                ItemKind::Output(o) => match &o.display {
                    Display::Pin { pin, .. } => pin,
                    Display::Led { address, .. } | Display::Lcd { address, .. } => address,
                    Display::None => return false,
                },
                ItemKind::Unsupported { .. } => return false,
            };
            control_of(key) == device
        })
        .map(|(_, it)| it.guid.clone())
        .collect()
}

/// Points the items with these GUIDs at control `device` (after the control was renamed
/// in the layout), keeping any `:channel`. An item still named after its old control is
/// renamed too. Returns how many items changed.
pub fn retarget(project: &mut Project, guids: &[String], device: &str) -> usize {
    let mut n = 0;
    for it in project.items.iter_mut().filter(|it| guids.contains(&it.guid)) {
        let name = it.name.clone();
        let Some(key) = control_slot(it) else { continue };
        let old = control_of(key).to_string();
        if old == device {
            continue;
        }
        *key = match key.split_once(':') {
            Some((_, channel)) => format!("{device}:{channel}"),
            None => device.to_string(),
        };
        if name == old {
            it.name = device.to_string();
        }
        n += 1;
    }
    n
}

/// Moves every item of the board `from_serial` to another board (for example after the
/// board got a new serial number). Returns how many moved.
pub fn move_board_items(project: &mut Project, from_serial: &str, board_name: &str, serial: &str) -> usize {
    let mut n = 0;
    for it in &mut project.items {
        if serial_of(&it.controller) == from_serial {
            it.controller = controller_id(board_name, serial);
            n += 1;
        }
    }
    n
}

/// Problems with an action that would stop it working in MobiFlight, if any.
pub fn check_action(a: &Action) -> Option<String> {
    if a.path.trim().is_empty() {
        return Some(
            if a.command {
                "enter a command"
            } else {
                "enter a dataref"
            }
            .into(),
        );
    }
    if a.path.contains(char::is_whitespace) {
        return Some("X-Plane paths have no spaces".into());
    }
    if !a.command {
        let vars: crate::config::expr::Vars = [('$', crate::config::expr::Value::Num(0.0))].into();
        if a.expression.trim().is_empty() {
            return Some("enter the value to set".into());
        }
        if let Err(e) = crate::config::expr::eval(&a.expression, &vars) {
            return Some(format!("value: {e:#}"));
        }
    }
    None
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
    fn renamed_control_keeps_its_items() {
        let mut p = Project::new("t");
        set_button_event(&mut p, "Board", "SN-1", "xrf", "onPress", Some(cmd("sim/a")));
        set_button_event(&mut p, "Other", "SN-2", "xrf", "onPress", Some(cmd("sim/b")));
        let t = parse_target(None, false, Some("MAX1:2"), &[0]).unwrap();
        p.items.push(output_item("Alt", "Board/ SN-1", "sim/alt", t, None));
        p.items
            .push(input_item("Mux", "Board/ SN-1", "xrf:3", false, &["onPress=cmd:sim/c".into()]).unwrap());

        let xrf = items_using(&p, "SN-1", "xrf");
        assert_eq!(retarget(&mut p, &xrf, "btnAp"), 2);
        let max = items_using(&p, "SN-1", "MAX1");
        assert_eq!(retarget(&mut p, &max, "Seg"), 1);
        let back = crate::config::import_mfproj(&p.to_mfproj().to_string())
            .unwrap()
            .project;
        let i = find_button(&back, "SN-1", "btnAp").expect("item follows the rename");
        assert_eq!(back.items[i].name, "btnAp");
        assert_eq!(actions(&back, i), [("onPress".to_string(), "sim/a".to_string())]);
        assert!(find_button(&back, "SN-2", "xrf").is_some(), "other board untouched");
        assert!(matches!(&back.items[2].kind, ItemKind::Output(o)
            if matches!(&o.display, Display::Led { address, .. } if address == "Seg")));
        assert!(matches!(&back.items[3].kind, ItemKind::Input(i) if i.key == "btnAp:3"));
        assert_eq!(back.items[3].name, "Mux", "custom item names are kept");
    }

    fn cmd(path: &str) -> Action {
        Action {
            command: true,
            path: path.into(),
            expression: "$".into(),
        }
    }

    fn actions(p: &Project, i: usize) -> Vec<(String, String)> {
        match &p.items[i].kind {
            ItemKind::Input(inp) => inp.actions.iter().map(|(e, a)| (e.clone(), a.path.clone())).collect(),
            _ => panic!("not an input"),
        }
    }

    #[test]
    fn button_events_create_update_and_remove_items() {
        let mut p = Project::new("A320");
        set_button_event(&mut p, "Radios", "SN-1", "btnAp", "onPress", Some(cmd("sim/ap")));
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].name, "btnAp");
        assert_eq!(p.items[0].controller, "Radios/ SN-1");
        set_button_event(&mut p, "Radios", "SN-1", "btnAp", "onRelease", Some(cmd("sim/b")));
        assert_eq!(
            actions(&p, 0),
            [
                ("onPress".into(), "sim/ap".into()),
                ("onRelease".into(), "sim/b".into())
            ]
        );
        // Same button name on another board is another item.
        set_button_event(&mut p, "Engines", "SN-2", "btnAp", "onPress", Some(cmd("sim/x")));
        assert_eq!(p.items.len(), 2);
        // Renamed board: matched by serial, name updated.
        set_button_event(&mut p, "Radio panel", "SN-1", "btnAp", "onPress", Some(cmd("sim/ap2")));
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.items[0].controller, "Radio panel/ SN-1");
        // Clearing every event removes the item; clearing a missing one does nothing.
        set_button_event(&mut p, "Radio panel", "SN-1", "btnAp", "onPress", None);
        set_button_event(&mut p, "Radio panel", "SN-1", "btnAp", "onRelease", None);
        set_button_event(&mut p, "Radio panel", "SN-1", "nope", "onPress", None);
        assert_eq!(p.items.len(), 1);
        assert_eq!(serial_of(&p.items[0].controller), "SN-2");
    }

    #[test]
    fn reassign_and_move_between_boards() {
        let mut p = Project::new("A320");
        set_button_event(&mut p, "Radios", "SN-1", "old", "onPress", Some(cmd("sim/a")));
        reassign(&mut p, 0, "new");
        assert_eq!(find_button(&p, "SN-1", "new"), Some(0));
        assert_eq!(move_board_items(&mut p, "SN-1", "Radios", "SN-9"), 1);
        assert_eq!(find_button(&p, "SN-9", "new"), Some(0));
        assert_eq!(board_name_of(&p.items[0].controller), "Radios");
    }

    #[test]
    fn new_button_item_looks_like_mobiflights_own() {
        let mut p = Project::new("A320");
        set_button_event(&mut p, "Radios", "SN-1", "Battery", "onPress", Some(cmd("sim/a")));
        let ours = &p.to_mfproj()["ConfigFiles"][0]["ConfigItems"][0];
        let text = std::fs::read_to_string("tests/fixtures/toliss_mini_ovh.mfproj").unwrap();
        let fixture: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap();
        let theirs = fixture["ConfigFiles"][0]["ConfigItems"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["Name"] == "Battery 1")
            .unwrap();
        let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(ours), keys(theirs));
        assert_eq!(keys(&ours["button"]), keys(&theirs["button"]));
        assert_eq!(
            ours["button"]["onPress"],
            serde_json::json!({
                "InputType": "Command", "Path": "sim/a", "Expression": "$", "Type": "XplaneInputAction"
            })
        );
    }

    #[test]
    fn action_checks() {
        assert!(check_action(&cmd("sim/a")).is_none());
        assert!(check_action(&cmd("")).is_some());
        assert!(check_action(&cmd("sim/a b")).is_some());
        let set = |e: &str| Action {
            command: false,
            path: "sim/x".into(),
            expression: e.into(),
        };
        assert!(check_action(&set("1-$")).is_none());
        assert!(check_action(&set("1-")).is_some());
        assert!(check_action(&set("")).is_some());
    }

    #[test]
    fn rejects_bad_specs() {
        assert!(parse_action("onPress=bogus:x").is_err());
        assert!(input_item("x", "c", "k", true, &["onPress=cmd:a".into()]).is_err());
        assert!(parse_target(Some("1"), false, Some("M"), &[1]).is_err());
    }
}
