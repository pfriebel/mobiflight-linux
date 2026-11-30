//! Internal configuration model plus importers for MobiFlight `.mcc` (XML)
//! and `.mfproj` (JSON) files. Only X-Plane related content is kept.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::path::Path;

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
    Comparison { operand: String, value: String, if_value: String, else_value: String },
    Interpolation(Vec<(f64, f64)>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Display {
    /// Value only tracked (used by config references / preconditions).
    None,
    Pin { pin: String, brightness: u8, pwm: bool },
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
    Lcd { address: String, lines: Vec<String> },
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
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if text.trim_start().starts_with('<') {
        import_mcc(text, &name)
    } else if let Ok(project) = serde_json::from_str::<Project>(text) {
        Ok(Import { project, warnings: vec![] })
    } else {
        import_mfproj(text)
    }
}

fn skip_note(warnings: &mut Vec<String>, name: &str, why: &str) {
    warnings.push(format!("skipped '{name}': {why}"));
}

// ---------------------------------------------------------------- XML (.mcc)

pub fn import_mcc(xml: &str, name: &str) -> Result<Import> {
    let doc = roxmltree::Document::parse(xml).context("invalid XML")?;
    let mut project = Project { name: name.to_string(), items: vec![] };
    let mut warnings = Vec::new();
    for section in doc.root_element().children().filter(|n| n.is_element()) {
        let is_output = match section.tag_name().name() {
            "outputs" => true,
            "inputs" => false,
            _ => continue,
        };
        for cfg in section.children().filter(|n| n.has_tag_name("config")) {
            let Some(settings) = cfg.children().find(|n| n.has_tag_name("settings")) else {
                continue; // legacy Arcaze entries
            };
            let text = |tag: &str| {
                cfg.children().find(|n| n.has_tag_name(tag)).and_then(|n| n.text()).unwrap_or("").to_string()
            };
            let description = text("description");
            let active = text("active").eq_ignore_ascii_case("true");
            let guid = cfg.attribute("guid").unwrap_or_default().to_string();
            let result = if is_output { xml_output(settings) } else { xml_input(settings) };
            match result {
                Ok(Some((controller, kind))) => project.items.push(Item {
                    guid,
                    name: description,
                    active,
                    controller,
                    kind,
                    preconditions: xml_preconditions(settings),
                    config_refs: xml_refs(settings),
                }),
                Ok(None) => {}
                Err(e) => {
                    if active {
                        skip_note(&mut warnings, &description, &e.to_string());
                    }
                }
            }
        }
    }
    Ok(Import { project, warnings })
}

fn xml_output(s: roxmltree::Node) -> Result<Option<(String, ItemKind)>> {
    let source = s.children().find(|n| n.has_tag_name("source")).ok_or_else(|| anyhow!("no source"))?;
    let stype = source.attribute("type").unwrap_or_default();
    if stype != "XplaneDataRef" {
        if source.attribute("Value").unwrap_or_default().is_empty() && source.attribute("path").is_none() {
            return Ok(None); // empty placeholder row
        }
        bail!("source '{stype}' is not X-Plane");
    }
    let dataref = source.attribute("path").unwrap_or_default().to_string();

    let mut modifiers = Vec::new();
    if let Some(m) = s.children().find(|n| n.has_tag_name("modifiers")) {
        for n in m.children().filter(|n| n.is_element()) {
            if n.attribute("active").is_some_and(|a| !a.eq_ignore_ascii_case("true")) {
                continue;
            }
            let a = |k: &str| n.attribute(k).unwrap_or_default().to_string();
            match n.tag_name().name() {
                "transformation" => modifiers.push(Modifier::Transformation(a("expression"))),
                "comparison" => modifiers.push(Modifier::Comparison {
                    operand: a("operand"),
                    value: a("value"),
                    if_value: a("ifValue"),
                    else_value: a("elseValue"),
                }),
                "interpolation" => {
                    let pts = n
                        .children()
                        .filter(|v| v.has_tag_name("value"))
                        .filter_map(|v| Some((v.attribute("x")?.parse().ok()?, v.attribute("y")?.parse().ok()?)))
                        .collect();
                    modifiers.push(Modifier::Interpolation(pts));
                }
                _ => {}
            }
        }
    }

    let d = s.children().find(|n| n.has_tag_name("display")).ok_or_else(|| anyhow!("no display"))?;
    let a = |k: &str| d.attribute(k).unwrap_or_default().to_string();
    let controller = a("serial");
    let display = match d.attribute("type").unwrap_or_default() {
        "" | "-" => Display::None,
        "Output" => Display::Pin {
            pin: a("pin"),
            brightness: a("pinBrightness").parse().unwrap_or(255),
            pwm: a("pinPwm").eq_ignore_ascii_case("true"),
        },
        "Display Module" => Display::Led {
            address: format!("{}:{}", a("ledAddress"), if a("ledConnector").is_empty() { "1".into() } else { a("ledConnector") }),
            connector: 0,
            digits: split_nums(&a("ledDigits")),
            points: split_nums(&a("ledDecimalPoints")),
            padding: a("ledPadding").eq_ignore_ascii_case("true"),
            padding_char: a("ledPaddingChar").chars().next().unwrap_or(' '),
            reverse: a("ledReverseDigits").eq_ignore_ascii_case("true"),
            brightness_ref: Some(a("ledBrightnessRef")).filter(|r| !r.is_empty()),
        },
        "LcdDisplay" => Display::Lcd {
            address: a("address"),
            lines: d.children().filter(|n| n.has_tag_name("line")).map(|n| n.text().unwrap_or("").to_string()).collect(),
        },
        other => bail!("display type '{other}' is not supported"),
    };
    Ok(Some((controller, ItemKind::Output(Output { dataref, modifiers, display: normalize_led(display) }))))
}

fn split_nums(s: &str) -> Vec<u8> {
    s.split(',').filter_map(|p| p.trim().parse().ok()).collect()
}

/// Splits `"MAX1:2"` into name + connector (1-based, default 1).
fn normalize_led(d: Display) -> Display {
    match d {
        Display::Led { address, digits, points, padding, padding_char, reverse, brightness_ref, .. } => {
            let (name, connector) = match address.rsplit_once(':') {
                Some((n, c)) if c.parse::<u8>().is_ok() => (n.to_string(), c.parse().unwrap()),
                _ => (address, 1),
            };
            Display::Led { address: name, connector, digits, points, padding, padding_char, reverse, brightness_ref }
        }
        other => other,
    }
}

fn xml_input(s: roxmltree::Node) -> Result<Option<(String, ItemKind)>> {
    let controller = s.attribute("serial").unwrap_or_default().to_string();
    let dev_name = s.attribute("name").unwrap_or_default().to_string();
    let itype = s.attribute("type").unwrap_or_default();
    let (container, kind) = match itype {
        "Button" => ("button", InputKind::Button),
        "Encoder" => ("encoder", InputKind::Encoder),
        "InputShiftRegister" => ("inputShiftRegister", InputKind::Button),
        "InputMultiplexer" => ("inputMultiplexer", InputKind::Button),
        other => bail!("input type '{other}' is not supported"),
    };
    let node = s.children().find(|n| n.has_tag_name(container)).ok_or_else(|| anyhow!("no {container} node"))?;
    let key = match node.attribute("ExtPin") {
        Some(pin) => format!("{dev_name}:{pin}"),
        None => dev_name,
    };
    let mut actions = BTreeMap::new();
    for a in node.children().filter(|n| n.is_element() && n.tag_name().name().starts_with("on")) {
        match a.attribute("type") {
            Some("XplaneInputAction") => {
                actions.insert(
                    a.tag_name().name().to_string(),
                    Action {
                        command: a.attribute("inputType") == Some("Command"),
                        path: a.attribute("path").unwrap_or_default().to_string(),
                        expression: a.attribute("expression").unwrap_or_default().to_string(),
                    },
                );
            }
            Some(other) => bail!("action '{other}' is not X-Plane"),
            None => {}
        }
    }
    if actions.is_empty() {
        return Ok(None);
    }
    Ok(Some((controller, ItemKind::Input(Input { key, kind, actions }))))
}

fn xml_preconditions(s: roxmltree::Node) -> Vec<Precondition> {
    s.children()
        .filter(|n| n.has_tag_name("preconditions"))
        .flat_map(|p| p.children().filter(|n| n.has_tag_name("precondition")))
        .map(|p| {
            let a = |k: &str| p.attribute(k).unwrap_or_default().to_string();
            Precondition {
                kind: a("type"),
                reference: a("ref"),
                operand: a("operand"),
                value: a("value"),
                logic: if a("logic").is_empty() { "and".into() } else { a("logic") },
                active: a("active").eq_ignore_ascii_case("true"),
            }
        })
        .collect()
}

fn xml_refs(s: roxmltree::Node) -> Vec<ConfigRef> {
    s.children()
        .filter(|n| n.has_tag_name("configrefs"))
        .flat_map(|p| p.children().filter(|n| n.has_tag_name("configref")))
        .map(|r| ConfigRef {
            reference: r.attribute("ref").unwrap_or_default().to_string(),
            placeholder: r.attribute("placeholder").unwrap_or_default().to_string(),
            active: r.attribute("active").is_none_or(|a| a.eq_ignore_ascii_case("true")),
        })
        .collect()
}

// -------------------------------------------------------------- JSON (.mfproj)

fn s<'a>(v: &'a Json, key: &str) -> &'a str {
    v.get(key).and_then(Json::as_str).unwrap_or_default()
}

