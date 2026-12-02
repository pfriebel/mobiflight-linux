//! Desktop GUI for configuring MobiFlight boards (`mfx gui`). The logic lives in
//! [`state`]; this module only draws it and turns clicks into [`Action`]s.
//!
//! Layout: a page list on the left (board setup, input test, output test), the found
//! boards along the top, and the selected page below them. Firmware opens in a window.

pub mod state;

use crate::board::device::Kind;
use crate::board::edit::{self, NewKind, ENCODER_TYPES, LED_MODEL_MAX72XX};
use crate::board::mfmc::ConfigDevice;
use crate::config::{self, author, ItemKind};
use crate::xplane::{self, PathKind};
use eframe::egui::{self, Color32, RichText};
use state::{
    App, Confirm, DeviceTest, InputView, Level, ListsState, Live, Page, PortState, ProjectReplace, Replace, Scope,
    Suggestion,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub fn run() -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("mfx – X-Plane 12 configurator")
            .with_app_id("mfx")
            .with_inner_size([1150.0, 760.0])
            .with_min_inner_size([860.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native(
        "mfx",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::ThemePreference::Light);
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
    Refresh,
    SelectPort(String),
    Replace(Replace),
    OpenDialog,
    SaveDialog {
        ask: bool,
    },
    Add(NewKind),
    Remove(usize),
    Move(usize, isize),
    /// Swap an encoder's left and right pins.
    SwapPins(usize),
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
    // ---- Inputs page ----
    NewProjectDialog,
    OpenProjectDialog,
    SaveProjectDialog {
        ask: bool,
    },
    SelectInput(String),
    /// Set (`Some`) or clear what a button event does in X-Plane.
    SetEvent {
        device: String,
        event: String,
        action: Option<config::Action>,
    },
    RenameItem(usize, String),
    /// A layout control was renamed: device index, old name, new name.
    ControlRenamed(usize, String, String),
    ReassignItem(usize, String),
    RemoveItem(usize),
    MoveItemsHere(String),
    // ---- X-Plane command / dataref picker ----
    OpenPicker {
        device: String,
        event: String,
        kind: PathKind,
    },
    ClosePicker,
    PickerScope(Scope),
    Pick,
    /// Set an event's path (a suggestion was clicked).
    SetPath {
        device: String,
        event: String,
        kind: PathKind,
        path: String,
    },
    FetchHubHop,
    ImportListsDialog,
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.tick();
        let mut actions = Vec::new();
        let app = &mut self.app;

        egui::Panel::top("header").show(ui, |ui| header(ui, app));
        egui::Panel::bottom("status").show(ui, |ui| status(ui, app));
        egui::Panel::left("pages")
            .resizable(false)
            .exact_size(170.0)
            .show(ui, |ui| pages(ui, app));
        egui::CentralPanel::default().show(ui, |ui| {
            board_strip(ui, app, &mut actions);
            ui.add_space(6.0);
            match app.page {
                Page::Setup => setup_page(ui, app, &mut actions),
                Page::Inputs => inputs_page(ui, app, &mut actions),
                Page::Outputs => outputs_page(ui, app, &mut actions),
            }
        });
        firmware_window(ui.ctx(), app, &mut actions);
        picker_window(ui.ctx(), app, &mut actions);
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
        Action::Refresh => app.scan(),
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
                app.save(&with_ext(p, "mfmc"));
            }
        }
        Action::Add(k) => app.add_device(k),
        Action::Remove(i) => app.remove_device(i),
        Action::Move(i, d) => app.move_device(i, d),
        Action::SwapPins(i) => app.swap_encoder_pins(i),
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
        Action::NewProjectDialog => {
            if let Some(p) = mfproj_dialog().set_file_name("My aircraft.mfproj").save_file() {
                app.new_project_at(&with_ext(p, "mfproj"));
            }
        }
        Action::OpenProjectDialog => {
            let dialog = rfd::FileDialog::new()
                .add_filter("MobiFlight project", &["mfproj"])
                .add_filter("Old MobiFlight config", &["mcc"]);
            if let Some(p) = dialog.pick_file() {
                app.open_project(&p);
            }
        }
        Action::SaveProjectDialog { ask } => {
            let current = app.project.as_ref().and_then(|d| d.file.clone());
            let path = match current {
                Some(p) if !ask => Some(p),
                _ => {
                    let name = app.project.as_ref().map(|d| d.project.name.clone()).unwrap_or_default();
                    mfproj_dialog().set_file_name(format!("{name}.mfproj")).save_file()
                }
            };
            if let Some(p) = path {
                app.save_project(&with_ext(p, "mfproj"));
            }
        }
        Action::SelectInput(d) => app.input = Some(d),
        Action::SetEvent { device, event, action } => app.set_button_event(&device, &event, action),
        Action::RenameItem(i, n) => app.rename_item(i, &n),
        Action::ControlRenamed(i, old, new) => app.control_renamed(i, &old, &new),
        Action::ReassignItem(i, d) => app.reassign_item(i, &d),
        Action::RemoveItem(i) => app.remove_item(i),
        Action::MoveItemsHere(s) => app.move_board_items_here(&s),
        Action::OpenPicker { device, event, kind } => app.open_picker(&device, &event, kind),
        Action::ClosePicker => app.close_picker(),
        Action::PickerScope(s) => app.set_picker_scope(s),
        Action::Pick => app.pick(),
        Action::SetPath {
            device,
            event,
            kind,
            path,
        } => app.set_path(&device, &event, kind, &path),
        Action::FetchHubHop => app.fetch_hubhop(),
        Action::ImportListsDialog => {
            let files = rfd::FileDialog::new()
                .set_title("X-Plane's Commands.txt and DataRefs.txt (from X-Plane/Resources/plugins)")
                .add_filter("X-Plane lists", &["txt"])
                .pick_files();
            if let Some(f) = files {
                app.import_xplane_lists(f);
            }
        }
    }
}

fn mfproj_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("MobiFlight project", &["mfproj"])
}

fn with_ext(p: PathBuf, ext: &str) -> PathBuf {
    if p.extension().is_some() {
        p
    } else {
        p.with_extension(ext)
    }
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

fn header(ui: &mut egui::Ui, app: &App) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.heading(RichText::new("X-Plane 12 configurator").size(24.0).strong());
        ui.label(RichText::new("MobiFlight boards").weak());
        if let Some(b) = &app.busy {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(b);
                ui.spinner();
            });
        }
    });
    ui.add_space(4.0);
}

/// The page list on the left.
fn pages(ui: &mut egui::Ui, app: &mut App) {
    ui.add_space(8.0);
    for (page, title, sub) in [
        (Page::Setup, "Board Setup", "pins and devices"),
        (Page::Inputs, "Inputs", "test buttons, encoders"),
        (Page::Outputs, "Outputs", "test LEDs, displays"),
    ] {
        let mut job = egui::text::LayoutJob::default();
        RichText::new(format!("{title}\n")).size(17.0).append_to(
            &mut job,
            ui.style(),
            egui::FontSelection::Default,
            egui::Align::LEFT,
        );
        RichText::new(sub).small().weak().append_to(
            &mut job,
            ui.style(),
            egui::FontSelection::Default,
            egui::Align::LEFT,
        );
        // Left-aligned (the empty right text takes the spare width), so all titles line up.
        let r = ui.add(
            egui::Button::selectable(app.page == page, job)
                .right_text("")
                .min_size(egui::vec2(ui.available_width(), 56.0)),
        );
        if r.clicked() {
            app.page = page;
        }
        ui.add_space(6.0);
    }
}

