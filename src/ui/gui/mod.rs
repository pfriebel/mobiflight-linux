//! Desktop GUI for configuring MobiFlight boards (`mfx gui`). The logic lives in
//! [`state`]; this module only draws it and turns clicks into [`Action`]s.

pub mod state;

use crate::board::device::Kind;
use crate::board::edit::{self, NewKind, ENCODER_TYPES, LED_MODEL_MAX72XX};
use crate::board::mfmc::ConfigDevice;
use eframe::egui::{self, Color32, RichText};
use state::{App, Confirm, Level, PortState, Replace, Tab};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub fn run() -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("mfx – MobiFlight boards")
            .with_app_id("mfx")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "mfx",
        options,
        Box::new(|cc| {
            let ctx = cc.egui_ctx.clone();
            let app = App::new(Arc::new(state::Hardware), Arc::new(move || ctx.request_repaint()));
            Ok(Box::new(Gui { app }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("cannot open the window: {e}"))
}

struct Gui {
    app: App,
}

/// Something the user clicked, applied after drawing so the UI can borrow the state freely.
enum Action {
    SelectPort(String),
    Replace(Replace),
    OpenDialog,
    SaveDialog {
        ask: bool,
    },
    Add(NewKind),
    Remove(usize),
    Move(usize, isize),
    SelectDevice(usize),
    Write,
    Connect,
    Disconnect,
    Toggle(Kind, String),
    Brightness(String, i32),
    /// Install firmware; `true` installs the reset (wipe) firmware.
    Flash(bool),
    Fetch,
    LoadReleases,
    Answer(bool),
    ClearEvents,
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.tick();
        let mut actions = Vec::new();
        let app = &mut self.app;

        egui::Panel::top("toolbar").show(ui, |ui| toolbar(ui, app, &mut actions));
        egui::Panel::bottom("status").show(ui, |ui| status(ui, app));
        egui::Panel::left("boards")
            .resizable(true)
            .default_size(240.0)
            .show(ui, |ui| boards(ui, app, &mut actions));
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut app.tab, Tab::Layout, RichText::new("Layout").heading());
                ui.selectable_value(&mut app.tab, Tab::Test, RichText::new("Test I/O").heading());
                ui.selectable_value(&mut app.tab, Tab::Firmware, RichText::new("Firmware").heading());
            });
            ui.separator();
            match app.tab {
                Tab::Layout => layout_tab(ui, app, &mut actions),
                Tab::Test => test_tab(ui, app, &mut actions),
                Tab::Firmware => firmware_tab(ui, app, &mut actions),
            }
        });
        confirm_dialog(ui.ctx(), app, &mut actions);

        for a in actions {
            apply(app, a);
        }
        // Live activity fades out, and boards are rescanned for hotplug.
        let every = if app.live.is_some() { 100 } else { 1000 };
        ui.ctx().request_repaint_after(Duration::from_millis(every));
    }
}

fn mfmc_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("MobiFlight board config", &["mfmc"])
}

fn apply(app: &mut App, a: Action) {
    match a {
        Action::SelectPort(p) => app.select_port(&p),
        Action::Replace(r) => app.replace(r),
        Action::OpenDialog => {
            if let Some(p) = mfmc_dialog().pick_file() {
                app.replace(Replace::OpenFile(p));
            }
        }
        Action::SaveDialog { ask } => {
            let current = app.doc.as_ref().and_then(|d| d.file.clone());
            let path = match current {
                Some(p) if !ask => Some(p),
                _ => {
                    let name = app.doc.as_ref().map(|d| d.cfg.module_name.clone()).unwrap_or_default();
                    mfmc_dialog().set_file_name(format!("{name}.mfmc")).save_file()
                }
            };
            if let Some(p) = path {
                app.save(&with_mfmc(p));
            }
        }
        Action::Add(k) => app.add_device(k),
        Action::Remove(i) => app.remove_device(i),
        Action::Move(i, d) => app.move_device(i, d),
        Action::SelectDevice(i) => app.device = Some(i),
        Action::Write => app.request_write(),
        Action::Connect => app.connect_live(),
        Action::Disconnect => app.disconnect_live(),
        Action::Toggle(k, n) => app.toggle_lit(k, &n),
        Action::Brightness(n, v) => app.set_brightness(&n, v),
        Action::Flash(reset) => app.request_flash(reset),
        Action::Fetch => app.fetch_firmware(),
        Action::LoadReleases => app.load_releases(),
        Action::Answer(y) => app.answer(y),
        Action::ClearEvents => {
            if let Some(l) = &mut app.live {
                l.events.clear();
            }
        }
    }
}