pub fn import_mfproj(text: &str) -> Result<Import> {
    let root: Json = serde_json::from_str(text).context("invalid JSON project")?;
    let mut project = Project { name: s(&root, "Name").to_string(), items: vec![] };
    let mut warnings = Vec::new();
    if let Some(sim) = root.get("Sim").and_then(Json::as_str) {
        if !sim.eq_ignore_ascii_case("xplane") {
            warnings.push(format!("project targets '{sim}', only X-Plane items are imported"));
        }
    }
    let files = root.get("ConfigFiles").and_then(Json::as_array).cloned().unwrap_or_default();
    for file in &files {
        for it in file.get("ConfigItems").and_then(Json::as_array).into_iter().flatten() {
            let name = s(it, "Name").to_string();
            let active = it.get("Active").and_then(Json::as_bool).unwrap_or(true);
            let result = match s(it, "Type") {
                "OutputConfigItem" => json_output(it),
                "InputConfigItem" => json_input(it),
                other => Err(anyhow!("item type '{other}'")),
            };
            match result {
                Ok(Some((controller, kind))) => project.items.push(Item {
                    guid: s(it, "GUID").to_string(),
                    name,
                    active,
                    controller,
                    kind,
                    preconditions: json_preconditions(it),
                    config_refs: json_refs(it),
                }),
                Ok(None) => {}
                Err(e) if active => skip_note(&mut warnings, &name, &e.to_string()),
                Err(_) => {}
            }
        }
    }
    Ok(Import { project, warnings })
}