/// Short board family for the board buttons: "MobiFlight Nano" → "Nano".
fn family(kind: &str) -> &str {
    kind.strip_prefix("MobiFlight ").unwrap_or(kind)
}

/// Refresh button, number of boards found, and one button per board.
fn board_strip(ui: &mut egui::Ui, app: &App, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        if ui
            .button("Refresh")
            .on_hover_text("look for plugged-in boards again")
            .clicked()
        {
            actions.push(Action::Refresh);
        }
        let n = app.ports.len();
        ui.label(match n {
            0 => "No boards found. Plug in a board.".to_string(),
            1 => "Found 1 board".to_string(),
            n => format!("Found {n} boards"),
        });
    });
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(44.0);
        ui.horizontal_wrapped(|ui| {
            for p in &app.ports {
                let selected = app.port.as_deref() == Some(p.port.as_str());
                let (title, detail) = match app.port_state.get(&p.port) {
                    Some(PortState::Board(i)) => (
                        format!("{} – {}", family(&i.kind), i.name),
                        format!("firmware {}", i.version),
                    ),
                    Some(PortState::Failed(_)) => (
                        "No MobiFlight firmware".into(),
                        "click to check again, or Update firmware".into(),
                    ),
                    _ => (
                        p.board
                            .as_ref()
                            .map_or("Unknown device".into(), |b| b.info.friendly_name.clone()),
                        if p.board.is_some() {
                            "checking…"
                        } else {
                            "click to read"
                        }
                        .into(),
                    ),
                };
                let mut job = egui::text::LayoutJob::default();
                RichText::new(format!("{title}\n")).strong().append_to(
                    &mut job,
                    ui.style(),
                    egui::FontSelection::Default,
                    egui::Align::LEFT,
                );
                RichText::new(format!("{detail} · {}", p.port))
                    .small()
                    .weak()
                    .append_to(&mut job, ui.style(), egui::FontSelection::Default, egui::Align::LEFT);
                let r = ui.add(egui::Button::selectable(selected, job).min_size(egui::vec2(150.0, 38.0)));
                let r = match app.port_state.get(&p.port) {
                    Some(PortState::Failed(e)) => r.on_hover_text(e),
                    _ => r.on_hover_text(&p.description),
                };
                if r.clicked() {
                    actions.push(Action::SelectPort(p.port.clone()));
                }
            }
        });
    });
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

/// Board Setup: the device list on the left, the selected device on the right, file and
/// board actions along the bottom.
fn setup_page(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        setup_actions(ui, app, actions);
        ui.separator();
        ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
            setup_body(ui, app, actions)
        });
    });
}

fn setup_body(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    let busy = app.busy.is_some();
    let port = app.port.clone();
    let selected = app.device;
    let test = app.device_test();
    let live = app.live.as_ref();
    let Some(doc) = &mut app.doc else {
        ui.add_space(12.0);
        ui.label("Select a board above to read its layout, or open a config file / start a new layout below.");
        return;
    };
    let problems = doc.problems();

    ui.horizontal(|ui| {
        ui.label(RichText::new("Configuring").size(16.0));
        ui.add(
            egui::TextEdit::singleline(&mut doc.cfg.module_name)
                .font(egui::TextStyle::Heading)
                .desired_width(200.0),
        )
        .on_hover_text("the board's name, shown in MobiFlight Connector");
        ui.label(RichText::new(family(&doc.cfg.module_type)).weak());
        if doc.differs_from_board() {
            ui.colored_label(ui.visuals().warn_fg_color, "not written to the board");
        } else if doc.board.is_some() {
            ui.label(RichText::new("same as on the board").weak());
        }
        if doc.dirty() {
            ui.colored_label(ui.visuals().warn_fg_color, "unsaved changes");
        }
        if let Some(p) = &port {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Reload from board"))
                    .on_hover_text("read the layout stored on the selected board again")
                    .clicked()
                {
                    actions.push(Action::Replace(Replace::ReadBoard(p.clone())));
                }
            });
        }
    });
    if let Some(f) = &doc.file {
        ui.label(RichText::new(f.display().to_string()).weak().small());
    }
    ui.add_space(6.0);

    ui.columns(2, |cols| {
        // Left: add + device list.
        let ui = &mut cols[0];
        egui::ComboBox::from_id_salt("add_new")
            .selected_text("Add new…")
            .width(ui.available_width().min(260.0))
            .show_ui(ui, |ui| {
                for k in NewKind::ALL {
                    if ui.selectable_label(false, k.label()).clicked() {
                        actions.push(Action::Add(k));
                    }
                }
            });
        ui.add_space(4.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height() - 8.0);
            egui::ScrollArea::vertical().id_salt("devices").show(ui, |ui| {
                egui::Grid::new("devices")
                    .striped(true)
                    .num_columns(4)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong("Control");
                        ui.strong("Name");
                        ui.strong("Pins");
                        ui.label("");
                        ui.end_row();
                        for (i, d) in doc.cfg.devices.iter().enumerate() {
                            let bad = problems.iter().any(|p| p.device == Some(i));
                            let mut name = RichText::new(d.name());
                            if bad {
                                name = name.color(ui.visuals().error_fg_color);
                            }
                            let sel = selected == Some(i);
                            let a = ui.selectable_label(sel, kind_label(d));
                            let b = ui.selectable_label(sel, name);
                            if a.clicked() || b.clicked() {
                                actions.push(Action::SelectDevice(i));
                            }
                            ui.label(RichText::new(pins_text(d, doc.def.as_ref())).weak());
                            if ui.small_button("x").on_hover_text("remove").clicked() {
                                actions.push(Action::Remove(i));
                            }
                            ui.end_row();
                        }
                    });
                if doc.cfg.devices.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("No controls yet. Use “Add new…” above.").weak());
                }
                if !problems.is_empty() {
                    ui.add_space(8.0);
                    for p in &problems {
                        ui.colored_label(ui.visuals().error_fg_color, format!("Problem: {}", p.message));
                    }
                }
            });
        });

        // Right: the selected device.
        let ui = &mut cols[1];
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height() - 8.0);
            egui::ScrollArea::vertical().id_salt("device_editor").show(ui, |ui| {
                match selected.filter(|i| *i < doc.cfg.devices.len()) {
                    Some(i) => {
                        device_editor(ui, doc, i, actions);
                        if let Some(t) = &test {
                            ui.add_space(10.0);
                            ui.separator();
                            control_test(ui, t, live, busy, actions);
                        }
                    }
                    None => {
                        ui.label(RichText::new("Select a control on the left to edit it.").weak());
                    }
                }
                ui.add_space(12.0);
                egui::CollapsingHeader::new("All board pins")
                    .default_open(false)
                    .show(ui, |ui| pin_map(ui, doc, selected));
            });
        });
    });
}

