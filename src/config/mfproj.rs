//! Import and export of MobiFlight `.mfproj` (JSON) project files.

use super::*;

fn s<'a>(v: &'a Json, key: &str) -> &'a str {
    v.get(key).and_then(Json::as_str).unwrap_or_default()
}

pub fn import_mfproj(text: &str) -> Result<Import> {
    let root: Json = serde_json::from_str(text).context("invalid JSON project")?;
    let mut project = Project::new(s(&root, "Name"));
    let mut warnings = Vec::new();
    if let Some(sim) = root.get("Sim").and_then(Json::as_str) {
        if !sim.eq_ignore_ascii_case("xplane") {
            warnings.push(format!("project targets '{sim}'; only X-Plane items are editable"));
        }
    }
    for (file, cf) in root
        .get("ConfigFiles")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        for it in cf.get("ConfigItems").and_then(Json::as_array).into_iter().flatten() {
            let parsed = match s(it, "Type") {
                "OutputConfigItem" => json_output(it),
                "InputConfigItem" => json_input(it),
                other => Err(anyhow!("item type '{other}'")),
            };
            let (controller, kind, preconditions, config_refs) = match parsed {
                Ok((controller, kind)) => (controller, kind, json_preconditions(it), json_refs(it)),
                Err(e) => {
                    warnings.push(format!("kept '{}' unchanged (not editable): {e}", s(it, "Name")));
                    let kind = ItemKind::Unsupported { reason: e.to_string() };
                    (controller_of(it), kind, vec![], vec![])
                }
            };
            let mut item = Item {
                guid: s(it, "GUID").to_string(),
                name: s(it, "Name").to_string(),
                active: it.get("Active").and_then(Json::as_bool).unwrap_or(true),
                controller,
                kind,
                preconditions,
                config_refs,
                file,
                origin: None,
            };
            item.origin = Some(Origin {
                raw: it.clone(),
                baseline: item_json(&item),
            });
            project.items.push(item);
        }
    }
    project.source = Some(root);
    Ok(Import { project, warnings })
}

/// Controller id in the `"<name>/ <serial>"` form also used by `.mcc` files.
fn controller_of(it: &Json) -> String {
    let c = it.get("Controller").cloned().unwrap_or(Json::Null);
    match (s(&c, "Name"), s(&c, "Serial")) {
        (_, "") => s(it, "ModuleSerial").to_string(),
        ("", serial) => serial.to_string(),
        (name, serial) => format!("{name}/ {serial}"),
    }
}