fn with_mfmc(p: PathBuf) -> PathBuf {
    if p.extension().is_some() {
        p
    } else {
        p.with_extension("mfmc")
    }
}

fn toolbar(ui: &mut egui::Ui, app: &App, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.menu_button("New layout", |ui| {
            for b in crate::board::defs::all() {
                if ui.button(&b.info.friendly_name).clicked() {
                    actions.push(Action::Replace(Replace::New(b.key().to_string())));
                }
            }
        });
        if ui.button("Open .mfmc…").clicked() {
            actions.push(Action::OpenDialog);
        }
        let has_doc = app.doc.is_some();
        if ui.add_enabled(has_doc, egui::Button::new("Save")).clicked() {
            actions.push(Action::SaveDialog { ask: false });
        }
        if ui.add_enabled(has_doc, egui::Button::new("Save as…")).clicked() {
            actions.push(Action::SaveDialog { ask: true });
        }
        ui.separator();
        if let Some(b) = &app.busy {
            ui.spinner();
            ui.label(b);
        }
    });
}

fn status(ui: &mut egui::Ui, app: &App) {
    egui::CollapsingHeader::new(match app.log.last() {
        Some((Level::Error, m)) => RichText::new(m).color(ui.visuals().error_fg_color),
        Some((_, m)) => RichText::new(m),
        None => RichText::new("ready"),
    })
    .id_salt("log")
    .show(ui, |ui| {
        egui::ScrollArea::vertical()
            .max_height(140.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (level, m) in &app.log {
                    match level {
                        Level::Error => ui.colored_label(ui.visuals().error_fg_color, m),
                        Level::Info => ui.label(m),
                    };
                }
            });
    });
}

fn boards(ui: &mut egui::Ui, app: &App, actions: &mut Vec<Action>) {
    ui.heading("Boards");
    if app.ports.is_empty() {
        ui.label("No USB serial devices. Plug in a board.");
    }
    for p in &app.ports {
        let selected = app.port.as_deref() == Some(p.port.as_str());
        let (title, detail) = match app.port_state.get(&p.port) {
            Some(PortState::Board(i)) => (i.name.clone(), format!("{}, firmware {}", i.kind, i.version)),
            Some(PortState::Failed(_)) => ("No MobiFlight firmware".into(), "flash it on the Firmware tab".into()),
            _ => (
                p.board
                    .as_ref()
                    .map_or("Unknown device".into(), |b| b.info.friendly_name.clone()),
                "not read yet".into(),
            ),
        };
        let text = format!("{title}\n{detail}\n{}", p.port);
        let r = ui.add_sized([ui.available_width(), 0.0], egui::Button::selectable(selected, text));
        let r = match app.port_state.get(&p.port) {
            Some(PortState::Failed(e)) => r.on_hover_text(e),
            _ => r.on_hover_text(&p.description),
        };
        if r.clicked() {
            actions.push(Action::SelectPort(p.port.clone()));
        }
    }
    ui.add_space(8.0);
    if let Some(p) = &app.port {
        if ui
            .add_enabled(app.busy.is_none(), egui::Button::new("Read layout from board"))
            .clicked()
        {
            actions.push(Action::Replace(Replace::ReadBoard(p.clone())));
        }
    }
}

fn kind_label(d: &ConfigDevice) -> String {
    match d {
        ConfigDevice::Other { element, .. } => element.clone(),
        d => NewKind::of(d).map(|k| k.label().to_string()).unwrap_or_default(),
    }
}