/// Open / save, write to the board, firmware.
fn setup_actions(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    let busy = app.busy.is_some();
    let has_doc = app.doc.is_some();
    let blocker = app.write_blocker();
    ui.add_space(4.0);
    // A fixed-height row: in the bottom-up parent layout a plain `horizontal` would grow
    // downwards out of view.
    let row = egui::vec2(ui.available_width(), 38.0);
    ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let big = |t: &str| egui::Button::new(RichText::new(t).size(15.0)).min_size(egui::vec2(110.0, 34.0));
        if ui.add(big("Open config…")).clicked() {
            actions.push(Action::OpenDialog);
        }
        if ui
            .add_enabled(has_doc, big("Save config"))
            .on_hover_text("save the layout as a .mfmc file (MobiFlight's board config)")
            .clicked()
        {
            actions.push(Action::SaveDialog { ask: false });
        }
        if ui.add_enabled(has_doc, big("Save as…")).clicked() {
            actions.push(Action::SaveDialog { ask: true });
        }
        ui.menu_button(RichText::new("New layout…").size(15.0), |ui| {
            for b in crate::board::defs::all() {
                if ui.button(&b.info.friendly_name).clicked() {
                    actions.push(Action::Replace(Replace::New(b.key().to_string())));
                }
            }
        })
        .response
        .on_hover_text("start an empty layout for a board type");
        ui.separator();
        let write = ui.add_enabled(has_doc && blocker.is_none() && !busy, big("Write to board"));
        let write = match &blocker {
            Some(why) => write.on_disabled_hover_text(why),
            None => write.on_hover_text("store this layout on the selected board and verify it"),
        };
        if write.clicked() {
            actions.push(Action::Write);
        }
        if ui
            .add(big("Update firmware…"))
            .on_hover_text("install MobiFlight firmware on the selected board")
            .clicked()
        {
            app.firmware_open = true;
        }
    });
    ui.add_space(4.0);
}

/// How a pin is shown in pin lists, and the other devices using it.
struct PinInfo<'a> {
    all: Vec<u32>,
    owners: &'a BTreeMap<u32, Vec<String>>,
    own_name: String,
    def: Option<&'a crate::board::defs::Board>,
    pwm: Vec<u32>,
    /// Scroll the lists to the chosen pin (the selection just changed).
    scroll: bool,
}

impl PinInfo<'_> {
    fn others(&self, p: u32) -> Vec<&str> {
        self.owners
            .get(&p)
            .map(|v| v.iter().map(String::as_str).filter(|u| *u != self.own_name).collect())
            .unwrap_or_default()
    }

    fn label(&self, p: u32) -> String {
        let mut s = match edit::analog_name(self.def, p) {
            Some(a) => format!("{a}  ({p})"),
            None => p.to_string(),
        };
        if self.pwm.contains(&p) {
            s.push_str("  ~");
        }
        if edit::is_i2c(self.def, p) {
            s.push_str("  I2C");
        }
        s
    }

    /// One scrollable pin list per pin role. Pins used by other devices are grey but can
    /// still be chosen; the conflict is then shown as a warning.
    fn lists(&self, ui: &mut egui::Ui, roles: &mut [(&str, &mut u32)]) {
        for (role, value) in roles.iter() {
            let others = self.others(**value);
            if !others.is_empty() {
                let pin = edit::analog_name(self.def, **value).unwrap_or_else(|| value.to_string());
                let what = if roles.len() > 1 {
                    format!(" ({})", role.to_lowercase())
                } else {
                    String::new()
                };
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("Pin {pin}{what} is currently used by {}", others.join(", ")),
                );
            }
        }
        ui.horizontal_top(|ui| {
            for (role, value) in roles.iter_mut() {
                ui.vertical(|ui| {
                    ui.label(*role);
                    egui::Frame::group(ui.style()).inner_margin(4.0).show(ui, |ui| {
                        ui.set_width(150.0);
                        egui::ScrollArea::vertical()
                            .id_salt(("pins", *role))
                            .max_height(200.0)
                            .show(ui, |ui| {
                                for p in &self.all {
                                    let others = self.others(*p);
                                    let mut text = RichText::new(self.label(*p));
                                    if !others.is_empty() {
                                        text = text.color(ui.visuals().weak_text_color()).italics();
                                    }
                                    let chosen = **value == *p;
                                    let r = ui.selectable_label(chosen, text);
                                    let r = if others.is_empty() {
                                        r
                                    } else {
                                        r.on_hover_text(format!("used by {}", others.join(", ")))
                                    };
                                    if chosen && self.scroll {
                                        r.scroll_to_me(Some(egui::Align::Center));
                                    }
                                    if r.clicked() {
                                        **value = *p;
                                    }
                                }
                            });
                    });
                });
            }
        });
    }
}

fn device_editor(ui: &mut egui::Ui, doc: &mut state::Doc, i: usize, actions: &mut Vec<Action>) {
    let owners = owners(doc);
    let def = doc.def.clone();
    let n = doc.cfg.devices.len();
    let dev = &mut doc.cfg.devices[i];
    let scroll_key = egui::Id::unique("pin_lists_device");
    let scroll = ui.data_mut(|d| {
        let key = scroll_key;
        let changed = d.get_temp::<usize>(key) != Some(i);
        d.insert_temp(key, i);
        changed
    });
    let pins = PinInfo {
        all: edit::digital_pins(def.as_ref()),
        owners: &owners,
        own_name: dev.name().to_string(),
        def: def.as_ref(),
        pwm: def
            .as_ref()
            .map(|b| b.pins.iter().filter(|p| p.pwm).map(|p| p.pin).collect())
            .unwrap_or_default(),
        scroll,
    };
    let kind = kind_label(dev);

    ui.horizontal(|ui| {
        ui.label("Type");
        ui.strong(kind);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Remove").clicked() {
                actions.push(Action::Remove(i));
            }
            if ui
                .add_enabled(i + 1 < n, egui::Button::new("Down").small())
                .on_hover_text("move down")
                .clicked()
            {
                actions.push(Action::Move(i, 1));
            }
            if ui
                .add_enabled(i > 0, egui::Button::new("Up").small())
                .on_hover_text("move up")
                .clicked()
            {
                actions.push(Action::Move(i, -1));
            }
        });
    });
    // Renames are passed on so the project's assignments follow the control.
    let name_row = |ui: &mut egui::Ui, name: &mut String, actions: &mut Vec<Action>| {
        ui.horizontal(|ui| {
            ui.label("Name");
            let old = name.clone();
            if ui.add(egui::TextEdit::singleline(name).desired_width(200.0)).changed() && *name != old {
                actions.push(Action::ControlRenamed(i, old, name.clone()));
            }
        });
    };
    ui.add_space(4.0);
    match dev {
        ConfigDevice::Button { name, pin } | ConfigDevice::Output { name, pin } => {
            name_row(ui, name, actions);
            ui.add_space(4.0);
            pins.lists(ui, &mut [("Pin", pin)]);
        }
        ConfigDevice::Encoder {
            name,
            pin_left,
            pin_right,
            encoder_type,
        } => {
            name_row(ui, name, actions);
            ui.horizontal(|ui| {
                ui.label("Encoder type");
                egui::ComboBox::from_id_salt("enc_type")
                    .selected_text(ENCODER_TYPES.get(*encoder_type as usize).copied().unwrap_or("?"))
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for (t, label) in ENCODER_TYPES.iter().enumerate() {
                            ui.selectable_value(encoder_type, t as u32, *label);
                        }
                    });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui
                    .button("Swap left and right pins")
                    .on_hover_text("for an encoder that counts the wrong way: exchanges the two pins")
                    .clicked()
                {
                    actions.push(Action::SwapPins(i));
                    // Bring the swapped pins into view in both lists.
                    ui.data_mut(|d| d.remove::<usize>(scroll_key));
                }
            });
            pins.lists(ui, &mut [("Left pin", pin_left), ("Right pin", pin_right)]);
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
            name_row(ui, name, actions);
            egui::Grid::new("led_fields")
                .num_columns(2)
                .spacing([8.0, 6.0])
                .show(ui, |ui| {
                    if *model_type != LED_MODEL_MAX72XX {
                        ui.label("Model");
                        ui.label(format!("type {model_type} (kept as-is)"));
                        ui.end_row();
                    }
                    ui.label("Brightness");
                    ui.add(egui::Slider::new(brightness, 0..=15));
                    ui.end_row();
                    ui.label("Modules");
                    ui.add(egui::Slider::new(num_modules, 1..=8))
                        .on_hover_text("MAX7219 chips daisy-chained");
                    ui.end_row();
                });
            ui.add_space(4.0);
            if *model_type == LED_MODEL_MAX72XX {
                pins.lists(
                    ui,
                    &mut [("DIN pin", din_pin), ("CS pin", cls_pin), ("CLK pin", clk_pin)],
                );
            } else {
                pins.lists(ui, &mut [("DIN pin", din_pin), ("CLK pin", clk_pin)]);
            }
        }
        ConfigDevice::Other { element, attrs } => {
            egui::Grid::new("other_fields")
                .num_columns(2)
                .spacing([8.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Kind");
                    ui.label(element.as_str());
                    ui.end_row();
                    for (k, v) in attrs.iter() {
                        ui.label(k.as_str());
                        ui.label(v.as_str());
                        ui.end_row();
                    }
                });
            ui.label(
                RichText::new("mfx can't edit or write this device type. It is kept when saving the .mfmc.").weak(),
            );
        }
    }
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