fn controller_of(it: &Json) -> String {
    let c = it.get("Controller").cloned().unwrap_or(Json::Null);
    match s(&c, "Serial") {
        "" => s(it, "ModuleSerial").to_string(),
        serial => serial.to_string(),
    }
}

fn json_output(it: &Json) -> Result<Option<(String, ItemKind)>> {
    let source = it.get("Source").ok_or_else(|| anyhow!("no source"))?;
    if s(source, "Type") != "XplaneSource" {
        bail!("source '{}' is not X-Plane", s(source, "Type"));
    }
    let dataref = source.get("XplaneDataRef").map(|d| s(d, "Path")).unwrap_or_default().to_string();

    let mut modifiers = Vec::new();
    for m in it.pointer("/Modifiers/Items").and_then(Json::as_array).into_iter().flatten() {
        if !m.get("Active").and_then(Json::as_bool).unwrap_or(true) {
            continue;
        }
        match s(m, "Type") {
            "Transformation" => modifiers.push(Modifier::Transformation(s(m, "Expression").into())),
            "Comparison" => modifiers.push(Modifier::Comparison {
                operand: s(m, "Operand").into(),
                value: s(m, "Value").into(),
                if_value: s(m, "IfValue").into(),
                else_value: s(m, "ElseValue").into(),
            }),
            "Interpolation" => {
                let from_map: Vec<(f64, f64)> = m
                    .get("Values")
                    .and_then(Json::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_f64()?)))
                    .collect();
                let from_list = ["Items", "Values", "Points"]
                    .iter()
                    .find_map(|k| m.get(*k).and_then(Json::as_array))
                    .into_iter()
                    .flatten()
                    .filter_map(|p| {
                        let f = |k: &str| p.get(k).or_else(|| p.get(k.to_lowercase())).and_then(Json::as_f64);
                        Some((f("X")?, f("Y")?))
                    })
                    .collect::<Vec<_>>();
                let mut pts = if from_map.is_empty() { from_list } else { from_map };
                pts.sort_by(|a, b| a.0.total_cmp(&b.0));
                modifiers.push(Modifier::Interpolation(pts));
            }
            _ => {}
        }
    }

    let display = match it.get("Device") {
        None | Some(Json::Null) => Display::None,
        Some(d) => match s(d, "Type") {
            "Output" => Display::Pin {
                pin: [s(d, "Pin"), s(d, "DisplayPin")].into_iter().find(|p| !p.is_empty()).unwrap_or_default().into(),
                brightness: d.get("Brightness").or_else(|| d.get("DisplayPinBrightness")).and_then(Json::as_u64).unwrap_or(255) as u8,
                pwm: d.get("PwmMode").or_else(|| d.get("DisplayPinPWM")).and_then(Json::as_bool).unwrap_or(false),
            },
            "LedModule" | "Display Module" => {
                let list = |k: &str| -> Vec<u8> {
                    d.get(k)
                        .and_then(Json::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_u64().map(|n| n as u8)))
                        .collect()
                };
                let flag = |k: &str| d.get(k).and_then(Json::as_bool).unwrap_or(false);
                let connector = d.get("DisplayLedConnector").and_then(Json::as_u64).unwrap_or(0) as u8;
                let led = Display::Led {
                    address: s(d, "DisplayLedAddress").into(),
                    connector,
                    digits: list("DisplayLedDigits"),
                    points: list("DisplayLedDecimalPoints"),
                    padding: flag("DisplayLedPadding"),
                    padding_char: s(d, "DisplayLedPaddingChar").chars().next().unwrap_or(' '),
                    reverse: flag("DisplayLedReverseDigits"),
                    brightness_ref: Some(s(d, "DisplayLedBrightnessReference").to_string()).filter(|r| !r.is_empty()),
                };
                if connector == 0 { normalize_led(led) } else { led }
            }
            "LcdDisplay" => Display::Lcd {
                address: s(d, "Address").into(),
                lines: d
                    .get("Lines")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten()
                    .map(|l| l.as_str().unwrap_or("").to_string())
                    .collect(),
            },
            other => bail!("display type '{other}' is not supported"),
        },
    };
    Ok(Some((controller_of(it), ItemKind::Output(Output { dataref, modifiers, display }))))
}