fn pins_text(d: &ConfigDevice, def: Option<&crate::board::defs::Board>) -> String {
    edit::pins(d)
        .iter()
        .map(|(p, role)| {
            let p = edit::analog_name(def, *p).unwrap_or_else(|| p.to_string());
            if *role == "pin" {
                p
            } else {
                format!("{role} {p}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn layout_tab(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    let busy = app.busy.is_some();
    let blocker = app.write_blocker();
    let selected = app.device;
    let Some(doc) = &mut app.doc else {
        ui.label("Select a board on the left to read its layout, or start a new layout / open a .mfmc file.");
        return;
    };
    let problems = doc.problems();

    ui.horizontal(|ui| {
        ui.label("Board name");
        ui.add(egui::TextEdit::singleline(&mut doc.cfg.module_name).desired_width(180.0));
        ui.label(RichText::new(&doc.cfg.module_type).weak());
        if let Some(f) = &doc.file {
            ui.label(RichText::new(f.display().to_string()).weak());
        }
    });
    ui.horizontal(|ui| {
        let write = ui.add_enabled(blocker.is_none() && !busy, egui::Button::new("Write to board"));
        let write = match &blocker {
            Some(why) => write.on_disabled_hover_text(why),
            None => write.on_hover_text("store this layout on the selected board and verify it"),
        };
        if write.clicked() {
            actions.push(Action::Write);
        }
        if doc.differs_from_board() {
            ui.colored_label(ui.visuals().warn_fg_color, "Not written to the board yet");
        } else if doc.board.is_some() {
            ui.label(RichText::new("Same as on the board").weak());
        }
        if doc.dirty() {
            ui.colored_label(ui.visuals().warn_fg_color, "Unsaved changes");
        }
    });
    ui.separator();

    egui::Panel::right("device_editor")
        .resizable(true)
        .default_size(320.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                match selected.filter(|i| *i < doc.cfg.devices.len()) {
                    Some(i) => device_editor(ui, doc, i, actions),
                    None => {
                        ui.label("Select a device to edit it.");
                    }
                }
                ui.add_space(12.0);
                pin_map(ui, doc, selected);
            });
        });

    ui.horizontal(|ui| {
        ui.label("Add:");
        for k in NewKind::ALL {
            if ui.button(k.label()).clicked() {
                actions.push(Action::Add(k));
            }
        }
    });
    if !problems.is_empty() {
        ui.add_space(4.0);
        for p in &problems {
            ui.colored_label(ui.visuals().error_fg_color, format!("Problem: {}", p.message));
        }
    }
    ui.add_space(4.0);
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("devices").striped(true).num_columns(3).show(ui, |ui| {
            ui.strong("Device");
            ui.strong("Type");
            ui.strong("Pins");
            ui.end_row();
            for (i, d) in doc.cfg.devices.iter().enumerate() {
                let bad = problems.iter().any(|p| p.device == Some(i));
                let mut name = RichText::new(d.name());
                if bad {
                    name = name.color(ui.visuals().error_fg_color);
                }
                if ui.selectable_label(selected == Some(i), name).clicked() {
                    actions.push(Action::SelectDevice(i));
                }
                ui.label(kind_label(d));
                ui.label(pins_text(d, doc.def.as_ref()));
                ui.end_row();
            }
        });
        if doc.cfg.devices.is_empty() {
            ui.label("No devices yet. Add one above.");
        }
    });
}

/// Owner name of every used pin, for pin pickers.
fn owners(doc: &state::Doc) -> BTreeMap<u32, Vec<String>> {
    let mut m: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for d in &doc.cfg.devices {
        for (p, _) in edit::pins(d) {
            m.entry(p).or_default().push(d.name().to_string());
        }
    }
    m
}

