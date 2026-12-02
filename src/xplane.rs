//! Catalog of X-Plane commands and datarefs to pick from when assigning a control.
//!
//! Merged from two kinds of list, both optional:
//! - HubHop's X-Plane presets, the community list MobiFlight's own preset panel downloads
//!   ([`HUBHOP_URL`]): readable labels, grouped by vendor, aircraft and system.
//! - X-Plane's own `Resources/plugins/Commands.txt` and `DataRefs.txt` from an install: the
//!   complete list for that X-Plane version, with dataref types and whether they are writable.
//!
//! mfx never talks to X-Plane: these are files only. Paths in no list are still allowed.

use anyhow::{bail, Context, Result};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Where MobiFlight Connector downloads its X-Plane presets from.
pub const HUBHOP_URL: &str = "https://hubhop-api-mgtm.azure-api.net/api/v1/xplane/presets?type=json";

/// Aircraft group for the paths of X-Plane's own lists.
pub const XPLANE_GROUP: &str = "X-Plane (all default paths)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PathKind {
    Command,
    Dataref,
}

/// Where a path appears: aircraft group ("Vendor · Aircraft") and system within it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Group {
    pub aircraft: String,
    pub system: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    /// `None` when the list didn't say (some HubHop entries).
    pub kind: Option<PathKind>,
    /// Readable name ("Landing Lights On"); empty when only X-Plane's lists have the path.
    pub label: String,
    pub description: String,
    pub groups: Vec<Group>,
    /// For datarefs: whether it can be set. `None` when unknown.
    pub writable: Option<bool>,
    /// For datarefs: X-Plane type, such as `int`, `float[8]`.
    pub data_type: String,
}

impl Entry {
    /// Number of elements of an array dataref (`float[8]` → 8); `None` for a plain value.
    /// Byte arrays are strings and count as plain.
    pub fn array_len(&self) -> Option<u32> {
        if self.data_type.starts_with("byte") || self.path.ends_with(']') {
            return None;
        }
        let (_, rest) = self.data_type.split_once('[')?;
        rest.strip_suffix(']')?.parse().ok()
    }
}

/// What to look for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Words that must all appear in the path, label, description or system.
    pub text: String,
    /// Only this kind (entries of unknown kind always match).
    pub kind: Option<PathKind>,
    /// Leave out datarefs known to be read-only.
    pub writable: bool,
    /// Only these aircraft groups (empty: all).
    pub aircraft: Vec<String>,
    /// Only this system (within the aircraft groups).
    pub system: Option<String>,
}

/// Commands and datarefs from every list loaded, one entry per path.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    index: HashMap<String, usize>,
    /// Aircraft group → system → number of entries.
    pub tree: BTreeMap<String, BTreeMap<String, usize>>,
}

/// A path's place in a catalog list: `"Laminar Research · King Air C90"`.
fn aircraft_key(vendor: &str, aircraft: &str) -> String {
    match (vendor.trim(), aircraft.trim()) {
        ("", a) => a.to_string(),
        (v, "") => v.to_string(),
        (v, a) => format!("{v} · {a}"),
    }
}

/// A usable X-Plane path: no spaces or expressions, at least one `/`.
fn plausible_path(p: &str) -> bool {
    !p.is_empty()
        && p.contains('/')
        && !p.starts_with('/')
        && !p
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '>' | '<' | ',' | '"'))
}

/// System for a path of X-Plane's own lists: `sim/lights/…` → `lights`,
/// `sim/cockpit2/switches/…` → `cockpit2/switches`.
fn xplane_system(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        [_, second, third, _, ..] if second.starts_with("cockpit") || second.starts_with("flightmodel") => {
            format!("{second}/{third}")
        }
        [_, second, _, ..] => second.to_string(),
        _ => "other".to_string(),
    }
}