fn json_input(it: &Json) -> Result<Option<(String, ItemKind)>> {
    let dev = it.get("Device").ok_or_else(|| anyhow!("no device"))?;
    let name = s(dev, "Name");
    let (container, kind) = match s(dev, "Type") {
        "Button" => ("button", InputKind::Button),
        "Encoder" => ("encoder", InputKind::Encoder),
        "InputShiftRegister" => ("inputShiftRegister", InputKind::Button),
        "InputMultiplexer" => ("inputMultiplexer", InputKind::Button),
        other => bail!("input type '{other}' is not supported"),
    };
    let node = it.get(container).ok_or_else(|| anyhow!("no {container} node"))?;
    let ext_pin = node.get("ExtPin").or_else(|| dev.get("ExtPin")).and_then(|v| {
        v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string))
    });
    let key = match ext_pin {
        Some(p) => format!("{name}:{p}"),
        None => name.to_string(),
    };
    let mut actions = BTreeMap::new();
    for (ev, a) in node.as_object().into_iter().flatten().filter(|(k, v)| k.starts_with("on") && v.is_object()) {
        match s(a, "Type") {
            "XplaneInputAction" => {
                actions.insert(
                    ev.clone(),
                    Action {
                        command: s(a, "InputType") == "Command",
                        path: s(a, "Path").into(),
                        expression: s(a, "Expression").into(),
                    },
                );
            }
            other => bail!("action '{other}' is not X-Plane"),
        }
    }
    if actions.is_empty() {
        return Ok(None);
    }
    Ok(Some((controller_of(it), ItemKind::Input(Input { key, kind, actions }))))
}

