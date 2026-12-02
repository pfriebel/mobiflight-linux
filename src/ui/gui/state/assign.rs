//! The Inputs page: the MobiFlight project (`.mfproj`) and what each of the selected
//! board's buttons does in X-Plane. The editing itself is done by `config::author`, so a
//! future AI front end can use the same functions.

use super::{App, Confirm, Kind, PortState};
use crate::board::mfmc::ConfigDevice;
use crate::config::{self, author, Action, InputKind, ItemKind, Project};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The project being edited.
#[derive(Debug, Clone)]
pub struct ProjectDoc {
    pub project: Project,
    /// The `.mfproj` it was opened from or saved to (`None` for a new or imported `.mcc` one).
    pub file: Option<PathBuf>,
    /// The document as last opened or saved, to tell whether there are unsaved changes.
    saved: Json,
}

impl ProjectDoc {
    fn new(project: Project, file: Option<PathBuf>) -> ProjectDoc {
        ProjectDoc {
            saved: project.to_mfproj(),
            project,
            file,
        }
    }

    pub fn dirty(&self) -> bool {
        self.project.to_mfproj() != self.saved
    }
}

/// Things that replace the open project (asked about first when it has unsaved changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectReplace {
    /// A new, empty project; saved at once when `file` is given.
    New {
        name: String,
        file: Option<PathBuf>,
    },
    Open(PathBuf),
}

/// One input control of the selected board, with its project item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRow {
    pub device: String,
    pub kind: Kind,
    /// Stored on the board (false: added in Board Setup but not written yet).
    pub on_board: bool,
    /// Index of its item in the project.
    pub item: Option<usize>,
}

/// Everything the Inputs page shows for the selected board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputView {
    pub board_name: String,
    pub serial: String,
    pub rows: Vec<InputRow>,
    /// Input items of this board whose control no longer exists (renamed or removed).
    pub orphans: Vec<usize>,
    /// Items of other boards: serial, board name, number of items.
    pub other_boards: Vec<(String, String, usize)>,
}

fn input_kind(d: &ConfigDevice) -> Option<Kind> {
    match d {
        ConfigDevice::Button { .. } => Some(Kind::Button),
        ConfigDevice::Encoder { .. } => Some(Kind::Encoder),
        _ => None,
    }
}

impl App {
    /// Name and serial of the selected board, as MobiFlight will see it.
    pub fn board_identity(&self) -> Option<(String, String)> {
        self.selected_info().map(|i| (i.name.clone(), i.serial.clone()))
    }

    pub fn new_project(&mut self, name: &str) {
        self.replace_project(ProjectReplace::New {
            name: name.to_string(),
            file: None,
        });
    }

    /// A new project named after the file, saved there straight away.
    pub fn new_project_at(&mut self, path: &Path) {
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.replace_project(ProjectReplace::New {
            name,
            file: Some(path.to_path_buf()),
        });
    }

    pub fn open_project(&mut self, path: &Path) {
        self.replace_project(ProjectReplace::Open(path.to_path_buf()));
    }

    /// Replaces the project, asking first when it has unsaved changes.
    pub fn replace_project(&mut self, what: ProjectReplace) {
        if self.project.as_ref().is_some_and(ProjectDoc::dirty) {
            self.confirm = Some(Confirm::DiscardProject(what));
        } else {
            self.do_replace_project(what);
        }
    }

    pub(super) fn do_replace_project(&mut self, what: ProjectReplace) {
        match what {
            ProjectReplace::New { name, file } => {
                let name = match name.trim() {
                    "" => "MobiFlight project",
                    n => n,
                };
                self.project = Some(ProjectDoc::new(Project::new(name), None));
                self.info(format!("new project '{name}'"));
                if let Some(f) = file {
                    self.save_project(&f);
                }
            }
            ProjectReplace::Open(path) => match config::load_any(&path) {
                Ok(import) => {
                    for w in import.warnings {
                        self.info(w);
                    }
                    // A legacy .mcc is imported; saving it asks for a new .mfproj name.
                    let is_mfproj = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mfproj"));
                    let n = import.project.items.len();
                    self.project = Some(ProjectDoc::new(import.project, is_mfproj.then(|| path.clone())));
                    if is_mfproj {
                        self.ops.set_last_project(&path);
                    }
                    self.info(format!("opened project {} ({n} items)", path.display()));
                }
                Err(e) => self.error(format!("{e:#}")),
            },
        }
        self.input = None;
    }