impl Catalog {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.index.get(path).map(|&i| &self.entries[i])
    }

    /// Adds a path, merging it with the entry already there.
    fn add(&mut self, e: Entry) {
        match self.index.get(&e.path) {
            Some(&i) => {
                let old = &mut self.entries[i];
                if old.label.is_empty() {
                    old.label = e.label;
                }
                if old.description.is_empty() {
                    old.description = e.description;
                }
                old.kind = old.kind.or(e.kind);
                // X-Plane's lists know; HubHop only guesses from how a preset is used.
                if e.writable.is_some() && (old.writable.is_none() || !e.data_type.is_empty()) {
                    old.writable = e.writable;
                }
                if old.data_type.is_empty() {
                    old.data_type = e.data_type;
                }
                for g in e.groups {
                    if !old.groups.contains(&g) {
                        old.groups.push(g);
                    }
                }
            }
            None => {
                self.index.insert(e.path.clone(), self.entries.len());
                self.entries.push(e);
            }
        }
    }

    /// Recomputes the group tree after adding lists.
    fn finish(&mut self) {
        self.tree.clear();
        for e in &self.entries {
            for g in &e.groups {
                *self
                    .tree
                    .entry(g.aircraft.clone())
                    .or_default()
                    .entry(g.system.clone())
                    .or_default() += 1;
            }
        }
    }

    /// Adds HubHop's X-Plane presets (the JSON array MobiFlight downloads). Entries that
    /// aren't X-Plane paths (expressions, MSFS events) are skipped. Returns how many were taken.
    pub fn add_hubhop(&mut self, json: &str) -> Result<usize> {
        let v: Json = serde_json::from_str(json).context("the HubHop list isn't valid JSON")?;
        let Some(list) = v.as_array() else {
            bail!("the HubHop list isn't a list of presets");
        };
        // Spellings differ ("vskylabs" / "VSkyLabs"): the first one seen names the group.
        let mut names: HashMap<String, String> = HashMap::new();
        let mut n = 0;
        for p in list {
            let s = |k: &str| p[k].as_str().unwrap_or("").trim().to_string();
            let path = s("code");
            if !plausible_path(&path) {
                continue;
            }
            let key = aircraft_key(&s("vendor"), &s("aircraft"));
            let aircraft = names.entry(key.to_lowercase()).or_insert(key).clone();
            let kind = match s("codeType").as_str() {
                "Command" => Some(PathKind::Command),
                "DataRef" => Some(PathKind::Dataref),
                _ => None,
            };
            let preset = s("presetType");
            let writable = (kind == Some(PathKind::Dataref)).then(|| preset.starts_with("Input"));
            let system = match s("system") {
                s if s.is_empty() => "Other".to_string(),
                s => s.replace('_', " "),
            };
            self.add(Entry {
                path,
                kind,
                label: s("label"),
                description: s("description"),
                groups: vec![Group { aircraft, system }],
                writable,
                data_type: String::new(),
            });
            n += 1;
        }
        self.finish();
        Ok(n)
    }

    /// Adds X-Plane's `Commands.txt`: one command per line, path then description.
    pub fn add_commands_txt(&mut self, text: &str) -> usize {
        let mut n = 0;
        for line in text.lines() {
            let line = line.trim();
            let (path, desc) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            if !plausible_path(path) {
                continue;
            }
            self.add(Entry {
                path: path.to_string(),
                kind: Some(PathKind::Command),
                label: String::new(),
                description: desc.trim().to_string(),
                groups: vec![Group {
                    aircraft: XPLANE_GROUP.to_string(),
                    system: xplane_system(path),
                }],
                writable: None,
                data_type: String::new(),
            });
            n += 1;
        }
        self.finish();
        n
    }

    /// Adds X-Plane's `DataRefs.txt`: a version line, then one dataref per line with
    /// tab-separated path, type, writable (`y`/`n`), units and description.
    pub fn add_datarefs_txt(&mut self, text: &str) -> usize {
        let mut n = 0;
        for line in text.lines() {
            let mut cols = line.split('\t').map(str::trim);
            let path = cols.next().unwrap_or("");
            if !plausible_path(path) {
                continue;
            }
            let data_type = cols.next().unwrap_or("").to_string();
            let writable = match cols.next() {
                Some("y") => Some(true),
                Some("n") => Some(false),
                _ => None,
            };
            let units = cols.next().unwrap_or("");
            let desc = cols.collect::<Vec<_>>().join(" ");
            let description = match (units, desc.is_empty()) {
                ("" | "???", _) => desc,
                (u, true) => format!("[{u}]"),
                (u, false) => format!("{desc} [{u}]"),
            };
            self.add(Entry {
                path: path.to_string(),
                kind: Some(PathKind::Dataref),
                label: String::new(),
                description,
                groups: vec![Group {
                    aircraft: XPLANE_GROUP.to_string(),
                    system: xplane_system(path),
                }],
                writable,
                data_type,
            });
            n += 1;
        }
        self.finish();
        n
    }

    /// Entries matching the query, best first.
    pub fn search(&self, q: &Query) -> Vec<&Entry> {
        let words: Vec<String> = q.text.split_whitespace().map(str::to_lowercase).collect();
        let phrase = q.text.trim().to_lowercase();
        let mut hits: Vec<(u32, &Entry)> = self
            .entries
            .iter()
            .filter(|e| q.kind.is_none() || e.kind.is_none() || e.kind == q.kind)
            .filter(|e| !(q.writable && e.kind == Some(PathKind::Dataref) && e.writable == Some(false)))
            .filter(|e| {
                q.aircraft.is_empty()
                    || e.groups
                        .iter()
                        .any(|g| q.aircraft.contains(&g.aircraft) && q.system.as_ref().is_none_or(|s| *s == g.system))
            })
            .filter_map(|e| {
                if words.is_empty() {
                    return Some((0, e));
                }
                let path = e.path.to_lowercase();
                let label = e.label.to_lowercase();
                let rest = format!(
                    "{} {}",
                    e.description.to_lowercase(),
                    e.groups
                        .iter()
                        .map(|g| g.system.to_lowercase())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                if !words
                    .iter()
                    .all(|w| path.contains(w) || label.contains(w) || rest.contains(w))
                {
                    return None;
                }
                let starts_word = |text: &str, w: &str| {
                    text.split(|c: char| !c.is_alphanumeric())
                        .any(|part| part.starts_with(w))
                };
                let mut score = 0;
                if path == phrase {
                    score += 1000;
                } else if path.starts_with(&phrase) {
                    score += 500;
                }
                if label.contains(&phrase) {
                    score += 200;
                }
                for w in &words {
                    if starts_word(&label, w) {
                        score += 40;
                    }
                    if starts_word(&path, w) {
                        score += 20;
                    }
                }
                if !e.label.is_empty() {
                    score += 5;
                }
                Some((score, e))
            })
            .collect();
        hits.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then_with(|| a.path.cmp(&b.path)));
        hits.into_iter().map(|(_, e)| e).collect()
    }

    /// The HubHop aircraft group with most of these paths (to open the picker on), leaving
    /// out the generic groups every aircraft uses.
    pub fn guess_aircraft<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> Option<String> {
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for p in paths {
            let base = p.split('[').next().unwrap_or(p);
            let Some(e) = self.get(p).or_else(|| self.get(base)) else {
                continue;
            };
            for g in &e.groups {
                if !is_generic(&g.aircraft) {
                    *count.entry(&g.aircraft).or_default() += 1;
                }
            }
        }
        count
            .into_iter()
            .max_by_key(|&(name, n)| (n, std::cmp::Reverse(name)))
            .map(|(name, _)| name.to_string())
    }
}

