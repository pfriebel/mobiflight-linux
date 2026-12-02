//! Choosing an X-Plane command or dataref: the lists (HubHop, X-Plane's own files), the
//! picker window and the suggestions under the path field. The catalog and its search are
//! in `crate::xplane`, so a future AI front end can use the same search.

use super::{App, Done};
use crate::config::{Action, ItemKind};
use crate::xplane::{self, Lists, PathKind, Query};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

/// Most results the picker lists (the count of all matches is shown).
pub const MAX_HITS: usize = 300;

/// Part of the catalog the picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    All,
    /// Paths already used anywhere in the open project.
    Project,
    /// One aircraft group, plus the generic X-Plane paths when `with_generic`.
    Aircraft(String),
    /// One system of an aircraft group.
    System(String, String),
}

/// The lists as loaded.
#[derive(Debug, Clone, Default)]
pub enum ListsState {
    #[default]
    NotLoaded,
    Loading,
    Loaded(Arc<Lists>),
    Failed(String),
}

/// The open picker window.
#[derive(Debug, Clone)]
pub struct Picker {
    /// The control and event it picks for.
    pub device: String,
    pub event: String,
    pub kind: PathKind,
    pub text: String,
    pub scope: Scope,
    /// With an aircraft scope: also X-Plane's generic paths (add-ons use `sim/…` too).
    pub with_generic: bool,
    /// Path chosen in the list.
    pub chosen: Option<String>,
    /// Element of an array dataref.
    pub index: u32,
    /// Results for `searched` (paths), and how many matched in all.
    pub hits: Vec<String>,
    pub total: usize,
    searched: Option<(String, Scope, bool)>,
}

/// One suggestion under the path field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub path: String,
    pub label: String,
}

impl App {
    pub fn lists(&self) -> Option<&Arc<Lists>> {
        match &self.lists {
            ListsState::Loaded(l) => Some(l),
            _ => None,
        }
    }

    /// Loads the kept lists once, in the background (called when the Inputs page shows).
    pub fn ensure_lists(&mut self) {
        if matches!(self.lists, ListsState::NotLoaded) && self.busy.is_none() {
            self.lists = ListsState::Loading;
            self.run_job("Loading X-Plane lists…".into(), true, |ops| {
                Done::Lists(ops.load_lists(), vec![])
            });
        }
    }

    /// Downloads HubHop's X-Plane presets (the list MobiFlight's preset panel uses).
    pub fn fetch_hubhop(&mut self) {
        self.run_job("Downloading the HubHop list…".into(), true, |ops| {
            let r = ops.fetch_hubhop();
            let msg = match &r {
                Ok(l) => l
                    .sources
                    .iter()
                    .find(|s| s.name == "HubHop")
                    .map(|s| format!("HubHop list downloaded: {} paths", s.count))
                    .into_iter()
                    .collect(),
                Err(_) => vec![],
            };
            Done::Lists(r, msg)
        });
    }

    /// Takes X-Plane's `Commands.txt` and/or `DataRefs.txt` (copied from the Windows install).
    pub fn import_xplane_lists(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        self.run_job("Importing X-Plane lists…".into(), true, move |ops| {
            match ops.import_lists(&files) {
                Ok((msgs, lists)) => Done::Lists(Ok(lists), msgs),
                Err(e) => Done::Lists(Err(e), vec![]),
            }
        });
    }

    pub(super) fn lists_done(&mut self, r: anyhow::Result<Lists>, msgs: Vec<String>) {
        for m in msgs {
            self.info(m);
        }
        match r {
            Ok(l) => {
                self.lists = ListsState::Loaded(Arc::new(l));
                self.suggest_cache = None;
                if let Some(p) = &mut self.picker {
                    p.searched = None;
                }
                if self.picker.as_ref().is_some_and(|p| p.scope == Scope::All) {
                    self.picker_default_scope();
                }
            }
            Err(e) => {
                let msg = format!("{e:#}");
                self.error(msg.clone());
                // A failed download or import keeps the lists already loaded.
                if !matches!(self.lists, ListsState::Loaded(_)) {
                    self.lists = ListsState::Failed(msg);
                }
            }
        }
    }