fn json_preconditions(it: &Json) -> Vec<Precondition> {
    it.get("Preconditions")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .map(|p| Precondition {
            kind: s(p, "PreconditionType").into(),
            reference: s(p, "PreconditionRef").into(),
            operand: s(p, "PreconditionOperand").into(),
            value: s(p, "PreconditionValue").into(),
            logic: if s(p, "PreconditionLogic").is_empty() { "and".into() } else { s(p, "PreconditionLogic").into() },
            active: p.get("PreconditionActive").and_then(Json::as_bool).unwrap_or(true),
        })
        .collect()
}

fn json_refs(it: &Json) -> Vec<ConfigRef> {
    it.get("ConfigRefs")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .map(|r| ConfigRef {
            reference: s(r, "Ref").into(),
            placeholder: s(r, "Placeholder").into(),
            active: r.get("Active").and_then(Json::as_bool).unwrap_or(true),
        })
        .collect()
}

// ------------------------------------------------------------ export (.mfproj)

fn controller_json(controller: &str) -> Json {
    let (name, serial) = controller.rsplit_once("/ ").unwrap_or(("", controller));
    serde_json::json!({ "Name": name, "Serial": serial })
}

fn item_json(it: &Item) -> Json {
    use serde_json::json;
    let mut obj = match &it.kind {
        ItemKind::Output(o) => {
            let modifiers: Vec<Json> = o
                .modifiers
                .iter()
                .filter_map(|m| match m {
                    Modifier::Transformation(e) => Some(json!({"Type": "Transformation", "Expression": e, "Active": true})),
                    Modifier::Comparison { operand, value, if_value, else_value } => Some(json!({
                        "Type": "Comparison", "Operand": operand, "Value": value,
                        "IfValue": if_value, "ElseValue": else_value, "Active": true
                    })),
                    Modifier::Interpolation(pts) => Some(json!({
                        "Type": "Interpolation",
                        "Values": pts.iter().map(|(x, y)| (x.to_string(), json!(y))).collect::<serde_json::Map<_, _>>(),
                        "Active": true
                    })),
                })
                .collect();
            let (device, device_type) = match &o.display {
                Display::None => (Json::Null, ""),
                Display::Pin { pin, brightness, pwm } => (
                    json!({"Name": pin, "Pin": pin, "Brightness": brightness, "PwmMode": pwm, "Type": "Output"}),
                    "Output",
                ),
                Display::Led { address, connector, digits, points, padding, padding_char, reverse, brightness_ref } => (
                    json!({
                        "Name": address, "DisplayLedAddress": address, "DisplayLedConnector": connector,
                        "DisplayLedModuleSize": 8, "DisplayLedPadding": padding,
                        "DisplayLedPaddingChar": padding_char.to_string(),
                        "DisplayLedDigits": digits.iter().map(u8::to_string).collect::<Vec<_>>(),
                        "DisplayLedDecimalPoints": points.iter().map(u8::to_string).collect::<Vec<_>>(),
                        "DisplayLedReverseDigits": reverse,
                        "DisplayLedBrightnessReference": brightness_ref.clone().unwrap_or_default(),
                        "Type": "LedModule"
                    }),
                    "Display Module",
                ),
                Display::Lcd { address, lines } => (
                    json!({"Name": address, "Address": address, "Lines": lines, "Type": "LcdDisplay"}),
                    "LcdDisplay",
                ),
            };
            let device_name = device.get("Name").cloned().unwrap_or(Json::Null);
            let mut v = json!({
                "Source": {"XplaneDataRef": {"Path": o.dataref}, "Type": "XplaneSource"},
                "TestValue": {"type": 1, "Float64": 1.0},
                "DeviceType": device_type,
                "Type": "OutputConfigItem",
                "Modifiers": {"Items": modifiers},
            });
            if !device.is_null() {
                v["Device"] = device;
                v["DeviceName"] = device_name;
            }
            v
        }
        ItemKind::Input(i) => {
            let (dev_name, ext_pin) = match i.key.rsplit_once(':') {
                Some((n, p)) if p.parse::<u32>().is_ok() => (n.to_string(), p.parse::<u32>().ok()),
                _ => (i.key.clone(), None),
            };
            let (container, dev_type) = match (i.kind, ext_pin) {
                (InputKind::Encoder, _) => ("encoder", "Encoder"),
                (InputKind::Button, Some(_)) => ("inputShiftRegister", "InputShiftRegister"),
                (InputKind::Button, None) => ("button", "Button"),
            };
            let mut node = serde_json::Map::new();
            for (ev, a) in &i.actions {
                node.insert(
                    ev.clone(),
                    json!({
                        "InputType": if a.command { "Command" } else { "DataRef" },
                        "Path": a.path, "Expression": a.expression, "Type": "XplaneInputAction"
                    }),
                );
            }
            if i.kind == InputKind::Button {
                node.insert("LongReleaseDelay".into(), json!(350));
                node.insert("HoldDelay".into(), json!(350));
                node.insert("RepeatDelay".into(), json!(0));
            }
            if let Some(p) = ext_pin {
                node.insert("ExtPin".into(), json!(p));
            }
            json!({
                container: node,
                "Device": {"Type": dev_type, "Name": dev_name},
                "DeviceType": dev_type,
                "DeviceName": dev_name,
                "Type": "InputConfigItem",
            })
        }
    };
    obj["GUID"] = json!(it.guid);
    obj["Active"] = json!(it.active);
    obj["Name"] = json!(it.name);
    obj["Controller"] = controller_json(&it.controller);
    obj["Preconditions"] = it
        .preconditions
        .iter()
        .map(|p| {
            json!({
                "PreconditionType": p.kind, "PreconditionRef": p.reference, "PreconditionSerial": null,
                "PreconditionPin": null, "PreconditionOperand": p.operand, "PreconditionValue": p.value,
                "PreconditionLogic": p.logic, "PreconditionActive": p.active
            })
        })
        .collect();
    obj["ConfigRefs"] = it
        .config_refs
        .iter()
        .map(|r| json!({"Active": r.active, "Ref": r.reference, "Placeholder": r.placeholder, "TestValue": "1"}))
        .collect();
    obj
}