fn device_editor(ui: &mut egui::Ui, doc: &mut state::Doc, i: usize, actions: &mut Vec<Action>) {
    let owners = owners(doc);
    let def = doc.def.clone();
    let all = edit::digital_pins(def.as_ref());
    let pwm: Vec<u32> = doc
        .def
        .as_ref()
        .map(|b| b.pins.iter().filter(|p| p.pwm).map(|p| p.pin).collect())
        .unwrap_or_default();
    let n = doc.cfg.devices.len();
    let dev = &mut doc.cfg.devices[i];
    let own_name = dev.name().to_string();

    ui.heading(kind_label(dev));
    ui.horizontal(|ui| {
        if ui.add_enabled(i > 0, egui::Button::new("Move up")).clicked() {
            actions.push(Action::Move(i, -1));
        }
        if ui.add_enabled(i + 1 < n, egui::Button::new("Move down")).clicked() {
            actions.push(Action::Move(i, 1));
        }
        if ui.button("Remove").clicked() {
            actions.push(Action::Remove(i));
        }
    });
    ui.add_space(4.0);

    let pin = |ui: &mut egui::Ui, label: &str, value: &mut u32| {
        ui.label(label);
        let describe = |p: u32| {
            let users: Vec<&String> = owners.get(&p).map(|v| v.iter().collect()).unwrap_or_default();
            let others: Vec<&&String> = users.iter().filter(|u| ***u != own_name).collect();
            let mut s = match edit::analog_name(def.as_ref(), p) {
                Some(a) => format!("{a}  (pin {p})"),
                None => format!("{p}"),
            };
            if pwm.contains(&p) {
                s.push_str("  PWM");
            }
            if edit::is_i2c(def.as_ref(), p) {
                s.push_str("  I2C");
            }
            if !others.is_empty() {
                s.push_str(&format!(
                    "  (used by {})",
                    others.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            s
        };
        egui::ComboBox::from_id_salt(("pin", label))
            .selected_text(describe(*value))
            .width(200.0)
            .show_ui(ui, |ui| {
                for p in &all {
                    ui.selectable_value(value, *p, describe(*p));
                }
            });
        ui.end_row();
    };

    egui::Grid::new("device_fields")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| match dev {
            ConfigDevice::Button { name, pin: p } | ConfigDevice::Output { name, pin: p } => {
                ui.label("Name");
                ui.text_edit_singleline(name);
                ui.end_row();
                pin(ui, "Pin", p);
            }
            ConfigDevice::Encoder {
                name,
                pin_left,
                pin_right,
                encoder_type,
            } => {
                ui.label("Name");
                ui.text_edit_singleline(name);
                ui.end_row();
                pin(ui, "Left pin", pin_left);
                pin(ui, "Right pin", pin_right);
                ui.label("Type");
                egui::ComboBox::from_id_salt("enc_type")
                    .selected_text(ENCODER_TYPES.get(*encoder_type as usize).copied().unwrap_or("?"))
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for (t, label) in ENCODER_TYPES.iter().enumerate() {
                            ui.selectable_value(encoder_type, t as u32, *label);
                        }
                    });
                ui.end_row();
            }
            ConfigDevice::LedModule {
                name,
                model_type,
                din_pin,
                cls_pin,
                clk_pin,
                brightness,
                num_modules,
            } => {
                ui.label("Name");
                ui.text_edit_singleline(name);
                ui.end_row();
                if *model_type != LED_MODEL_MAX72XX {
                    ui.label("Model");
                    ui.label(format!("type {model_type} (kept as-is)"));
                    ui.end_row();
                }
                pin(ui, "DIN pin", din_pin);
                if *model_type == LED_MODEL_MAX72XX {
                    pin(ui, "CS pin", cls_pin);
                }
                pin(ui, "CLK pin", clk_pin);
                ui.label("Brightness");
                ui.add(egui::Slider::new(brightness, 0..=15));
                ui.end_row();
                ui.label("Modules");
                ui.add(egui::Slider::new(num_modules, 1..=8))
                    .on_hover_text("MAX7219 chips daisy-chained");
                ui.end_row();
            }
            ConfigDevice::Other { element, attrs } => {
                ui.label("Kind");
                ui.label(element.as_str());
                ui.end_row();
                for (k, v) in attrs.iter() {
                    ui.label(k.as_str());
                    ui.label(v.as_str());
                    ui.end_row();
                }
            }
        });
    if matches!(dev, ConfigDevice::Other { .. }) {
        ui.label(RichText::new("mfx can't edit or write this device type. It is kept when saving the .mfmc.").weak());
    }
}