/// Groups every aircraft can use: X-Plane's own lists and HubHop's Laminar "Generic".
pub fn is_generic(aircraft: &str) -> bool {
    aircraft == XPLANE_GROUP || aircraft.ends_with("· Generic")
}

/// Which X-Plane list a file is, from its content: `DataRefs.txt` lines have tab-separated
/// columns with a type.
pub fn is_datarefs_txt(text: &str) -> bool {
    text.lines()
        .take(50)
        .filter(|l| l.contains('\t'))
        .any(|l| l.split('\t').nth(2).is_some_and(|w| matches!(w.trim(), "y" | "n")))
}

/// Where the lists are kept: the user's cache folder (`~/.cache` on Linux,
/// `%LOCALAPPDATA%` on Windows) under `mfx/xplane`.
pub fn lists_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("mfx")
        .join("xplane")
}

const HUBHOP_FILE: &str = "hubhop-xplane.json";
const COMMANDS_FILE: &str = "Commands.txt";
const DATAREFS_FILE: &str = "DataRefs.txt";

/// One list file that is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// "HubHop", "Commands.txt" or "DataRefs.txt".
    pub name: String,
    /// When it was downloaded or imported, `YYYY-MM-DD`.
    pub date: String,
    /// Paths taken from it.
    pub count: usize,
}