    /// Every X-Plane path the open project uses (inputs and outputs, all boards).
    pub fn project_paths(&self) -> BTreeSet<String> {
        let Some(d) = &self.project else {
            return BTreeSet::new();
        };
        let mut set = BTreeSet::new();
        for it in &d.project.items {
            match &it.kind {
                ItemKind::Input(i) => set.extend(i.actions.values().map(|a| a.path.clone())),
                ItemKind::Output(o) => {
                    set.insert(o.dataref.clone());
                }
                ItemKind::Unsupported { .. } => {}
            }
        }
        set.retain(|p| !p.trim().is_empty());
        set
    }

    /// Opens the picker for one event of a control of the selected board.
    pub fn open_picker(&mut self, device: &str, event: &str, kind: PathKind) {
        self.ensure_lists();
        let current = self.button_action(device, event);
        let text = String::new();
        self.picker = Some(Picker {
            device: device.to_string(),
            event: event.to_string(),
            kind,
            text,
            scope: Scope::All,
            with_generic: true,
            chosen: current.map(|a| a.path).filter(|p| !p.is_empty()),
            index: 0,
            hits: vec![],
            total: 0,
            searched: None,
        });
        self.picker_default_scope();
    }

    /// Opens on the aircraft remembered for this project, else the one its paths point to.
    fn picker_default_scope(&mut self) {
        let remembered = self
            .project
            .as_ref()
            .and_then(|d| d.file.as_ref())
            .and_then(|f| self.ops.project_aircraft(f));
        let guess = self.lists().and_then(|l| {
            l.catalog
                .guess_aircraft(self.project_paths().iter().map(String::as_str))
        });
        let known = |a: &String| self.lists().is_some_and(|l| l.catalog.tree.contains_key(a));
        let scope = match remembered.filter(known).or(guess) {
            Some(a) => Scope::Aircraft(a),
            None => Scope::All,
        };
        if let Some(p) = &mut self.picker {
            p.scope = scope;
            p.searched = None;
        }
    }

    pub fn close_picker(&mut self) {
        self.picker = None;
    }

    /// Changes what the picker shows; an aircraft chosen is remembered for the project.
    pub fn set_picker_scope(&mut self, scope: Scope) {
        let aircraft = match &scope {
            Scope::Aircraft(a) | Scope::System(a, _) if !xplane::is_generic(a) => Some(a.clone()),
            _ => None,
        };
        if let (Some(a), Some(f)) = (aircraft, self.project.as_ref().and_then(|d| d.file.clone())) {
            self.ops.set_project_aircraft(&f, &a);
        }
        if let Some(p) = &mut self.picker {
            p.scope = scope;
        }
    }

    /// Brings the picker's results up to date with its search text and scope.
    pub fn refresh_picker(&mut self) {
        let Some(p) = &self.picker else { return };
        let key = (p.text.clone(), p.scope.clone(), p.with_generic);
        if p.searched.as_ref() == Some(&key) {
            return;
        }
        let project = (p.scope == Scope::Project).then(|| self.project_paths());
        // With no list yet, the project's own paths are all there is to offer.
        let project = project.or_else(|| {
            self.lists()
                .is_none_or(|l| l.catalog.is_empty())
                .then(|| self.project_paths())
        });
        let (hits, total) = match self.lists().filter(|l| !l.catalog.is_empty()) {
            Some(l) => {
                let cat = &l.catalog;
                let mut q = Query {
                    text: p.text.clone(),
                    kind: Some(p.kind),
                    writable: p.kind == PathKind::Dataref,
                    ..Query::default()
                };
                match &p.scope {
                    Scope::All | Scope::Project => {}
                    Scope::Aircraft(a) => {
                        q.aircraft.push(a.clone());
                        if p.with_generic && !xplane::is_generic(a) {
                            q.aircraft
                                .extend(cat.tree.keys().filter(|k| xplane::is_generic(k)).cloned());
                        }
                    }
                    Scope::System(a, s) => {
                        q.aircraft.push(a.clone());
                        q.system = Some(s.clone());
                    }
                }
                let found = cat.search(&q);
                let mut paths: Vec<String> = match &project {
                    Some(used) => found
                        .iter()
                        .filter(|e| used.contains(&e.path))
                        .map(|e| e.path.clone())
                        .collect(),
                    None => found.iter().map(|e| e.path.clone()).collect(),
                };
                // Project paths no list knows (add-on plugins) are still offered.
                if let Some(used) = &project {
                    let words: Vec<String> = p.text.split_whitespace().map(str::to_lowercase).collect();
                    for u in used {
                        let base = u.split('[').next().unwrap_or(u);
                        if cat.get(u).is_none()
                            && cat.get(base).is_none_or(|e| e.kind.is_none_or(|k| k == p.kind))
                            && words.iter().all(|w| u.to_lowercase().contains(w))
                            && !paths.contains(u)
                        {
                            paths.push(u.clone());
                        }
                    }
                }
                let total = paths.len();
                paths.truncate(MAX_HITS);
                (paths, total)
            }
            None => {
                let words: Vec<String> = p.text.split_whitespace().map(str::to_lowercase).collect();
                let paths: Vec<String> = project
                    .into_iter()
                    .flatten()
                    .filter(|u| words.iter().all(|w| u.to_lowercase().contains(w)))
                    .collect();
                (paths.clone(), paths.len())
            }
        };
        let p = self.picker.as_mut().expect("checked above");
        p.hits = hits;
        p.total = total;
        p.searched = Some(key);
    }