/// Test section under the selected control: watch an input, switch an output.
fn control_test(ui: &mut egui::Ui, test: &DeviceTest, live: Option<&Live>, busy: bool, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.strong("Test on the board");
        if live.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Disconnect").clicked() {
                    actions.push(Action::Disconnect);
                }
            });
        }
    });
    ui.add_space(4.0);
    let (name, kind) = match test {
        DeviceTest::Unavailable(why) => {
            ui.label(RichText::new(why).weak());
            return;
        }
        DeviceTest::NotConnected => {
            ui.label(RichText::new("Connect to the board to check this control works.").weak());
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new("Connect and test")).clicked() {
                    actions.push(Action::Connect);
                }
            });
            return;
        }
        DeviceTest::Ready { name, kind } => (name, *kind),
    };
    let Some(live) = live else { return };
    if is_input(kind) {
        let age = live.activity.get(name).map(|t| t.elapsed().as_secs_f32());
        let a = age.map_or(0.0, |s| (1.0 - s / 1.5).max(0.0));
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            let color = if a > 0.0 {
                Color32::from_rgb(40, 180, 70).gamma_multiply(0.3 + 0.7 * a)
            } else {
                ui.visuals().widgets.inactive.bg_fill
            };
            ui.painter().circle_filled(dot.center(), 10.0, color);
            let hint = match kind {
                Kind::Encoder => "Turn the encoder both ways.",
                Kind::Button => "Press and release the button.",
                _ => "Use the input.",
            };
            ui.label(if a > 0.0 {
                RichText::new("Working!").strong()
            } else {
                RichText::new(hint)
            });
        });
        match live.recent.get(name) {
            Some(events) => {
                ui.label(
                    RichText::new(format!(
                        "Last events: {}",
                        events.iter().cloned().collect::<Vec<_>>().join(", ")
                    ))
                    .weak(),
                );
            }
            None => {
                ui.label(RichText::new("Nothing received yet.").weak());
            }
        }
        return;
    }
    match kind {
        Kind::Output | Kind::LedSegment => {
            let on = live.lit.contains(name);
            ui.horizontal(|ui| {
                let label = match (kind == Kind::Output, on) {
                    (true, false) => "Turn on",
                    (true, true) => "Turn off",
                    (false, false) => "Show 8888",
                    (false, true) => "Clear display",
                };
                if ui.button(label).clicked() {
                    actions.push(Action::Toggle(kind, name.clone()));
                }
                if on {
                    ui.label(
                        RichText::new(if kind == Kind::Output {
                            "should be lit now"
                        } else {
                            "every digit should show 8"
                        })
                        .weak(),
                    );
                }
            });
            if kind == Kind::LedSegment {
                let stored = live
                    .board
                    .info()
                    .devices
                    .iter()
                    .find(|d| &d.name == name)
                    .and_then(|d| d.pins.get(4))
                    .map_or(15, |b| *b as i32);
                let mut v = live.brightness.get(name).copied().unwrap_or(stored);
                if ui.add(egui::Slider::new(&mut v, 0..=15).text("brightness")).changed() {
                    actions.push(Action::Brightness(name.clone(), v));
                }
            }
        }
        _ => {
            ui.label(RichText::new("mfx can't test this control type yet.").weak());
        }
    }
}

fn is_input(k: Kind) -> bool {
    matches!(
        k,
        Kind::Button | Kind::Encoder | Kind::InputShiftRegister | Kind::InputMultiplexer
    )
}

/// Connect / disconnect line shared by the Inputs and Outputs pages. Returns false when not
/// connected (and has drawn the connect prompt instead).
fn live_header(ui: &mut egui::Ui, app: &App, actions: &mut Vec<Action>, what: &str) -> bool {
    let busy = app.busy.is_some();
    let Some(live) = &app.live else {
        ui.add_space(8.0);
        ui.label(format!("Connect to the selected board to {what}."));
        ui.label(RichText::new("The test uses the layout stored on the board, so write your changes first.").weak());
        ui.add_space(4.0);
        let can = app.selected_info().is_some() && !busy;
        if ui
            .add_enabled(
                can,
                egui::Button::new(RichText::new("Connect").size(15.0)).min_size(egui::vec2(130.0, 32.0)),
            )
            .clicked()
        {
            actions.push(Action::Connect);
        }
        return false;
    };
    let info = live.board.info();
    ui.horizontal(|ui| {
        ui.label(format!("Connected to '{}' on {}", info.name, live.port));
        if ui.button("Disconnect").clicked() {
            actions.push(Action::Disconnect);
        }
    });
    if app.port.as_deref() != Some(live.port.as_str()) {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "This is not the board selected above. Disconnect and connect again to test that one.",
        );
    }
    if app.doc.as_ref().is_some_and(|d| d.differs_from_board()) {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Your edited layout isn't on the board yet; this shows what the board has stored.",
        );
    }
    ui.separator();
    true
}

