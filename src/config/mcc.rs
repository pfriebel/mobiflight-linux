//! Importer for MobiFlight `.mcc` (XML) config files.

use super::*;

pub fn import_mcc(xml: &str, name: &str) -> Result<Import> {
    let doc = roxmltree::Document::parse(xml).context("invalid XML")?;
    let mut project = Project::new(name);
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
                cfg.children()
                    .find(|n| n.has_tag_name(tag))
                    .and_then(|n| n.text())
                    .unwrap_or("")
                    .to_string()
            };
            let description = text("description");
            let active = text("active").eq_ignore_ascii_case("true");
            let guid = cfg.attribute("guid").unwrap_or_default().to_string();
            let result = if is_output {
                xml_output(settings)
            } else {
                xml_input(settings)
            };
            match result {
                Ok(Some((controller, kind))) => project.items.push(Item {
                    guid,
                    name: description,
                    active,
                    controller,
                    kind,
                    preconditions: xml_preconditions(settings),
                    config_refs: xml_refs(settings),
                    file: 0,
                    origin: None,
                }),
                Ok(None) => {}
                // .mcc items can't be carried over verbatim into .mfproj, so they are lost.
                Err(e) => skip_note(&mut warnings, &description, &format!("{e} (dropped)")),
            }
        }
    }
    Ok(Import { project, warnings })
}

fn xml_output(s: roxmltree::Node) -> Result<Option<(String, ItemKind)>> {
    let source = s
        .children()
        .find(|n| n.has_tag_name("source"))
        .ok_or_else(|| anyhow!("no source"))?;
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

    let d = s
        .children()
        .find(|n| n.has_tag_name("display"))
        .ok_or_else(|| anyhow!("no display"))?;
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
            address: format!(
                "{}:{}",
                a("ledAddress"),
                if a("ledConnector").is_empty() {
                    "1".into()
                } else {
                    a("ledConnector")
                }
            ),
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
            lines: d
                .children()
                .filter(|n| n.has_tag_name("line"))
                .map(|n| n.text().unwrap_or("").to_string())
                .collect(),
        },
        other => bail!("display type '{other}' is not supported"),
    };
    Ok(Some((
        controller,
        ItemKind::Output(Output {
            dataref,
            modifiers,
            display: normalize_led(display),
        }),
    )))
}

fn split_nums(s: &str) -> Vec<u8> {
    s.split(',').filter_map(|p| p.trim().parse().ok()).collect()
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
    let node = s
        .children()
        .find(|n| n.has_tag_name(container))
        .ok_or_else(|| anyhow!("no {container} node"))?;
    let key = match node.attribute("ExtPin") {
        Some(pin) => format!("{dev_name}:{pin}"),
        None => dev_name,
    };
    let mut actions = BTreeMap::new();
    for a in node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name().starts_with("on"))
    {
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
                logic: if a("logic").is_empty() {
                    "and".into()
                } else {
                    a("logic")
                },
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