/// The board's pins, coloured by use, with the selected device's pins highlighted.
fn pin_map(ui: &mut egui::Ui, doc: &state::Doc, selected: Option<usize>) {
    ui.strong("Pins");
    let owners = owners(doc);
    let mine: Vec<u32> = selected
        .and_then(|i| doc.cfg.devices.get(i))
        .map(|d| edit::pins(d).into_iter().map(|(p, _)| p).collect())
        .unwrap_or_default();
    let pwm: Vec<u32> = doc
        .def
        .as_ref()
        .map(|b| b.pins.iter().filter(|p| p.pwm).map(|p| p.pin).collect())
        .unwrap_or_default();
    let v = ui.visuals().clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        let def = doc.def.as_ref();
        for p in edit::all_pins(def) {
            let users = owners.get(&p).cloned().unwrap_or_default();
            let (fill, text) = if users.len() > 1 {
                (v.error_fg_color, Color32::BLACK)
            } else if mine.contains(&p) {
                (v.selection.bg_fill, v.selection.stroke.color)
            } else if !users.is_empty() {
                (v.widgets.inactive.bg_fill, v.text_color())
            } else {
                (Color32::TRANSPARENT, v.weak_text_color())
            };
            let mut label = edit::analog_name(def, p).unwrap_or_else(|| p.to_string());
            if pwm.contains(&p) {
                label.push('~');
            }
            if !edit::digital_capable(def, p) {
                label = format!("({label})");
            }
            let r = ui.add_sized(
                [38.0, 22.0],
                egui::Button::new(RichText::new(label).color(text)).fill(fill),
            );
            let mut tip = match users.as_slice() {
                [] => format!("{}: free", edit::pin_name(def, p)),
                us => format!("{}: {}", edit::pin_name(def, p), us.join(", ")),
            };
            if edit::is_i2c(def, p) {
                tip.push_str("\nshared with I2C (LCDs)");
            }
            if !edit::digital_capable(def, p) {
                tip.push_str("\nanalog input only: no buttons, encoders or outputs");
            }
            r.on_hover_text(tip);
        }
    });
    ui.label(
        RichText::new(
            "Filled: in use. Blank: free. Highlighted: the selected device. Red: used twice. \
             ~ = PWM (dimmable). (A6) = analog input only. Hover a pin for details.",
        )
        .weak()
        .small(),
    );
}

fn test_tab(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    let busy = app.busy.is_some();
    let Some(live) = &app.live else {
        ui.label("Connect to the selected board to see its buttons and encoders and switch its outputs.");
        ui.label(RichText::new("The test uses the layout stored on the board, so write your changes first.").weak());
        let can = app.selected_info().is_some() && !busy;
        if ui.add_enabled(can, egui::Button::new("Connect")).clicked() {
            actions.push(Action::Connect);
        }
        return;
    };
    let info = live.board.info();
    ui.horizontal(|ui| {
        ui.label(format!("Connected to '{}' on {}", info.name, live.port));
        if ui.button("Disconnect").clicked() {
            actions.push(Action::Disconnect);
        }
    });
    if app.doc.as_ref().is_some_and(|d| d.differs_from_board()) {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Your edited layout isn't on the board yet; this shows what the board has stored.",
        );
    }
    ui.separator();

    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        ui.strong("Devices on the board");
        egui::ScrollArea::vertical().id_salt("live_devices").show(ui, |ui| {
            egui::Grid::new("live").striped(true).num_columns(2).show(ui, |ui| {
                for d in &info.devices {
                    ui.label(&d.name);
                    match d.kind {
                        Kind::Button | Kind::Encoder | Kind::InputShiftRegister | Kind::InputMultiplexer => {
                            let age = live.activity.get(&d.name).map(|t| t.elapsed().as_secs_f32());
                            let a = age.map_or(0.0, |s| (1.0 - s / 1.5).max(0.0));
                            let color = Color32::from_rgb(60, 200, 90).gamma_multiply(0.25 + 0.75 * a);
                            let text = if a > 0.0 { "active" } else { "waiting for input" };
                            ui.colored_label(if a > 0.0 { color } else { ui.visuals().weak_text_color() }, text);
                        }
                        Kind::Output | Kind::LedSegment => {
                            ui.horizontal(|ui| {
                                let on = live.lit.contains(&d.name);
                                let label = if d.kind == Kind::Output { "light" } else { "show 8888" };
                                if ui.selectable_label(on, label).clicked() {
                                    actions.push(Action::Toggle(d.kind, d.name.clone()));
                                }
                                if d.kind == Kind::LedSegment {
                                    // Device fields: model, DIN, CS, CLK, brightness, modules.
                                    let stored = d.pins.get(4).map_or(15, |b| *b as i32);
                                    let mut v = live.brightness.get(&d.name).copied().unwrap_or(stored);
                                    if ui.add(egui::Slider::new(&mut v, 0..=15).text("brightness")).changed() {
                                        actions.push(Action::Brightness(d.name.clone(), v));
                                    }
                                }
                            });
                        }
                        _ => {
                            ui.label(RichText::new(format!("{:?}", d.kind)).weak());
                        }
                    }
                    ui.end_row();
                }
            });
        });

        let ui = &mut cols[1];
        ui.horizontal(|ui| {
            ui.strong("Events");
            if ui.small_button("clear").clicked() {
                actions.push(Action::ClearEvents);
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("live_events")
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if live.events.is_empty() {
                    ui.label(RichText::new("Press a button or turn an encoder.").weak());
                }
                for e in &live.events {
                    ui.monospace(e);
                }
            });
    });
}