/// Inputs: what the selected board's buttons do in X-Plane, saved in the project.
fn inputs_page(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    project_bar(ui, app, actions);
    ui.separator();
    if app.project.is_none() {
        ui.add_space(8.0);
        ui.label(
            "A MobiFlight project (.mfproj) says what each control does in X-Plane. \
             One project can hold all your boards, for example one per aircraft.",
        );
        ui.label(RichText::new("Start a new project or open one above.").weak());
        return;
    }
    let Some(view) = app.input_view() else {
        ui.add_space(8.0);
        ui.label("Select a board above that runs MobiFlight firmware.");
        ui.label(
            RichText::new("MobiFlight recognises boards by their serial number, so the board has to be read first.")
                .weak(),
        );
        return;
    };
    app.ensure_lists();
    let selected = app.input.clone();
    // Suggestions and list checks for the selected button's paths (they need `app`).
    let mut help: BTreeMap<String, PathHelp> = BTreeMap::new();
    if let Some(dev) = &selected {
        for event in author::BUTTON_EVENTS {
            if let Some(a) = app.button_action(dev, event) {
                let kind = if a.command {
                    PathKind::Command
                } else {
                    PathKind::Dataref
                };
                help.insert(
                    event.to_string(),
                    PathHelp {
                        suggestions: app.suggestions(&a.path, kind),
                        known: app.path_known(&a.path),
                    },
                );
            }
        }
    }
    let no_lists = app.lists().is_some_and(|l| l.catalog.is_empty());
    // Activity dots only mean something for a test connection to this board.
    let live = app
        .live
        .as_ref()
        .filter(|l| app.port.as_deref() == Some(l.port.as_str()));
    ui.horizontal(|ui| {
        ui.label("Board");
        ui.strong(&view.board_name);
        ui.label(RichText::new(&view.serial).weak())
            .on_hover_text("MobiFlight finds the board by this serial number");
        if live.is_none() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can = app.busy.is_none() && app.selected_info().is_some();
                if ui
                    .add_enabled(can, egui::Button::new("Connect"))
                    .on_hover_text("then press a button on the board to see which row it is")
                    .clicked()
                {
                    actions.push(Action::Connect);
                }
                ui.label(RichText::new("Connect to see which button you press").weak());
            });
        }
    });
    ui.add_space(4.0);
    let project = &app.project.as_ref().expect("checked above").project;

    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height() - 8.0);
            egui::ScrollArea::vertical().id_salt("input_rows").show(ui, |ui| {
                input_list(ui, &view, project, live, selected.as_deref(), actions);
            });
        });
        let ui = &mut cols[1];
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height() - 8.0);
            egui::ScrollArea::vertical().id_salt("input_editor").show(ui, |ui| {
                match view
                    .rows
                    .iter()
                    .find(|r| Some(r.device.as_str()) == selected.as_deref())
                {
                    Some(r) if r.kind == Kind::Button => button_editor(ui, r, project, &help, no_lists, actions),
                    Some(_) => {
                        ui.label(RichText::new("Encoders come in the next step.").weak());
                    }
                    None => {
                        ui.label(RichText::new("Select a button on the left to say what it does in X-Plane.").weak());
                    }
                }
            });
        });
    });
}

/// Project name and file, with New / Open / Save.
fn project_bar(ui: &mut egui::Ui, app: &App, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Project").size(16.0));
        match &app.project {
            Some(d) => {
                ui.strong(RichText::new(&d.project.name).size(16.0));
                match &d.file {
                    // Only the file name here; the whole path on hover.
                    Some(f) => ui
                        .label(RichText::new(f.file_name().unwrap_or_default().to_string_lossy()).weak())
                        .on_hover_text(f.display().to_string()),
                    None => ui.label(RichText::new("not saved yet").weak()),
                };
                if d.dirty() {
                    ui.colored_label(ui.visuals().warn_fg_color, "unsaved changes");
                }
            }
            None => {
                ui.label(RichText::new("none open").weak());
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let has = app.project.is_some();
            if ui.add_enabled(has, egui::Button::new("Save as…")).clicked() {
                actions.push(Action::SaveProjectDialog { ask: true });
            }
            if ui
                .add_enabled(has, egui::Button::new("Save"))
                .on_hover_text("copy the .mfproj to the Windows PC and open it in MobiFlight Connector")
                .clicked()
            {
                actions.push(Action::SaveProjectDialog { ask: false });
            }
            if ui.button("Open…").clicked() {
                actions.push(Action::OpenProjectDialog);
            }
            if ui
                .button("New…")
                .on_hover_text("choose where to save the new project")
                .clicked()
            {
                actions.push(Action::NewProjectDialog);
            }
        });
    });
}

/// "press → sim/…, release: sim/x = 0"
fn actions_summary(input: &config::Input) -> String {
    let mut parts = vec![];
    for (event, a) in &input.actions {
        let ev = event.strip_prefix("on").unwrap_or(event).to_lowercase();
        if a.command {
            parts.push(format!("{ev}: {}", a.path));
        } else {
            parts.push(format!("{ev}: {} = {}", a.path, a.expression));
        }
    }
    parts.join(", ")
}

fn item_input(project: &config::Project, idx: Option<usize>) -> Option<(&config::Item, &config::Input)> {
    let it = project.items.get(idx?)?;
    match &it.kind {
        ItemKind::Input(i) => Some((it, i)),
        _ => None,
    }
}

/// One control of the Inputs list as a clickable card: "Control: name", then what each
/// event does. A green dot shows the control was just used on the board.
fn input_card(
    ui: &mut egui::Ui,
    r: &state::InputRow,
    input: Option<&config::Input>,
    age: Option<f32>,
    selected: bool,
) -> egui::Response {
    let v = ui.visuals().clone();
    let mut card = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 8))
        .corner_radius(8.0)
        .begin(ui);
    {
        let ui = &mut card.content_ui;
        ui.set_width(ui.available_width());
        // "Control:" and "Action:" in one column, their values lined up beside it.
        let caption = |ui: &mut egui::Ui, text: &str| {
            ui.allocate_ui_with_layout(
                egui::vec2(62.0, 18.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(62.0);
                    ui.label(RichText::new(text).weak());
                },
            );
        };
        ui.horizontal(|ui| {
            caption(ui, "Control:");
            ui.label(RichText::new(&r.device).strong().size(15.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let a = age.map_or(0.0, |s| (1.0 - s / 1.5).max(0.0));
                let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                if a > 0.0 {
                    ui.painter().circle_filled(
                        dot.center(),
                        5.0,
                        Color32::from_rgb(40, 180, 70).gamma_multiply(0.3 + 0.7 * a),
                    );
                }
                let kind = if r.kind == Kind::Button { "Button" } else { "Encoder" };
                ui.label(RichText::new(kind).small().weak());
            });
        });
        if !r.on_board {
            ui.label(
                RichText::new("not on the board yet: write the layout in Board Setup")
                    .small()
                    .color(v.warn_fg_color),
            );
        }
        // One line per event; the first carries the "Action:" caption.
        let lines: Vec<RichText> = match input {
            Some(input) if !input.actions.is_empty() => input
                .actions
                .iter()
                .map(|(event, a)| {
                    let ev = event.strip_prefix("on").unwrap_or(event).to_lowercase();
                    let what = if a.command {
                        a.path.clone()
                    } else {
                        format!("{} = {}", a.path, a.expression)
                    };
                    RichText::new(format!("{ev}: {what}"))
                })
                .collect(),
            _ if r.kind == Kind::Button => vec![RichText::new("not assigned").weak().italics()],
            _ => vec![RichText::new("encoders can't be assigned yet").weak().italics()],
        };
        for (n, line) in lines.into_iter().enumerate() {
            ui.horizontal(|ui| {
                caption(ui, if n == 0 { "Action:" } else { "" });
                ui.add(egui::Label::new(line).truncate());
            });
        }
    }
    let rect = card.frame.outer_rect(card.content_ui.min_rect());
    let id = ui.scope_id().with(("input_card", &r.device));
    let resp = ui.interact(rect, id, egui::Sense::click());
    let resp = match input {
        Some(i) => resp.on_hover_text(actions_summary(i)),
        None => resp,
    };
    let (fill, stroke) = if selected {
        (
            v.selection.bg_fill.gamma_multiply(0.35),
            egui::Stroke::new(1.5, v.selection.bg_fill),
        )
    } else if resp.hovered() {
        (v.extreme_bg_color, v.widgets.hovered.bg_stroke)
    } else {
        (v.extreme_bg_color, v.widgets.noninteractive.bg_stroke)
    };
    card.frame = card.frame.fill(fill).stroke(stroke);
    card.end(ui);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The board's buttons and encoders, then items that lost their control, then other boards.