    pub fn save_project(&mut self, path: &Path) {
        // Assigned buttons MobiFlight won't find on the board yet.
        let unwritten: Vec<String> = self
            .input_view()
            .map(|v| {
                v.rows
                    .into_iter()
                    .filter(|r| r.item.is_some() && !r.on_board)
                    .map(|r| r.device)
                    .collect()
            })
            .unwrap_or_default();
        let Some(d) = &mut self.project else { return };
        match d.project.save_mfproj(path) {
            Ok(()) => {
                d.file = Some(path.to_path_buf());
                d.saved = d.project.to_mfproj();
                self.ops.set_last_project(path);
                self.info(format!("saved project {}", path.display()));
                if !unwritten.is_empty() {
                    self.error(format!(
                        "not on the board yet, write the layout first: {}",
                        unwritten.join(", ")
                    ));
                }
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// The selected board's inputs and their items. `None` without a project or without a
    /// board that answered as MobiFlight (no serial number to match items by).
    pub fn input_view(&self) -> Option<InputView> {
        let (board_name, serial) = self.board_identity()?;
        let project = &self.project.as_ref()?.project;
        let info = match self.port_state.get(self.port.as_ref()?)? {
            PortState::Board(i) => i,
            _ => return None,
        };
        // The edited layout when it belongs to this board (it may have unwritten controls),
        // otherwise what the board reported.
        let doc = self
            .doc
            .as_ref()
            .filter(|d| d.board.as_ref().is_some_and(|(p, _)| Some(p) == self.port.as_ref()));
        let (controls, stored): (Vec<(String, Kind)>, Vec<String>) = match doc {
            Some(d) => (
                d.cfg
                    .devices
                    .iter()
                    .filter_map(|dev| input_kind(dev).map(|k| (dev.name().to_string(), k)))
                    .collect(),
                d.board
                    .as_ref()
                    .map(|(_, c)| c.devices.iter().map(|x| x.name().to_string()).collect())
                    .unwrap_or_default(),
            ),
            None => (
                info.devices
                    .iter()
                    .filter(|d| matches!(d.kind, Kind::Button | Kind::Encoder))
                    .map(|d| (d.name.clone(), d.kind))
                    .collect(),
                info.devices.iter().map(|d| d.name.clone()).collect(),
            ),
        };
        let rows = controls
            .iter()
            .map(|(name, kind)| {
                InputRow {
                device: name.clone(),
                kind: *kind,
                on_board: stored.contains(name),
                item: match kind {
                    Kind::Button => author::find_button(project, &serial, name),
                    _ => author::items_for_board(project, &serial)
                        .find(|(_, it)| {
                            matches!(&it.kind, ItemKind::Input(i) if i.kind == InputKind::Encoder && i.key == *name)
                        })
                        .map(|(i, _)| i),
                },
            }
            })
            .collect();
        let orphans = author::items_for_board(project, &serial)
            .filter(|(_, it)| matches!(&it.kind, ItemKind::Input(i) if !controls.iter().any(|(n, _)| *n == i.key)))
            .map(|(i, _)| i)
            .collect();
        let mut others: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for it in &project.items {
            let s = author::serial_of(&it.controller);
            if s != serial && !s.is_empty() {
                let e = others
                    .entry(s.to_string())
                    .or_insert_with(|| (author::board_name_of(&it.controller).to_string(), 0));
                e.1 += 1;
            }
        }
        Some(InputView {
            board_name,
            serial,
            rows,
            orphans,
            other_boards: others.into_iter().map(|(s, (n, c))| (s, n, c)).collect(),
        })
    }

    /// Sets or clears what a button event of the selected board does.
    pub fn set_button_event(&mut self, device: &str, event: &str, action: Option<Action>) {
        let Some((name, serial)) = self.board_identity() else {
            return;
        };
        let Some(d) = &mut self.project else { return };
        author::set_button_event(&mut d.project, &name, &serial, device, event, action);
    }

    /// Control `device` of the layout was renamed from `old` to `new` (called for every
    /// keystroke): the project items that used it follow, so their actions are kept.
    /// The items are picked when the rename starts and carried through every
    /// intermediate name, so passing over another control's name doesn't grab its items.
    pub fn control_renamed(&mut self, device: usize, old: &str, new: &str) {
        if self.input.as_deref() == Some(old) {
            self.input = Some(new.to_string());
        }
        let Some((_, serial)) = self.board_identity() else {
            return;
        };
        let shared = self.doc.as_ref().is_some_and(|d| {
            d.cfg
                .devices
                .iter()
                .enumerate()
                .any(|(j, dev)| j != device && dev.name() == old)
        });
        let Some(d) = &mut self.project else { return };
        let mut items = match self.renaming.take() {
            Some((i, name, items)) if i == device && name == old => items,
            _ => Vec::new(),
        };
        // Items of this name (at the start, or made since): only while no other control has
        // it, as they could be that control's.
        if !shared {
            for g in author::items_using(&d.project, &serial, old) {
                if !items.contains(&g) {
                    items.push(g);
                }
            }
        }
        author::retarget(&mut d.project, &items, new);
        self.renaming = Some((device, new.to_string(), items));
    }

    pub fn rename_item(&mut self, idx: usize, name: &str) {
        if let Some(it) = self.project.as_mut().and_then(|d| d.project.items.get_mut(idx)) {
            it.name = name.to_string();
        }
    }

    /// Points an orphaned item at a control of the selected board.
    pub fn reassign_item(&mut self, idx: usize, device: &str) {
        if let Some(d) = &mut self.project {
            author::reassign(&mut d.project, idx, device);
        }
    }

    pub fn remove_item(&mut self, idx: usize) {
        if let Some(d) = &mut self.project {
            if idx < d.project.items.len() {
                d.project.items.remove(idx);
            }
        }
    }

    /// Moves another board's items to the selected board (e.g. it got a new serial).
    pub fn move_board_items_here(&mut self, from_serial: &str) {
        let Some((name, serial)) = self.board_identity() else {
            return;
        };
        let Some(d) = &mut self.project else { return };
        let n = author::move_board_items(&mut d.project, from_serial, &name, &serial);
        self.info(format!("moved {n} items from {from_serial} to '{name}' ({serial})"));
    }
}