fn firmware_tab(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    let Some(port) = app.port.clone() else {
        ui.label("Select a board on the left.");
        return;
    };
    let busy = app.busy.is_some();
    match app.selected_info() {
        Some(i) => ui.label(format!("{port}: {} '{}' with firmware {}", i.kind, i.name, i.version)),
        None => ui.label(format!("{port}: no MobiFlight firmware detected")),
    };
    ui.add_space(8.0);
    let target = app.target_firmware();
    let downloaded = app.release_downloaded();
    egui::Grid::new("flash")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label("MobiFlight version");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.flash.release)
                        .desired_width(110.0)
                        .hint_text("e.g. 11.3.1"),
                );
                ui.menu_button("Choose…", |ui| {
                    if !app.downloaded.is_empty() {
                        ui.label(RichText::new("Downloaded").weak());
                        for r in app.downloaded.clone() {
                            if ui.button(&r).clicked() {
                                app.flash.release = r;
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    match &app.github {
                        Some(list) => {
                            ui.label(RichText::new("On GitHub").weak());
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                for r in list.clone() {
                                    let kind = if r.prerelease { "beta" } else { "release" };
                                    if ui.button(format!("{}   {kind}, {}", r.version, r.date)).clicked() {
                                        app.flash.release = r.version;
                                        ui.close();
                                    }
                                }
                            });
                        }
                        None => {
                            if ui
                                .add_enabled(!busy, egui::Button::new("Look up versions on GitHub"))
                                .clicked()
                            {
                                actions.push(Action::LoadReleases);
                            }
                        }
                    }
                });
            });
            ui.end_row();
            ui.label("");
            ui.label(RichText::new("Use the same version as MobiFlight Connector on your Windows PC.").weak());
            ui.end_row();

            ui.label("Board type");
            let friendly = crate::board::defs::by_key(&app.flash.key)
                .map_or_else(|| app.flash.key.clone(), |b| b.info.friendly_name);
            egui::ComboBox::from_id_salt("flash_type")
                .selected_text(friendly)
                .show_ui(ui, |ui| {
                    for b in crate::board::defs::all().iter().filter(|b| b.key() != "micro") {
                        ui.selectable_value(&mut app.flash.key, b.key().to_string(), &b.info.friendly_name);
                    }
                });
            ui.end_row();

            ui.label("Firmware");
            match (&target, downloaded) {
                (Some(v), _) => {
                    let current = app.selected_info().map(|i| i.version.clone());
                    let note = match current {
                        Some(c) if c == *v => " (the board already has it)".to_string(),
                        Some(c) => format!(" (the board has {c})"),
                        None => String::new(),
                    };
                    ui.label(format!("{v}{note}"));
                }
                (None, true) => {
                    ui.label("unknown for this board type in this release");
                }
                (None, false) => {
                    ui.label(RichText::new("download this MobiFlight version first").weak());
                }
            }
            ui.end_row();
        });
    ui.label(
        RichText::new(
            "Clone boards share USB ids, so check the board type. Flashing MobiFlight keeps the stored layout.",
        )
        .weak(),
    );
    ui.add_space(8.0);
    let plan = app.flash_plan(false);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(plan.is_ok() && !busy, egui::Button::new("Flash MobiFlight firmware"))
            .clicked()
        {
            actions.push(Action::Flash(false));
        }
        let label = format!("Download MobiFlight {}", app.release());
        if ui
            .add_enabled(
                !busy && !downloaded && !app.release().is_empty(),
                egui::Button::new(label),
            )
            .on_hover_text("fetches the release from github.com/MobiFlight and keeps only its firmware")
            .clicked()
        {
            actions.push(Action::Fetch);
        }
    });
    match plan {
        Ok(cmds) => {
            ui.collapsing("avrdude command", |ui| {
                for c in cmds {
                    ui.monospace(c);
                }
            });
        }
        Err(e) => {
            let msg = format!("{e:#}");
            let msg = if msg.starts_with("no firmware found") {
                format!(
                    "MobiFlight {} isn't downloaded yet: click “Download” first.",
                    app.release()
                )
            } else {
                msg
            };
            ui.colored_label(ui.visuals().warn_fg_color, msg);
        }
    }

    ui.add_space(16.0);
    ui.collapsing("Wipe the board", |ui| {
        ui.label(
            "Installs MobiFlight's reset firmware: a blank program that erases the stored layout. \
             The board can't be used with MobiFlight until you flash MobiFlight firmware again.",
        );
        let can = app.flash_plan(true).is_ok() && !busy;
        if ui
            .add_enabled(can, egui::Button::new("Install reset firmware…"))
            .clicked()
        {
            actions.push(Action::Flash(true));
        }
    });
}