fn input_list(
    ui: &mut egui::Ui,
    view: &InputView,
    project: &config::Project,
    live: Option<&Live>,
    selected: Option<&str>,
    actions: &mut Vec<Action>,
) {
    for r in &view.rows {
        let input = item_input(project, r.item).map(|(_, i)| i);
        let age = live
            .and_then(|l| l.activity.get(&r.device))
            .map(|t| t.elapsed().as_secs_f32());
        let sel = selected == Some(r.device.as_str());
        if input_card(ui, r, input, age, sel).clicked() {
            actions.push(Action::SelectInput(r.device.clone()));
        }
        ui.add_space(6.0);
    }
    if view.rows.is_empty() {
        ui.label(RichText::new("This board has no buttons or encoders. Add them in Board Setup.").weak());
    }

    if !view.orphans.is_empty() {
        ui.add_space(10.0);
        egui::CollapsingHeader::new(format!("Not on this board ({})", view.orphans.len()))
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("These items name a control this board doesn't have (renamed or removed).")
                        .weak()
                        .small(),
                );
                let free: Vec<&str> = view
                    .rows
                    .iter()
                    .filter(|r| r.kind == Kind::Button && r.item.is_none())
                    .map(|r| r.device.as_str())
                    .collect();
                for &i in &view.orphans {
                    let Some((it, input)) = item_input(project, Some(i)) else {
                        continue;
                    };
                    ui.horizontal(|ui| {
                        ui.label(format!("{} ({})", it.name, input.key));
                        ui.menu_button("Reassign to…", |ui| {
                            if free.is_empty() {
                                ui.label("no unassigned button");
                            }
                            for d in &free {
                                if ui.button(*d).clicked() {
                                    actions.push(Action::ReassignItem(i, d.to_string()));
                                }
                            }
                        });
                        if ui.small_button("Remove").clicked() {
                            actions.push(Action::RemoveItem(i));
                        }
                        // Last, so a long summary is cut off rather than pushing the buttons away.
                        let text = actions_summary(input);
                        ui.add(egui::Label::new(RichText::new(&text).weak()).truncate())
                            .on_hover_text(text);
                    });
                }
            });
    }

    if !view.other_boards.is_empty() {
        ui.add_space(10.0);
        ui.label(RichText::new("Also in this project").strong());
        for (serial, name, n) in &view.other_boards {
            ui.horizontal(|ui| {
                ui.label(format!("'{name}' ({serial}): {n} items"));
                if ui
                    .small_button("Move to this board")
                    .on_hover_text("for example when this board got a new serial number after a wipe")
                    .clicked()
                {
                    actions.push(Action::MoveItemsHere(serial.clone()));
                }
            });
        }
    }
}

/// Item name plus one block per button event (press, release).
/// What the path field of one event shows besides the path.
struct PathHelp {
    suggestions: Vec<Suggestion>,
    /// In the loaded lists (`None`: no lists).
    known: Option<bool>,
}

fn button_editor(
    ui: &mut egui::Ui,
    row: &state::InputRow,
    project: &config::Project,
    help: &BTreeMap<String, PathHelp>,
    no_lists: bool,
    actions: &mut Vec<Action>,
) {
    let item = item_input(project, row.item);
    ui.horizontal(|ui| {
        ui.label("Button");
        ui.strong(&row.device);
    });
    ui.horizontal(|ui| {
        ui.label("Item name");
        match (row.item, item) {
            (Some(i), Some((it, _))) => {
                let mut name = it.name.clone();
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut name)
                            .id_salt("item_name")
                            .desired_width(220.0),
                    )
                    .on_hover_text("shown in MobiFlight Connector's list")
                    .changed()
                {
                    actions.push(Action::RenameItem(i, name));
                }
            }
            _ => {
                ui.label(RichText::new("named after the button once something is assigned").weak());
            }
        }
    });
    for event in author::BUTTON_EVENTS {
        ui.add_space(10.0);
        let current = item.and_then(|(_, i)| i.actions.get(event));
        event_editor(ui, &row.device, event, current, help.get(event), actions);
    }
    if no_lists {
        ui.add_space(12.0);
        ui.label(
            RichText::new(
                "Tip: Browse… finds commands and datarefs once the HubHop list or X-Plane's lists are loaded.",
            )
            .weak()
            .small(),
        );
    }
}

/// Paths matching what is typed, floating under the field. Stays open while the pointer is
/// over it, so a click lands even though the field loses focus on press.
#[allow(clippy::too_many_arguments)]
fn suggestion_popup(
    ui: &mut egui::Ui,
    field: &egui::Response,
    device: &str,
    event: &str,
    kind: PathKind,
    typed: &str,
    suggestions: &[Suggestion],
    actions: &mut Vec<Action>,
) {
    let id = field.id.with("suggest");
    let dismissed_id = id.with("dismissed");
    let over = ui
        .data(|d| d.get_temp::<egui::Rect>(id))
        .is_some_and(|r| ui.rect_contains_pointer(r));
    if field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.data_mut(|d| d.insert_temp(dismissed_id, typed.to_string()));
    }
    let dismissed = ui.data(|d| d.get_temp::<String>(dismissed_id)).as_deref() == Some(typed);
    if suggestions.is_empty() || dismissed || !(field.has_focus() || over) {
        ui.data_mut(|d| d.remove::<egui::Rect>(id));
        return;
    }
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(field.rect.left_bottom() + egui::vec2(0.0, 2.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(field.rect.width().max(380.0));
                for s in suggestions {
                    let mut text = egui::text::LayoutJob::default();
                    RichText::new(&s.path).monospace().append_to(
                        &mut text,
                        ui.style(),
                        egui::FontSelection::Default,
                        egui::Align::LEFT,
                    );
                    if !s.label.is_empty() {
                        RichText::new(format!("   {}", s.label)).weak().append_to(
                            &mut text,
                            ui.style(),
                            egui::FontSelection::Default,
                            egui::Align::LEFT,
                        );
                    }
                    let b = egui::Button::selectable(false, text).truncate();
                    if ui.add_sized([ui.available_width(), 20.0], b).clicked() {
                        ui.data_mut(|d| d.insert_temp(dismissed_id, s.path.clone()));
                        actions.push(Action::SetPath {
                            device: device.to_string(),
                            event: event.to_string(),
                            kind,
                            path: s.path.clone(),
                        });
                    }
                }
            });
        });
    ui.data_mut(|d| d.insert_temp(id, area.response.rect));
}