/// The catalog and what it was made from.
#[derive(Debug, Clone, Default)]
pub struct Lists {
    pub catalog: Catalog,
    pub sources: Vec<Source>,
}

/// `YYYY-MM-DD` of a file's modification time (UTC).
fn file_date(path: &Path) -> String {
    let secs = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Loads every list kept in `dir` (none is fine: an empty catalog).
pub fn load(dir: &Path) -> Result<Lists> {
    let mut lists = Lists::default();
    let read = |name: &str| -> Result<Option<(String, String)>> {
        let path = dir.join(name);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some((String::from_utf8_lossy(&bytes).into_owned(), file_date(&path))))
    };
    if let Some((text, date)) = read(HUBHOP_FILE)? {
        let count = lists.catalog.add_hubhop(&text)?;
        lists.sources.push(Source {
            name: "HubHop".into(),
            date,
            count,
        });
    }
    if let Some((text, date)) = read(COMMANDS_FILE)? {
        let count = lists.catalog.add_commands_txt(&text);
        lists.sources.push(Source {
            name: COMMANDS_FILE.into(),
            date,
            count,
        });
    }
    if let Some((text, date)) = read(DATAREFS_FILE)? {
        let count = lists.catalog.add_datarefs_txt(&text);
        lists.sources.push(Source {
            name: DATAREFS_FILE.into(),
            date,
            count,
        });
    }
    Ok(lists)
}

/// Keeps a downloaded HubHop list (the JSON from [`HUBHOP_URL`]) in `dir`, if it is a usable
/// list. Returns how many paths it has. Downloading is left to the caller.
pub fn store_hubhop(dir: &Path, json: &str) -> Result<usize> {
    let n = Catalog::default().add_hubhop(json)?;
    if n == 0 {
        bail!("the downloaded HubHop list has no X-Plane paths");
    }
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{HUBHOP_FILE}.part"));
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, dir.join(HUBHOP_FILE))?;
    Ok(n)
}