    /// Uses the chosen path for the picker's event (with the array index when needed).
    pub fn pick(&mut self) {
        let Some(p) = self.picker.take() else { return };
        let Some(path) = p.chosen.clone() else {
            self.picker = Some(p);
            return;
        };
        let array = self
            .lists()
            .and_then(|l| l.catalog.get(&path))
            .and_then(|e| e.array_len())
            .is_some();
        let path = if array { format!("{path}[{}]", p.index) } else { path };
        self.set_path(&p.device, &p.event, p.kind, &path);
    }

    /// Sets the path of an event, keeping its value; makes it a command or dataref event.
    pub fn set_path(&mut self, device: &str, event: &str, kind: PathKind, path: &str) {
        let command = kind == PathKind::Command;
        let action = match self.button_action(device, event) {
            Some(a) if a.command == command => Action {
                path: path.to_string(),
                ..a
            },
            _ => Action {
                command,
                path: path.to_string(),
                expression: match (command, event) {
                    (true, _) => "$",
                    (false, "onRelease") => "0",
                    (false, _) => "1",
                }
                .into(),
            },
        };
        self.set_button_event(device, event, Some(action));
    }

    /// What one event of a button of the selected board does now.
    pub fn button_action(&self, device: &str, event: &str) -> Option<Action> {
        let (_, serial) = self.board_identity()?;
        let project = &self.project.as_ref()?.project;
        let i = crate::config::author::find_button(project, &serial, device)?;
        match &project.items[i].kind {
            ItemKind::Input(inp) => inp.actions.get(event).cloned(),
            _ => None,
        }
    }

    /// The best few paths for what is typed in a path field (cached for the same text).
    pub fn suggestions(&mut self, text: &str, kind: PathKind) -> Vec<Suggestion> {
        let text = text.trim();
        if text.len() < 2 {
            return vec![];
        }
        if let Some((t, k, s)) = &self.suggest_cache {
            if t == text && *k == kind {
                return s.clone();
            }
        }
        let Some(l) = self.lists() else { return vec![] };
        let q = Query {
            text: text.to_string(),
            kind: Some(kind),
            writable: kind == PathKind::Dataref,
            ..Query::default()
        };
        let s: Vec<Suggestion> = l
            .catalog
            .search(&q)
            .into_iter()
            .filter(|e| e.path != text)
            .take(8)
            .map(|e| Suggestion {
                path: e.path.clone(),
                label: e.label.clone(),
            })
            .collect();
        self.suggest_cache = Some((text.to_string(), kind, s.clone()));
        s
    }

    /// Whether a typed path is in the loaded lists (`None`: no lists to tell).
    pub fn path_known(&self, path: &str) -> Option<bool> {
        let l = self.lists().filter(|l| !l.catalog.is_empty())?;
        let base = path.split('[').next().unwrap_or(path);
        Some(l.catalog.get(path).is_some() || l.catalog.get(base).is_some())
    }
}