fn confirm_dialog(ctx: &egui::Context, app: &mut App, actions: &mut Vec<Action>) {
    let firmware = app.target_firmware();
    let Some(c) = &app.confirm else { return };
    let (title, body, yes) = match c {
        Confirm::Discard(_) => (
            "Discard changes?",
            "The layout you're editing has unsaved changes. Discard them?".to_string(),
            "Discard",
        ),
        Confirm::Write(port) => {
            let d = app.doc.as_ref();
            (
                "Write layout?",
                format!(
                    "Replace the layout stored on {port} with '{}' ({} devices)? The board is read back to verify.",
                    d.map(|d| d.cfg.module_name.as_str()).unwrap_or(""),
                    d.map_or(0, |d| d.cfg.devices.len())
                ),
                "Write",
            )
        }
        Confirm::Flash { port, reset } => {
            let board = crate::board::defs::by_key(&app.flash.key)
                .map_or_else(|| app.flash.key.clone(), |b| b.info.friendly_name);
            if *reset {
                (
                    "Wipe the board?",
                    format!(
                        "Install the reset firmware on {port} ({board})? This erases the board's layout \
                         and removes MobiFlight. Don't unplug the board while it runs."
                    ),
                    "Wipe",
                )
            } else {
                (
                    "Flash firmware?",
                    format!(
                        "Install MobiFlight firmware{} (from MobiFlight {}) on {port} as an {board}? \
                         Don't unplug the board while it runs.",
                        firmware.map(|v| format!(" {v}")).unwrap_or_default(),
                        app.release()
                    ),
                    "Flash",
                )
            }
        }
    };
    egui::Modal::new(egui::Id::unique("mfx-confirm")).show(ctx, |ui| {
        ui.set_max_width(420.0);
        ui.heading(title);
        ui.label(body);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(yes).clicked() {
                actions.push(Action::Answer(true));
            }
            if ui.button("Cancel").clicked() {
                actions.push(Action::Answer(false));
            }
        });
    });
}