impl Project {
    /// Builds a MobiFlight `.mfproj` document that MobiFlight Connector on Windows can open.
    pub fn to_mfproj(&self) -> Json {
        let items: Vec<Json> = self.items.iter().map(item_json).collect();
        serde_json::json!({
            "Name": self.name,
            "Sim": "xplane",
            "Aircraft": [],
            "Features": {"FSUIPC": false, "ProSim": false},
            "ConfigFiles": [{
                "Label": self.name, "FileName": null, "ReferenceOnly": false,
                "EmbedContent": true, "ConfigItems": items
            }],
            "_version": "0.10"
        })
    }

    pub fn save_mfproj(&self, path: &Path) -> Result<()> {
        std::fs::write(path, serde_json::to_string_pretty(&self.to_mfproj())?)?;
        Ok(())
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
        let outputs = imp.project.items.iter().filter(|i| matches!(i.kind, ItemKind::Output(_))).count();
        let inputs = imp.project.items.iter().filter(|i| matches!(i.kind, ItemKind::Input(_))).count();
        assert!(outputs > 5 && inputs > 20, "outputs={outputs} inputs={inputs}");

        let yaw = imp.project.items.iter().find(|i| i.name == "Yaw Damper Switch").unwrap();
        let ItemKind::Input(inp) = &yaw.kind else { panic!() };
        assert_eq!(inp.key, "INPUT_SR_1:29");
        assert_eq!(inp.actions["onPress"].expression, "0");
        assert!(!inp.actions["onPress"].command);
    }

    #[test]
    fn imports_led_modules_and_modifiers() {
        let imp = fixture("zibo_mcp_xp11.mcc");
        let crs = imp.project.items.iter().find(|i| i.name.contains("Captain's CRS")).unwrap();
        let ItemKind::Output(o) = &crs.kind else { panic!() };
        assert_eq!(o.dataref, "laminar/B738/autopilot/course_pilot");
        assert!(matches!(o.modifiers[0], Modifier::Comparison { .. }));
        let Display::Led { address, connector, digits, padding_char, .. } = &o.display else { panic!() };
        assert_eq!((address.as_str(), *connector, *padding_char), ("MAX1", 1, '0'));
        assert_eq!(digits, &[5, 6, 7]);
    }

    #[test]
    fn imports_encoders_and_precondition_refs() {
        let imp = fixture("zibo_efis_xp11.mcc");
        let enc = imp.project.items.iter().find(|i| i.name.contains("MINS Encoder")).unwrap();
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
                assert_eq!(serde_json::to_string(&a.kind).unwrap(), serde_json::to_string(&b.kind).unwrap(), "{}", a.name);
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