/// The window for finding a command or dataref: search, aircraft/system groups, results.
fn picker_window(ctx: &egui::Context, app: &mut App, actions: &mut Vec<Action>) {
    if app.picker.is_none() {
        return;
    }
    app.refresh_picker();
    let lists = app.lists().cloned();
    let loading = matches!(app.lists, ListsState::Loading) || app.busy.as_deref().is_some_and(|b| b.contains("list"));
    let failed = match &app.lists {
        ListsState::Failed(e) => Some(e.clone()),
        _ => None,
    };
    let project_count = app.project_paths().len();
    let busy = app.busy.is_some();
    let Some(p) = app.picker.as_mut() else { return };
    let what = match p.kind {
        PathKind::Command => "command",
        PathKind::Dataref => "dataref",
    };
    let event = match p.event.as_str() {
        "onPress" => "on press",
        "onRelease" => "on release",
        e => e,
    };
    let mut open = true;
    egui::Window::new(format!("Choose a {what} for {} · {event}", p.device))
        .id(egui::Id::unique("xplane_picker"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([980.0, 640.0])
        .show(ctx, |ui| {
            // Lists line.
            ui.horizontal_wrapped(|ui| {
                match &lists {
                    Some(l) if !l.sources.is_empty() => {
                        let text: Vec<String> = l
                            .sources
                            .iter()
                            .map(|s| format!("{} {} ({} paths)", s.name, s.date, s.count))
                            .collect();
                        ui.label(RichText::new(format!("Lists: {}", text.join(" · "))).weak().small());
                    }
                    _ if loading => {
                        ui.spinner();
                        ui.label("Loading lists…");
                    }
                    _ => {
                        ui.label(RichText::new("No lists yet.").strong());
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Import X-Plane lists…"))
                        .on_hover_text(
                            "Commands.txt and DataRefs.txt from X-Plane/Resources/plugins on the sim PC: \
                             every default command and dataref of that X-Plane version",
                        )
                        .clicked()
                    {
                        actions.push(Action::ImportListsDialog);
                    }
                    let has_hubhop = lists
                        .as_ref()
                        .is_some_and(|l| l.sources.iter().any(|s| s.name == "HubHop"));
                    let label = if has_hubhop {
                        "Update HubHop list"
                    } else {
                        "Get HubHop list"
                    };
                    if ui
                        .add_enabled(!busy, egui::Button::new(label))
                        .on_hover_text(
                            "the community list MobiFlight's preset panel uses: named commands and \
                             datarefs for many aircraft (about 5 MB)",
                        )
                        .clicked()
                    {
                        actions.push(Action::FetchHubHop);
                    }
                });
            });
            if let Some(e) = &failed {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Search");
                let r = ui.add(
                    egui::TextEdit::singleline(&mut p.text)
                        .id_salt("picker_search")
                        .hint_text("words from the name, path or description, e.g. landing light")
                        .desired_width(420.0),
                );
                if ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if matches!(p.scope, Scope::Aircraft(ref a) if !xplane::is_generic(a)) {
                    ui.checkbox(&mut p.with_generic, "with generic X-Plane paths")
                        .on_hover_text("add-on aircraft use many of X-Plane's own sim/… commands and datarefs too");
                }
            });
            ui.separator();

            let bottom_h = 40.0;
            let body_h = (ui.available_height() - bottom_h).max(120.0);
            ui.horizontal_top(|ui| {
                // Groups.
                ui.allocate_ui_with_layout(
                    egui::vec2(260.0, body_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("picker_groups")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let total = lists.as_ref().map_or(0, |l| l.catalog.entries.len());
                                if ui
                                    .selectable_label(p.scope == Scope::All, format!("All paths ({total})"))
                                    .clicked()
                                {
                                    actions.push(Action::PickerScope(Scope::All));
                                }
                                if ui
                                    .selectable_label(
                                        p.scope == Scope::Project,
                                        format!("In this project ({project_count})"),
                                    )
                                    .clicked()
                                {
                                    actions.push(Action::PickerScope(Scope::Project));
                                }
                                if let Some(l) = &lists {
                                    let (generic, aircraft): (Vec<_>, Vec<_>) =
                                        l.catalog.tree.iter().partition(|(a, _)| xplane::is_generic(a));
                                    for (title, groups) in [("Aircraft", aircraft), ("Generic", generic)] {
                                        if groups.is_empty() {
                                            continue;
                                        }
                                        ui.add_space(6.0);
                                        ui.label(RichText::new(title).small().weak());
                                        for (a, systems) in groups {
                                            group_tree(ui, &p.scope, a, systems, actions);
                                        }
                                    }
                                }
                            });
                    },
                );
                ui.separator();
                // Results.
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), body_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("picker_results")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if p.hits.is_empty() {
                                    ui.label(RichText::new(empty_hint(lists.is_some(), &p.text)).weak());
                                }
                                for path in &p.hits {
                                    let entry = lists.as_ref().and_then(|l| l.catalog.get(path));
                                    let chosen = p.chosen.as_deref() == Some(path.as_str());
                                    let r = result_row(ui, path, entry, chosen);
                                    if r.clicked() {
                                        p.chosen = Some(path.clone());
                                        p.index = 0;
                                    }
                                    if r.double_clicked() {
                                        p.chosen = Some(path.clone());
                                        actions.push(Action::Pick);
                                    }
                                }
                                if p.total > p.hits.len() {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(format!(
                                            "Showing {} of {} matches. Type more words to narrow it down.",
                                            p.hits.len(),
                                            p.total
                                        ))
                                        .weak(),
                                    );
                                }
                            });
                    },
                );
            });
            ui.separator();
            ui.horizontal(|ui| {
                let entry = p
                    .chosen
                    .as_ref()
                    .and_then(|c| lists.as_ref().and_then(|l| l.catalog.get(c)));
                match &p.chosen {
                    Some(c) => {
                        ui.label(RichText::new(c).monospace().strong());
                        if let Some(n) = entry.and_then(|e| e.array_len()) {
                            ui.label("element");
                            ui.add(egui::DragValue::new(&mut p.index).range(0..=n.saturating_sub(1)))
                                .on_hover_text(format!("this dataref is an array of {n} values"));
                        }
                    }
                    None => {
                        ui.label(RichText::new("Click a result to choose it, double-click to use it.").weak());
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(p.chosen.is_some(), egui::Button::new("Use")).clicked() {
                        actions.push(Action::Pick);
                    }
                    if ui.button("Cancel").clicked() {
                        actions.push(Action::ClosePicker);
                    }
                });
            });
        });
    if !open {
        actions.push(Action::ClosePicker);
    }
}

fn empty_hint(have_lists: bool, text: &str) -> &'static str {
    match (have_lists, text.trim().is_empty()) {
        (false, _) => "Get the HubHop list or import X-Plane's lists (buttons above) to browse commands and datarefs.",
        (true, true) => "Nothing here for this kind of event. Try another group or All paths.",
        (true, false) => "No match. Try fewer words, another group, or All paths.",
    }
}

/// An aircraft group with its systems (folded unless it or one of its systems is chosen).
fn group_tree(
    ui: &mut egui::Ui,
    scope: &Scope,
    aircraft: &str,
    systems: &BTreeMap<String, usize>,
    actions: &mut Vec<Action>,
) {
    let id = ui.make_persistent_id(("picker_group", aircraft));
    let inside = matches!(scope, Scope::Aircraft(a) | Scope::System(a, _) if a == aircraft);
    let state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, inside);
    let count: usize = systems.values().sum();
    state
        .show_header(ui, |ui| {
            let sel = matches!(scope, Scope::Aircraft(a) if a == aircraft);
            if ui.selectable_label(sel, format!("{aircraft} ({count})")).clicked() {
                actions.push(Action::PickerScope(Scope::Aircraft(aircraft.to_string())));
            }
        })
        .body(|ui| {
            for (system, n) in systems {
                let sel = matches!(scope, Scope::System(a, s) if a == aircraft && s == system);
                if ui.selectable_label(sel, format!("{system} ({n})")).clicked() {
                    actions.push(Action::PickerScope(Scope::System(aircraft.to_string(), system.clone())));
                }
            }
        });
}