/// Copies X-Plane's `Commands.txt` or `DataRefs.txt` (told apart by content) into `dir`,
/// replacing the one there. Returns which list it was and how many paths it has.
pub fn import(dir: &Path, file: &Path) -> Result<(&'static str, usize)> {
    let bytes = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let (name, n) = if is_datarefs_txt(&text) {
        (DATAREFS_FILE, Catalog::default().add_datarefs_txt(&text))
    } else {
        (COMMANDS_FILE, Catalog::default().add_commands_txt(&text))
    };
    if n == 0 {
        bail!(
            "{} is neither X-Plane's Commands.txt nor DataRefs.txt",
            file.file_name().map(|f| f.to_string_lossy()).unwrap_or_default()
        );
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(name), &bytes)?;
    Ok((name, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUBHOP: &str = r#"[
      {"vendor":"Laminar Research","aircraft":"Generic","system":"Lights","label":"Landing Lights On",
       "code":"sim/lights/landing_lights_on","presetType":"Input","codeType":"Command",
       "description":"Turn landing lights on"},
      {"vendor":"Laminar Research","aircraft":"King Air C90","system":"Avionics","label":"EFIS FD Power Toggle",
       "code":"laminar/c90/avionics/switch/fd","presetType":"Input","codeType":"Command","description":""},
      {"vendor":"Laminar Research","aircraft":"Generic","system":"Autopilot","label":"Vvi Step Ft",
       "code":"sim/aircraft/autopilot/vvi_step_ft","presetType":"InputOutput","codeType":"DataRef",
       "description":"Step increment for autopilot VVI"},
      {"vendor":"Laminar Research","aircraft":"Generic","system":"Annunciators","label":"Gear warning",
       "code":"sim/cockpit2/annunciators/gear_warning","presetType":"Output","codeType":"DataRef"},
      {"vendor":"Toliss","aircraft":"Airbus A319","system":"Lights","label":"Landing Lights On",
       "code":"sim/lights/landing_lights_on","presetType":"Input","codeType":"Command"},
      {"vendor":"vskylabs","aircraft":"510X-VLJ","system":"Annunciation","label":"annun test",
       "code":"vskylabs/510X-VLJ/annunciation/annun_test","presetType":"Input"},
      {"vendor":"VSkyLabs","aircraft":"510X-VLJ","system":"Annunciation","label":"x",
       "code":"vskylabs/510X-VLJ/annunciation/other\n","presetType":"Input","codeType":"Command"},
      {"vendor":"MGharib","aircraft":"HondaJet","system":"Engine","label":"junk",
       "code":"@ 20.46 / 50 + (>L:HA420_ThrottlePos_L,number)","presetType":"Input"}
    ]"#;

    const COMMANDS: &str = "sim/none/none\t\tDo nothing.\nsim/lights/landing_lights_on   Landing lights on.\n";

    const DATAREFS: &str = "2 1200 Thu Jan  1 00:00:00 2026\n\n\
        sim/cockpit2/switches/landing_lights_on\tint\ty\tboolean\tLanding lights\n\
        sim/cockpit2/annunciators/gear_warning\tint\tn\tboolean\tGear warning\n\
        sim/cockpit2/switches/panel_brightness_ratio\tfloat[4]\ty\tratio\tPanel brightness\n\
        sim/aircraft/view/acf_tailnum\tbyte[40]\ty\tstring\tTail number\n";

    fn catalog() -> Catalog {
        let mut c = Catalog::default();
        assert_eq!(c.add_hubhop(HUBHOP).unwrap(), 7, "the expression is dropped");
        c
    }

    #[test]
    fn hubhop_entries_are_grouped_and_merged() {
        let c = catalog();
        let e = c.get("sim/lights/landing_lights_on").unwrap();
        assert_eq!(e.groups.len(), 2, "same path in two aircraft is one entry");
        assert_eq!(e.description, "Turn landing lights on");
        assert_eq!(c.tree["Laminar Research · King Air C90"]["Avionics"], 1);
        assert_eq!(
            c.tree["vskylabs · 510X-VLJ"]["Annunciation"], 2,
            "spellings merged, path trimmed"
        );
        assert!(c.get("vskylabs/510X-VLJ/annunciation/other").is_some());
        assert_eq!(c.get("vskylabs/510X-VLJ/annunciation/annun_test").unwrap().kind, None);
        assert_eq!(
            c.get("sim/aircraft/autopilot/vvi_step_ft").unwrap().writable,
            Some(true)
        );
        assert_eq!(
            c.get("sim/cockpit2/annunciators/gear_warning").unwrap().writable,
            Some(false)
        );
    }

    #[test]
    fn xplane_lists_add_types_and_writability() {
        let mut c = catalog();
        assert_eq!(c.add_commands_txt(COMMANDS), 2);
        assert!(is_datarefs_txt(DATAREFS) && !is_datarefs_txt(COMMANDS));
        assert_eq!(c.add_datarefs_txt(DATAREFS), 4);
        let cmd = c.get("sim/lights/landing_lights_on").unwrap();
        assert_eq!(cmd.label, "Landing Lights On", "HubHop label kept");
        assert_eq!(cmd.groups.len(), 3);
        assert_eq!(c.get("sim/none/none").unwrap().description, "Do nothing.");
        let d = c.get("sim/cockpit2/switches/landing_lights_on").unwrap();
        assert_eq!((d.writable, d.data_type.as_str()), (Some(true), "int"));
        assert_eq!(d.description, "Landing lights [boolean]");
        assert_eq!(d.groups[0].system, "cockpit2/switches");
        assert_eq!(
            c.get("sim/cockpit2/switches/panel_brightness_ratio")
                .unwrap()
                .array_len(),
            Some(4)
        );
        assert_eq!(c.get("sim/aircraft/view/acf_tailnum").unwrap().array_len(), None);
        assert_eq!(c.tree[XPLANE_GROUP]["lights"], 1);
    }

    #[test]
    fn search_filters_and_ranks() {
        let mut c = catalog();
        c.add_datarefs_txt(DATAREFS);
        let paths = |q: &Query| c.search(q).iter().map(|e| e.path.clone()).collect::<Vec<_>>();
        let q = |text: &str| Query {
            text: text.into(),
            ..Query::default()
        };
        assert_eq!(
            paths(&q("landing light"))[0],
            "sim/lights/landing_lights_on",
            "label match first"
        );
        assert_eq!(
            paths(&Query {
                kind: Some(PathKind::Dataref),
                ..q("landing")
            }),
            ["sim/cockpit2/switches/landing_lights_on"]
        );
        // Read-only datarefs are left out when a value is to be set.
        let gear = Query {
            kind: Some(PathKind::Dataref),
            writable: true,
            ..q("gear")
        };
        assert!(paths(&gear).is_empty());
        let fd = Query {
            aircraft: vec!["Laminar Research · King Air C90".into()],
            ..q("")
        };
        assert_eq!(paths(&fd), ["laminar/c90/avionics/switch/fd"]);
        let lights = Query {
            aircraft: vec!["Laminar Research · Generic".into()],
            system: Some("Lights".into()),
            ..q("")
        };
        assert_eq!(paths(&lights), ["sim/lights/landing_lights_on"]);
        assert_eq!(
            paths(&q("sim/aircraft/autopilot/vvi"))[0],
            "sim/aircraft/autopilot/vvi_step_ft"
        );
        assert!(paths(&q("nothing like this")).is_empty());
    }

    #[test]
    fn aircraft_is_guessed_from_the_project_paths() {
        let c = catalog();
        assert_eq!(
            c.guess_aircraft(["laminar/c90/avionics/switch/fd", "sim/lights/landing_lights_on"]),
            Some("Laminar Research · King Air C90".into())
        );
        assert_eq!(c.guess_aircraft(["sim/aircraft/autopilot/vvi_step_ft"]), None);
    }

    #[test]
    fn lists_are_imported_and_loaded() {
        let dir = std::env::temp_dir().join(format!("mfx-lists-{}", crate::config::author::new_guid()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("from-windows.txt");
        std::fs::write(&src, DATAREFS).unwrap();
        let lists = dir.join("lists");
        assert_eq!(import(&lists, &src).unwrap(), (DATAREFS_FILE, 4));
        std::fs::write(&src, COMMANDS).unwrap();
        assert_eq!(import(&lists, &src).unwrap(), (COMMANDS_FILE, 2));
        std::fs::write(&src, "hello world\n").unwrap();
        assert!(import(&lists, &src).is_err());
        assert!(store_hubhop(&lists, "[]").is_err(), "an empty list isn't kept");
        assert_eq!(store_hubhop(&lists, HUBHOP).unwrap(), 7);
        let l = load(&lists).unwrap();
        let names: Vec<_> = l.sources.iter().map(|s| (s.name.as_str(), s.count)).collect();
        assert_eq!(names, [("HubHop", 7), (COMMANDS_FILE, 2), (DATAREFS_FILE, 4)]);
        assert_eq!(l.sources[0].date.len(), 10);
        assert!(l.catalog.get("sim/none/none").is_some());
        assert!(load(&dir.join("missing")).unwrap().catalog.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dates_are_civil() {
        let dir = std::env::temp_dir();
        let d = file_date(&dir);
        assert!(d.starts_with("20") && d.as_bytes()[4] == b'-', "{d}");
    }

    #[test]
    fn junk_is_rejected() {
        let mut c = Catalog::default();
        assert!(c.add_hubhop("{}").is_err());
        assert_eq!(c.add_commands_txt("not a path\n(>K:EVENT) x\n"), 0);
    }
}