fn json_output(it: &Json) -> Result<(String, ItemKind)> {
    let source = it.get("Source").ok_or_else(|| anyhow!("no source"))?;
    if s(source, "Type") != "XplaneSource" {
        bail!("source '{}' is not X-Plane", s(source, "Type"));
    }
    let dataref = source
        .get("XplaneDataRef")
        .map(|d| s(d, "Path"))
        .unwrap_or_default()
        .to_string();

    let mut modifiers = Vec::new();
    for m in it
        .pointer("/Modifiers/Items")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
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
                pin: [s(d, "Pin"), s(d, "DisplayPin")]
                    .into_iter()
                    .find(|p| !p.is_empty())
                    .unwrap_or_default()
                    .into(),
                brightness: d
                    .get("Brightness")
                    .or_else(|| d.get("DisplayPinBrightness"))
                    .and_then(Json::as_u64)
                    .unwrap_or(255) as u8,
                pwm: d
                    .get("PwmMode")
                    .or_else(|| d.get("DisplayPinPWM"))
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
            },
            "LedModule" | "Display Module" => {
                let list = |k: &str| -> Vec<u8> {
                    d.get(k)
                        .and_then(Json::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|v| {
                            v.as_str()
                                .and_then(|s| s.parse().ok())
                                .or_else(|| v.as_u64().map(|n| n as u8))
                        })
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
                if connector == 0 {
                    normalize_led(led)
                } else {
                    led
                }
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
    Ok((
        controller_of(it),
        ItemKind::Output(Output {
            dataref,
            modifiers,
            display,
        }),
    ))
}

fn json_input(it: &Json) -> Result<(String, ItemKind)> {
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
        v.as_u64()
            .map(|n| n.to_string())
            .or_else(|| v.as_str().map(str::to_string))
    });
    let key = match ext_pin {
        Some(p) => format!("{name}:{p}"),
        None => name.to_string(),
    };
    let mut actions = BTreeMap::new();
    for (ev, a) in node
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, v)| k.starts_with("on") && v.is_object())
    {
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
    Ok((controller_of(it), ItemKind::Input(Input { key, kind, actions })))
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
            logic: if s(p, "PreconditionLogic").is_empty() {
                "and".into()
            } else {
                s(p, "PreconditionLogic").into()
            },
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

// ------------------------------------------------------------------ export

fn controller_json(controller: &str) -> Json {
    let (name, serial) = controller.rsplit_once("/ ").unwrap_or(("", controller));
    serde_json::json!({ "Name": name, "Serial": serial })
}

/// The `.mfproj` JSON mfx generates for an item (without the item's original JSON).
fn item_json(it: &Item) -> Json {
    use serde_json::json;
    let mut obj =
        match &it.kind {
            ItemKind::Unsupported { .. } => {
                return json!({"GUID": it.guid, "Active": it.active, "Name": it.name});
            }
            ItemKind::Output(o) => {
                let modifiers: Vec<Json> = o
                .modifiers
                .iter()
                .map(|m| match m {
                    Modifier::Transformation(e) => json!({"Type": "Transformation", "Expression": e, "Active": true}),
                    Modifier::Comparison { operand, value, if_value, else_value } => json!({
                        "Type": "Comparison", "Operand": operand, "Value": value,
                        "IfValue": if_value, "ElseValue": else_value, "Active": true
                    }),
                    Modifier::Interpolation(pts) => json!({
                        "Type": "Interpolation",
                        "Values": pts.iter().map(|(x, y)| (x.to_string(), json!(y))).collect::<serde_json::Map<_, _>>(),
                        "Active": true
                    }),
                })
                .collect();
                let (device, device_type) = match &o.display {
                    Display::None => (Json::Null, ""),
                    Display::Pin { pin, brightness, pwm } => (
                        json!({"Name": pin, "Pin": pin, "Brightness": brightness, "PwmMode": pwm, "Type": "Output"}),
                        "Output",
                    ),
                    Display::Led {
                        address,
                        connector,
                        digits,
                        points,
                        padding,
                        padding_char,
                        reverse,
                        brightness_ref,
                    } => (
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
                    // MobiFlight writes DeviceType/DeviceName only for outputs.
                    "Device": {"Type": dev_type, "Name": dev_name},
                    "Type": "InputConfigItem",
                })
            }
        };
    obj["GUID"] = json!(it.guid);
    obj["Active"] = json!(it.active);
    obj["Name"] = json!(it.name);
    // Same key order as MobiFlight: ..., GUID, Active, Name, Type, Controller.
    if let Some(t) = obj.as_object_mut().and_then(|o| o.shift_remove("Type")) {
        obj["Type"] = t;
    }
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

/// Three-way merge: starting from the original `raw` JSON, apply only the parts of
/// `generated` that differ from `baseline` (what mfx generated at import time).
/// Fields mfx doesn't model are left as they were.
fn merge(raw: &Json, baseline: &Json, generated: &Json) -> Json {
    if generated == baseline {
        return raw.clone();
    }
    let (Json::Object(r), Json::Object(b), Json::Object(g)) = (raw, baseline, generated) else {
        return generated.clone();
    };
    // A different device/source type is a different object, not an edit of the old one.
    if b.get("Type") != g.get("Type") {
        return generated.clone();
    }
    let mut out = r.clone();
    for (k, gv) in g {
        let v = match (r.get(k), b.get(k)) {
            (Some(rv), Some(bv)) => merge(rv, bv, gv),
            // mfx generates it but the file didn't have it, and it wasn't edited.
            (None, Some(bv)) if bv == gv => continue,
            _ => gv.clone(),
        };
        out.insert(k.clone(), v);
    }
    for k in b.keys().filter(|k| !g.contains_key(*k)) {
        out.shift_remove(k);
    }
    Json::Object(out)
}

fn export_item(it: &Item) -> Json {
    let generated = item_json(it);
    match &it.origin {
        Some(o) => merge(&o.raw, &o.baseline, &generated),
        // New items look like MobiFlight's own: no empty lists.
        None => {
            let mut g = generated;
            if let Some(obj) = g.as_object_mut() {
                for k in ["Preconditions", "ConfigRefs"] {
                    if obj.get(k).and_then(Json::as_array).is_some_and(Vec::is_empty) {
                        obj.shift_remove(k);
                    }
                }
            }
            g
        }
    }
}

impl Project {
    /// Builds the `.mfproj` document. Projects read from a `.mfproj` keep everything
    /// outside the edited fields exactly as it was.
    pub fn to_mfproj(&self) -> Json {
        let mut root = self.source.clone().unwrap_or_else(|| {
            // Same key order as MobiFlight writes.
            serde_json::json!({
                "Name": self.name,
                "ConfigFiles": [],
                "Sim": "xplane",
                "Aircraft": [],
                "Features": {"FSUIPC": false, "ProSim": false},
                "_version": "0.10"
            })
        });
        if root.get("Name").and_then(Json::as_str) != Some(self.name.as_str()) {
            root["Name"] = Json::from(self.name.clone());
        }
        let files = root
            .as_object_mut()
            .expect("mfproj root is an object")
            .entry("ConfigFiles")
            .or_insert_with(|| Json::Array(vec![]));
        if !files.is_array() {
            *files = Json::Array(vec![]);
        }
        let files = files.as_array_mut().unwrap();
        if files.is_empty() {
            files.push(serde_json::json!({
                "Label": self.name, "FileName": null, "ReferenceOnly": false, "EmbedContent": true, "ConfigItems": []
            }));
        }
        let mut per_file = vec![Vec::new(); files.len()];
        for it in &self.items {
            per_file[it.file.min(files.len() - 1)].push(export_item(it));
        }
        for (f, items) in files.iter_mut().zip(per_file) {
            if f.get("ConfigItems").is_some() || !items.is_empty() {
                f["ConfigItems"] = Json::Array(items);
            }
        }
        root
    }
}