/// One result: name and groups, the path, the description. The whole row is clickable.
fn result_row(ui: &mut egui::Ui, path: &str, entry: Option<&xplane::Entry>, chosen: bool) -> egui::Response {
    let v = ui.visuals().clone();
    let mut row = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 4))
        .corner_radius(4.0)
        .begin(ui);
    {
        let ui = &mut row.content_ui;
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let label = entry.map(|e| e.label.as_str()).filter(|l| !l.is_empty());
            match label {
                Some(l) => ui.label(RichText::new(l).strong()),
                None => ui.label(RichText::new(path).monospace().strong()),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let groups = entry.map_or_else(
                    || "in this project".to_string(),
                    |e| {
                        let mut g: Vec<String> = e
                            .groups
                            .iter()
                            .map(|g| {
                                format!(
                                    "{} · {}",
                                    g.aircraft.rsplit(" · ").next().unwrap_or(&g.aircraft),
                                    g.system
                                )
                            })
                            .collect();
                        g.dedup();
                        if g.len() > 2 {
                            let more = g.len() - 2;
                            g.truncate(2);
                            g.push(format!("+{more}"));
                        }
                        g.join(", ")
                    },
                );
                ui.add(egui::Label::new(RichText::new(groups).small().weak()).truncate());
            });
        });
        if entry.is_some_and(|e| !e.label.is_empty()) {
            ui.label(RichText::new(path).monospace().small());
        }
        if let Some(e) = entry {
            let mut extra = vec![];
            if !e.data_type.is_empty() {
                extra.push(e.data_type.clone());
            }
            if e.writable == Some(false) {
                extra.push("read-only".into());
            }
            let desc = match (e.description.is_empty(), extra.is_empty()) {
                (true, true) => String::new(),
                (true, false) => extra.join(", "),
                (false, true) => e.description.clone(),
                (false, false) => format!("{} ({})", e.description, extra.join(", ")),
            };
            if !desc.is_empty() {
                ui.add(egui::Label::new(RichText::new(desc).weak().small()).truncate());
            }
        }
    }
    let rect = row.frame.outer_rect(row.content_ui.min_rect());
    let resp = ui.interact(rect, ui.scope_id().with(("picker_row", path)), egui::Sense::click());
    let fill = if chosen {
        v.selection.bg_fill.gamma_multiply(0.35)
    } else if resp.hovered() {
        v.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    row.frame = row.frame.fill(fill);
    row.end(ui);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn event_editor(
    ui: &mut egui::Ui,
    device: &str,
    event: &str,
    current: Option<&config::Action>,
    help: Option<&PathHelp>,
    actions: &mut Vec<Action>,
) {
    let title = match event {
        "onPress" => "On press",
        "onRelease" => "On release",
        e => e,
    };
    let set = |action: Option<config::Action>| Action::SetEvent {
        device: device.to_string(),
        event: event.to_string(),
        action,
    };
    ui.strong(title);
    let mode = match current {
        None => 0,
        Some(a) if a.command => 1,
        Some(_) => 2,
    };
    ui.horizontal(|ui| {
        for (m, text) in [(0, "Nothing"), (1, "Run command"), (2, "Set dataref")] {
            if ui.selectable_label(mode == m, text).clicked() && mode != m {
                let path = current.map(|a| a.path.clone()).unwrap_or_default();
                let action = match m {
                    0 => None,
                    1 => Some(config::Action {
                        command: true,
                        path,
                        expression: "$".into(),
                    }),
                    _ => Some(config::Action {
                        command: false,
                        path,
                        expression: if event == "onRelease" { "0" } else { "1" }.into(),
                    }),
                };
                actions.push(set(action));
            }
        }
    });
    let Some(a) = current else { return };
    egui::Grid::new(("event", event))
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label(if a.command { "Command" } else { "Dataref" });
            let mut path = a.path.clone();
            let hint = if a.command {
                "sim/autopilot/servos_toggle"
            } else {
                "sim/cockpit2/switches/landing_lights_on"
            };
            let kind = if a.command {
                PathKind::Command
            } else {
                PathKind::Dataref
            };
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut path)
                        .id_salt(("path", event))
                        .hint_text(hint)
                        .desired_width(320.0),
                );
                if field.changed() {
                    actions.push(set(Some(config::Action {
                        path: path.clone(),
                        ..a.clone()
                    })));
                }
                if ui
                    .button("Browse…")
                    .on_hover_text("search and browse X-Plane commands and datarefs")
                    .clicked()
                {
                    actions.push(Action::OpenPicker {
                        device: device.to_string(),
                        event: event.to_string(),
                        kind,
                    });
                }
                if let Some(h) = help {
                    suggestion_popup(ui, &field, device, event, kind, &a.path, &h.suggestions, actions);
                }
            });
            ui.end_row();
            if help.is_some_and(|h| h.known == Some(false)) && !a.path.trim().is_empty() {
                ui.label("");
                ui.label(
                    RichText::new("not in the loaded lists: fine for add-on paths, but check the spelling")
                        .weak()
                        .small(),
                );
                ui.end_row();
            }
            if !a.command {
                ui.label("Value");
                ui.horizontal(|ui| {
                    let mut value = a.expression.clone();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut value)
                                .id_salt(("value", event))
                                .desired_width(80.0),
                        )
                        .on_hover_text("a number, or a MobiFlight expression where $ is the dataref's current value")
                        .changed()
                    {
                        actions.push(set(Some(config::Action {
                            expression: value,
                            ..a.clone()
                        })));
                    }
                    for (label, expr, tip) in [
                        ("1", "1", "set it to 1 (on)"),
                        ("0", "0", "set it to 0 (off)"),
                        ("Toggle", "1-$", "1 when it is 0, 0 when it is 1"),
                    ] {
                        if ui
                            .selectable_label(a.expression == expr, label)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            actions.push(set(Some(config::Action {
                                expression: expr.into(),
                                ..a.clone()
                            })));
                        }
                    }
                });
                ui.end_row();
            }
        });
    if let Some(problem) = author::check_action(a) {
        ui.colored_label(ui.visuals().warn_fg_color, problem);
    }
}

fn outputs_page(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    if !live_header(ui, app, actions, "switch its LEDs and displays") {
        return;
    }
    let Some(live) = &app.live else { return };
    let info = live.board.info();
    ui.strong("Outputs on the board");
    egui::ScrollArea::vertical().id_salt("live_outputs").show(ui, |ui| {
        egui::Grid::new("live_out")
            .striped(true)
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                let mut any = false;
                for d in info.devices.iter().filter(|d| !is_input(d.kind)) {
                    any = true;
                    ui.label(&d.name);
                    match d.kind {
                        Kind::Output | Kind::LedSegment => {
                            ui.horizontal(|ui| {
                                let on = live.lit.contains(&d.name);
                                let label = match (d.kind == Kind::Output, on) {
                                    (true, false) => "turn on",
                                    (true, true) => "on – turn off",
                                    (false, false) => "show 8888",
                                    (false, true) => "showing 8888 – clear",
                                };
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
                            ui.label(RichText::new(format!("{:?} (no test yet)", d.kind)).weak());
                        }
                    }
                    ui.end_row();
                }
                if !any {
                    ui.label(RichText::new("No outputs stored on this board.").weak());
                    ui.end_row();
                }
            });
    });
}

fn firmware_tab(ui: &mut egui::Ui, app: &mut App, actions: &mut Vec<Action>) {
    let Some(port) = app.port.clone() else {
        ui.label("Select a board first.");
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

fn firmware_window(ctx: &egui::Context, app: &mut App, actions: &mut Vec<Action>) {
    let mut open = app.firmware_open;
    egui::Window::new("Update firmware")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| firmware_tab(ui, app, actions));
    app.firmware_open &= open;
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
        Confirm::DiscardProject(what) => (
            "Discard project changes?",
            format!(
                "The project '{}' has unsaved changes. {} anyway and lose them?",
                app.project.as_ref().map(|d| d.project.name.as_str()).unwrap_or(""),
                match what {
                    ProjectReplace::New { .. } => "Start a new project",
                    ProjectReplace::Open(_) => "Open the other project",
                }
            ),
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
