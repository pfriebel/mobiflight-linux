//! Everything the board GUI does, without any drawing: the selected board, the layout
//! being edited, background jobs (read, write, flash, ...), and the live I/O test.
//! Hardware access goes through [`Ops`] so this can be tested with a fake.

use crate::board::defs::{self, PortCandidate};
use crate::board::device::Kind;
use crate::board::edit::{self, NewKind, Problem};
use crate::board::flash::{self, FlashOpts, Release};
use crate::board::mfmc::{BoardConfig, ConfigDevice};
use crate::board::{bench, layout, Board, BoardApi, BoardEvent, BoardInfo};
use crate::config::InputKind;
use crate::xplane::{self, Lists, PathKind};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod assign;
mod picker;
pub use assign::{InputRow, InputView, ProjectDoc, ProjectReplace};
pub use picker::{ListsState, Picker, Scope, Suggestion, MAX_HITS};

/// Hardware and filesystem side effects, so the state can be tested without a board.
pub trait Ops: Send + Sync + 'static {
    fn discover(&self) -> Vec<PortCandidate>;
    fn read(&self, port: &str) -> Result<(BoardInfo, BoardConfig)>;
    fn write(&self, port: &str, cfg: &BoardConfig) -> Result<BoardInfo>;
    fn flash(&self, opts: &FlashOpts) -> Result<Option<BoardInfo>>;
    /// Downloads a MobiFlight Connector release's firmware.
    fn fetch_firmware(&self, release: &str) -> Result<PathBuf>;
    /// Releases already downloaded, newest first.
    fn downloaded_releases(&self) -> Vec<String>;
    /// Firmware version a downloaded release installs on boards of family `key`.
    fn release_firmware(&self, release: &str, key: &str) -> Option<String>;
    /// Releases available on GitHub, newest first.
    fn list_releases(&self) -> Result<Vec<Release>>;
    fn connect(&self, port: &PortCandidate) -> Result<(Arc<dyn BoardApi>, Receiver<BoardEvent>)>;
    /// The project file that was open last time, if remembered.
    fn last_project(&self) -> Option<PathBuf>;
    fn set_last_project(&self, path: &Path);
    /// The X-Plane command/dataref lists kept by mfx.
    fn load_lists(&self) -> Result<Lists>;
    /// Downloads HubHop's X-Plane presets, then loads all lists.
    fn fetch_hubhop(&self) -> Result<Lists>;
    /// Takes copies of X-Plane's Commands.txt / DataRefs.txt, then loads all lists.
    /// Returns a line per file imported.
    fn import_lists(&self, files: &[PathBuf]) -> Result<(Vec<String>, Lists)>;
    /// Aircraft group the picker last showed for a project file.
    fn project_aircraft(&self, project: &Path) -> Option<String>;
    fn set_project_aircraft(&self, project: &Path, aircraft: &str);
}

/// Where mfx remembers small settings (`$XDG_CONFIG_HOME/mfx` or `~/.config/mfx`).
fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("mfx"))
}

/// The real thing.
pub struct Hardware;

impl Ops for Hardware {
    fn discover(&self) -> Vec<PortCandidate> {
        defs::discover()
            .into_iter()
            .filter(|p| p.description.starts_with("USB"))
            .collect()
    }
    fn read(&self, port: &str) -> Result<(BoardInfo, BoardConfig)> {
        layout::read(port)
    }
    fn write(&self, port: &str, cfg: &BoardConfig) -> Result<BoardInfo> {
        layout::write(port, cfg)
    }
    fn flash(&self, opts: &FlashOpts) -> Result<Option<BoardInfo>> {
        flash::flash(opts)
    }
    fn fetch_firmware(&self, release: &str) -> Result<PathBuf> {
        let dir = flash::cache_dir().join(release);
        flash::fetch(release, &dir)?;
        Ok(dir)
    }
    fn downloaded_releases(&self) -> Vec<String> {
        flash::downloaded_releases()
    }
    fn release_firmware(&self, release: &str, key: &str) -> Option<String> {
        flash::release_firmware_version(&flash::release_dir(release), key)
    }
    fn list_releases(&self) -> Result<Vec<Release>> {
        flash::list_releases()
    }
    fn connect(&self, port: &PortCandidate) -> Result<(Arc<dyn BoardApi>, Receiver<BoardEvent>)> {
        let (tx, rx) = channel();
        let b: Arc<dyn BoardApi> = Board::connect(&port.port, port.board.as_ref(), 0, tx)?;
        Ok((b, rx))
    }
    fn last_project(&self) -> Option<PathBuf> {
        let text = std::fs::read_to_string(config_dir()?.join("last-project")).ok()?;
        Some(PathBuf::from(text.trim())).filter(|p| p.is_file())
    }
    fn set_last_project(&self, path: &Path) {
        if let Some(dir) = config_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("last-project"), path.to_string_lossy().as_bytes());
        }
    }
    fn load_lists(&self) -> Result<Lists> {
        xplane::load(&xplane::lists_dir())
    }
    fn fetch_hubhop(&self) -> Result<Lists> {
        let out = std::process::Command::new("curl")
            .args(["-fsSL", "-A", "mfx", xplane::HUBHOP_URL])
            .output()
            .context("cannot run curl")?;
        if !out.status.success() {
            bail!("download failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let dir = xplane::lists_dir();
        xplane::store_hubhop(&dir, &String::from_utf8_lossy(&out.stdout))?;
        xplane::load(&dir)
    }
    fn import_lists(&self, files: &[PathBuf]) -> Result<(Vec<String>, Lists)> {
        let dir = xplane::lists_dir();
        let mut msgs = vec![];
        for f in files {
            let (name, n) = xplane::import(&dir, f)?;
            msgs.push(format!("imported {name}: {n} paths"));
        }
        Ok((msgs, xplane::load(&dir)?))
    }
    fn project_aircraft(&self, project: &Path) -> Option<String> {
        let text = std::fs::read_to_string(config_dir()?.join("project-aircraft.json")).ok()?;
        let map: BTreeMap<String, String> = serde_json::from_str(&text).ok()?;
        map.get(&*project.to_string_lossy()).cloned()
    }
    fn set_project_aircraft(&self, project: &Path, aircraft: &str) {
        let Some(dir) = config_dir() else { return };
        let file = dir.join("project-aircraft.json");
        let mut map: BTreeMap<String, String> = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        map.insert(project.to_string_lossy().into_owned(), aircraft.to_string());
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string_pretty(&map) {
            let _ = std::fs::write(file, text);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// Pick a board and edit its layout.
    Setup,
    /// What the board's buttons do in X-Plane (saved in the MobiFlight project).
    Inputs,
    /// Live test of the board's LEDs and displays.
    Outputs,
}

/// What we know about the board behind a port.
#[derive(Debug, Clone)]
pub enum PortState {
    Unknown,
    Board(BoardInfo),
    /// The port didn't answer as a MobiFlight board.
    Failed(String),
}

/// The layout being edited.
#[derive(Debug, Clone)]
pub struct Doc {
    pub cfg: BoardConfig,
    /// Definition for `cfg.module_type`, for pin lists and limits.
    pub def: Option<defs::Board>,
    /// State when last loaded or saved, to tell whether there are unsaved changes.
    pub baseline: BoardConfig,
    /// The `.mfmc` file it was loaded from or saved to.
    pub file: Option<PathBuf>,
    /// Port and layout of the board it was read from or written to.
    pub board: Option<(String, BoardConfig)>,
}

impl Doc {
    pub fn new(cfg: BoardConfig) -> Doc {
        Doc {
            def: defs::by_mobiflight_type(&cfg.module_type),
            baseline: cfg.clone(),
            cfg,
            file: None,
            board: None,
        }
    }

    /// Changed since it was loaded, read or saved.
    pub fn dirty(&self) -> bool {
        self.cfg != self.baseline
    }

    /// Changed compared to what is stored on the board it came from.
    pub fn differs_from_board(&self) -> bool {
        self.board
            .as_ref()
            .is_some_and(|(_, b)| b.devices != self.cfg.devices || b.module_name != self.cfg.module_name)
    }

    pub fn problems(&self) -> Vec<Problem> {
        edit::check(&self.cfg, self.def.as_ref())
    }
}

/// Things that replace the layout being edited (asked about first when it has unsaved changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replace {
    ReadBoard(String),
    OpenFile(PathBuf),
    /// New empty layout for a board family (`nano`, ...).
    New(String),
}

/// A question the UI must show before going on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    Discard(Replace),
    Write(String),
    /// Install firmware on a port; `reset` installs the wipe firmware instead of MobiFlight.
    Flash {
        port: String,
        reset: bool,
    },
    /// The project has unsaved changes and would be replaced.
    DiscardProject(ProjectReplace),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub struct FlashForm {
    /// Firmware family: nano, uno or mega.
    pub key: String,
    /// MobiFlight Connector version to take the firmware from; should match the Windows install.
    pub release: String,
}

/// Live connection for the I/O test.
pub struct Live {
    pub port: String,
    pub board: Arc<dyn BoardApi>,
    rx: Receiver<BoardEvent>,
    /// Newest last.
    pub events: VecDeque<String>,
    /// When each input device last sent something.
    pub activity: BTreeMap<String, Instant>,
    /// Outputs and displays currently switched on by the test.
    pub lit: BTreeSet<String>,
    /// Brightness last sent to each 7-segment display.
    pub brightness: BTreeMap<String, i32>,
    /// Latest events of each input device, newest last.
    pub recent: BTreeMap<String, VecDeque<String>>,
}

/// Whether the selected control can be tested on the board right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceTest {
    /// Not possible; says why.
    Unavailable(String),
    /// Possible once connected to the board.
    NotConnected,
    /// Connected; the control as the board reports it.
    Ready { name: String, kind: Kind },
}

const MAX_RECENT: usize = 5;

const MAX_EVENTS: usize = 200;

enum Done {
    Read(String, Result<(BoardInfo, BoardConfig)>),
    /// A plugged-in board was checked in the background; the number is the attempt.
    Identified(String, u32, Result<(BoardInfo, BoardConfig)>),
    Written(String, Result<BoardInfo>),
    Flashed(String, bool, Result<Option<BoardInfo>>),
    Fetched(String, Result<PathBuf>),
    Releases(Result<Vec<Release>>),
    Connected(String, Result<(Arc<dyn BoardApi>, Receiver<BoardEvent>)>),
    /// X-Plane lists loaded (after a download or import), with lines to log.
    Lists(Result<Lists>, Vec<String>),
}

pub struct App {
    ops: Arc<dyn Ops>,
    waker: Arc<dyn Fn() + Send + Sync>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pub page: Page,
    /// The firmware window is open.
    pub firmware_open: bool,
    pub ports: Vec<PortCandidate>,
    pub port_state: BTreeMap<String, PortState>,
    pub port: Option<String>,
    pub doc: Option<Doc>,
    /// Selected device index in `doc`.
    pub device: Option<usize>,
    /// Description of the running background job.
    pub busy: Option<String>,
    pub log: Vec<(Level, String)>,
    pub confirm: Option<Confirm>,
    pub live: Option<Live>,
    pub flash: FlashForm,
    /// Downloaded MobiFlight releases, newest first.
    pub downloaded: Vec<String>,
    /// Releases on GitHub, once looked up.
    pub github: Option<Vec<Release>>,
    /// The MobiFlight project the Inputs page assigns to.
    pub project: Option<ProjectDoc>,
    /// Control selected on the Inputs page (device name).
    pub input: Option<String>,
    /// Firmware version per (release, board family), read from the downloaded release.
    firmware_versions: BTreeMap<(String, String), Option<String>>,
    last_scan: Option<Instant>,
    /// A job closed the live connection; reopen it when the jobs are done.
    resume_live: bool,
    /// Plugged-in boards waiting to be identified: when to try, and the attempt number.
    identify: BTreeMap<String, (Instant, u32)>,
    /// Time a freshly plugged board gets to boot (and udev to set permissions) before it is read.
    pub identify_delay: Duration,
    /// Selected control while it was testable, to notice an edit that makes it untestable.
    testable: Option<usize>,
    /// Project items riding along with the control whose name is being typed:
    /// (device index, its current name, item GUIDs).
    pub(super) renaming: Option<(usize, String, Vec<String>)>,
    /// X-Plane commands and datarefs to pick from.
    pub lists: ListsState,
    pub picker: Option<Picker>,
    /// Last suggestions: text, kind, result.
    suggest_cache: Option<(String, PathKind, Vec<Suggestion>)>,
}

/// Background identification attempts per plugged-in board before it counts as not MobiFlight.
const IDENTIFY_ATTEMPTS: u32 = 3;

impl App {
    /// `waker` is called from background threads when a job finishes (request a repaint).
    pub fn new(ops: Arc<dyn Ops>, waker: Arc<dyn Fn() + Send + Sync>) -> App {
        let (tx, rx) = channel();
        let mut app = App {
            ops,
            waker,
            tx,
            rx,
            page: Page::Setup,
            firmware_open: false,
            ports: vec![],
            port_state: BTreeMap::new(),
            port: None,
            doc: None,
            device: None,
            busy: None,
            log: vec![],
            confirm: None,
            live: None,
            flash: FlashForm {
                key: "nano".into(),
                release: String::new(),
            },
            downloaded: vec![],
            github: None,
            project: None,
            input: None,
            firmware_versions: BTreeMap::new(),
            last_scan: None,
            resume_live: false,
            identify: BTreeMap::new(),
            identify_delay: Duration::from_millis(1500),
            testable: None,
            renaming: None,
            lists: ListsState::NotLoaded,
            picker: None,
            suggest_cache: None,
        };
        app.downloaded = app.ops.downloaded_releases();
        // The newest download is most likely the version used on Windows.
        app.flash.release = app
            .downloaded
            .first()
            .cloned()
            .unwrap_or_else(|| flash::DEFAULT_RELEASE.to_string());
        if let Some(p) = app.ops.last_project() {
            app.do_replace_project(ProjectReplace::Open(p));
        }
        app.scan();
        if let Some(p) = app.ports.iter().find(|p| p.board.is_some()).map(|p| p.port.clone()) {
            app.select_port(&p);
        }
        app
    }

    pub fn info(&mut self, msg: impl Into<String>) {
        self.log.push((Level::Info, msg.into()));
    }

    pub fn error(&mut self, msg: impl Into<String>) {
        self.log.push((Level::Error, msg.into()));
    }

    /// Called every frame: picks up finished jobs, live events and plugged/unplugged boards.
    pub fn tick(&mut self) {
        while let Ok(done) = self.rx.try_recv() {
            self.finish(done);
        }
        self.poll_live();
        if self.busy.is_none() && self.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.scan();
        }
        self.identify_next();
        self.drop_stale_test();
    }

    /// Editing the control under test so it no longer matches the board ends the test
    /// connection; it comes back after the next write. Selecting another control doesn't.
    fn drop_stale_test(&mut self) {
        let test = self.device_test();
        if matches!(test, Some(DeviceTest::Ready { .. })) {
            self.testable = self.device;
            return;
        }
        let edited = self.testable.is_some() && self.testable == self.device;
        self.testable = None;
        if edited && self.live.is_some() && matches!(test, Some(DeviceTest::Unavailable(_))) {
            if let Some(l) = self.live.take() {
                self.resume_live = true;
                self.info(format!(
                    "disconnected from {}: the control changed; write to board to test again",
                    l.port
                ));
            }
        }
    }

    /// Reads the next plugged-in board that is due, without touching the layout being edited.
    fn identify_next(&mut self) {
        if self.busy.is_some() || self.confirm.is_some() {
            return;
        }
        let now = Instant::now();
        let Some((port, attempt)) = self
            .identify
            .iter()
            .find(|(_, (at, _))| *at <= now)
            .map(|(p, (_, n))| (p.clone(), *n))
        else {
            return;
        };
        self.identify.remove(&port);
        // Checking another board doesn't need to interrupt the live test.
        let keep_live = self.live.as_ref().is_some_and(|l| l.port != port);
        let p = port.clone();
        self.run_job(format!("Checking {port}…"), keep_live, move |ops| {
            Done::Identified(p.clone(), attempt, ops.read(&p))
        });
    }

    /// Waits for the running job to finish and handles it (for tests).
    pub fn wait(&mut self) {
        if self.busy.is_some() {
            if let Ok(done) = self.rx.recv_timeout(Duration::from_secs(10)) {
                self.finish(done);
            }
        }
    }

    pub fn scan(&mut self) {
        self.last_scan = Some(Instant::now());
        let ports = self.ops.discover();
        for p in &ports {
            if !self.ports.iter().any(|o| o.port == p.port) {
                self.port_state.insert(p.port.clone(), PortState::Unknown);
                // Only known board USB ids are probed unasked; other serial devices are left alone.
                if p.board.is_some() {
                    let at = Instant::now() + self.identify_delay;
                    self.identify.insert(p.port.clone(), (at, 1));
                }
            }
        }
        // A replugged board may be a different one.
        self.port_state.retain(|k, _| ports.iter().any(|p| &p.port == k));
        self.identify.retain(|k, _| ports.iter().any(|p| &p.port == k));
        self.ports = ports;
    }

    pub fn selected(&self) -> Option<&PortCandidate> {
        let port = self.port.as_ref()?;
        self.ports.iter().find(|p| &p.port == port)
    }

    /// Identity of the selected board, if it answered as a MobiFlight board.
    pub fn selected_info(&self) -> Option<&BoardInfo> {
        match self.port_state.get(self.port.as_ref()?)? {
            PortState::Board(i) => Some(i),
            _ => None,
        }
    }

    pub fn select_port(&mut self, port: &str) {
        self.port = Some(port.to_string());
        if matches!(self.port_state.get(port), Some(PortState::Failed(_))) && self.live.is_none() {
            // It may have been read while still booting: try again now.
            self.identify
                .insert(port.to_string(), (Instant::now(), IDENTIFY_ATTEMPTS));
        }
        let unread = matches!(self.port_state.get(port), None | Some(PortState::Unknown));
        let has_doc_for_it = self
            .doc
            .as_ref()
            .is_some_and(|d| d.board.as_ref().is_some_and(|(p, _)| p == port));
        if unread && !has_doc_for_it {
            self.replace(Replace::ReadBoard(port.to_string()));
        }
        self.update_flash_default();
    }

    fn update_flash_default(&mut self) {
        let key = self
            .selected_info()
            .and_then(|i| defs::by_mobiflight_type(&i.kind))
            .or_else(|| {
                self.selected()
                    .and_then(|p| p.board.clone())
                    .filter(|b| b.avr_dude_settings.is_some())
            })
            .map(|b| b.key().to_string());
        if let Some(k) = key {
            self.flash.key = k;
        }
    }

    /// Replaces the layout being edited, asking first when it has unsaved changes.
    pub fn replace(&mut self, what: Replace) {
        if self.doc.as_ref().is_some_and(Doc::dirty) {
            self.confirm = Some(Confirm::Discard(what));
        } else {
            self.do_replace(what);
        }
    }

    fn do_replace(&mut self, what: Replace) {
        match what {
            Replace::ReadBoard(port) => {
                let p = port.clone();
                self.run(format!("Reading {port}…"), move |ops| {
                    Done::Read(p.clone(), ops.read(&p))
                });
            }
            Replace::OpenFile(path) => match BoardConfig::load(&path) {
                Ok(cfg) => {
                    let mut doc = Doc::new(cfg);
                    doc.file = Some(path.clone());
                    self.set_doc(doc);
                    self.info(format!("opened {}", path.display()));
                }
                Err(e) => self.error(format!("{e:#}")),
            },
            Replace::New(key) => match defs::by_key(&key) {
                Some(b) => {
                    let name = self
                        .selected_info()
                        .map(|i| i.name.clone())
                        .unwrap_or_else(|| "New board".into());
                    self.set_doc(Doc::new(edit::empty_layout(&b, &name)));
                }
                None => self.error(format!("unknown board type {key}")),
            },
        }
    }

    fn set_doc(&mut self, doc: Doc) {
        self.doc = Some(doc);
        self.device = None;
        self.page = Page::Setup;
    }

    /// The user answered the open question.
    pub fn answer(&mut self, yes: bool) {
        let Some(c) = self.confirm.take() else { return };
        if !yes {
            return;
        }
        match c {
            Confirm::Discard(what) => self.do_replace(what),
            Confirm::Write(port) => self.do_write(port),
            Confirm::Flash { port, reset } => self.do_flash(port, reset),
            Confirm::DiscardProject(what) => self.do_replace_project(what),
        }
    }

    fn run(&mut self, label: String, job: impl FnOnce(&dyn Ops) -> Done + Send + 'static) {
        self.run_job(label, false, job);
    }

    /// `keep_live`: the job uses a different port, so the live test can stay connected.
    fn run_job(&mut self, label: String, keep_live: bool, job: impl FnOnce(&dyn Ops) -> Done + Send + 'static) {
        if let Some(b) = &self.busy {
            self.error(format!("wait for “{b}” to finish"));
            return;
        }
        // Each job opens the port itself, so the live test must let go of it first.
        let settle = !keep_live && self.live.take().is_some();
        self.resume_live |= settle;
        self.busy = Some(label);
        let (ops, tx, waker) = (self.ops.clone(), self.tx.clone(), self.waker.clone());
        std::thread::spawn(move || {
            if settle {
                std::thread::sleep(Duration::from_millis(300));
            }
            let _ = tx.send(job(&*ops));
            waker();
        });
    }

    fn finish(&mut self, done: Done) {
        self.busy = None;
        self.handle(done);
        // Follow-up jobs (a read after flashing) run first; then the test connection comes back.
        if self.resume_live && self.busy.is_none() && self.confirm.is_none() && self.live.is_none() {
            self.resume_live = false;
            self.connect_live();
        }
    }

    fn handle(&mut self, done: Done) {
        match done {
            Done::Read(port, Ok((info, cfg))) => {
                self.identify.remove(&port);
                self.info(format!(
                    "read {} '{}' (fw {}) on {port}: {} devices",
                    info.kind,
                    info.name,
                    info.version,
                    cfg.devices.len()
                ));
                self.port_state.insert(port.clone(), PortState::Board(info));
                let mut doc = Doc::new(cfg.clone());
                doc.board = Some((port, cfg));
                self.set_doc(doc);
                self.update_flash_default();
            }
            Done::Identified(port, attempt, result) => self.identified(port, attempt, result),
            Done::Lists(r, msgs) => self.lists_done(r, msgs),
            Done::Read(port, Err(e)) => {
                let msg = format!("{e:#}");
                self.error(msg.clone());
                self.port_state.insert(port, PortState::Failed(msg));
            }
            Done::Written(port, Ok(info)) => {
                self.info(format!("written and verified on '{}' ({port})", info.name));
                self.port_state.insert(port.clone(), PortState::Board(info));
                if let Some(d) = &mut self.doc {
                    d.board = Some((port, d.cfg.clone()));
                    if d.file.is_none() {
                        d.baseline = d.cfg.clone();
                    }
                }
            }
            Done::Written(_, Err(e)) => self.error(format!("write failed: {e:#}")),
            Done::Flashed(port, reset, Ok(info)) => match info {
                Some(info) => {
                    self.info(format!(
                        "flashed {port}: {} '{}' fw {}",
                        info.kind, info.name, info.version
                    ));
                    self.port_state.insert(port.clone(), PortState::Unknown);
                    if self.port.as_deref() == Some(port.as_str()) {
                        self.replace(Replace::ReadBoard(port));
                    }
                }
                None => {
                    let what = if reset { "reset firmware" } else { "firmware" };
                    self.info(format!("{what} installed on {port}; the board is now blank"));
                    self.port_state.insert(
                        port,
                        PortState::Failed("reset firmware installed: no MobiFlight firmware".into()),
                    );
                }
            },
            Done::Flashed(_, _, Err(e)) => self.error(format!("flash failed: {e:#}")),
            Done::Fetched(release, Ok(_)) => {
                self.downloaded = self.ops.downloaded_releases();
                self.firmware_versions.clear();
                let fw = self
                    .target_firmware()
                    .map_or(String::new(), |v| format!(": firmware {v}"));
                self.info(format!("MobiFlight {release} downloaded{fw}"));
            }
            Done::Fetched(release, Err(e)) => self.error(format!("download of MobiFlight {release} failed: {e:#}")),
            Done::Releases(Ok(list)) => {
                self.info(format!("found {} MobiFlight releases on GitHub", list.len()));
                self.github = Some(list);
            }
            Done::Releases(Err(e)) => self.error(format!("{e:#}")),
            Done::Connected(port, Ok((board, rx))) => {
                let i = board.info();
                self.info(format!("connected to '{}' on {port} for testing", i.name));
                self.port_state.insert(port.clone(), PortState::Board(i.clone()));
                self.live = Some(Live {
                    port,
                    board,
                    rx,
                    events: VecDeque::new(),
                    activity: BTreeMap::new(),
                    lit: BTreeSet::new(),
                    brightness: BTreeMap::new(),
                    recent: BTreeMap::new(),
                });
            }
            Done::Connected(port, Err(e)) => {
                self.error(format!("{e:#}"));
                self.port_state.insert(port, PortState::Failed(format!("{e:#}")));
            }
        }
    }

    fn identified(&mut self, port: String, attempt: u32, result: Result<(BoardInfo, BoardConfig)>) {
        if !self.ports.iter().any(|p| p.port == port) {
            return; // unplugged again meanwhile
        }
        match result {
            Ok((info, cfg)) => {
                self.info(format!(
                    "found {} '{}' (fw {}) on {port}",
                    info.kind, info.name, info.version
                ));
                self.port_state.insert(port.clone(), PortState::Board(info));
                match &mut self.doc {
                    // Nothing being edited: show this board's layout, as at start-up.
                    None if self.port.as_ref().is_none_or(|p| *p == port) => {
                        self.port = Some(port.clone());
                        let mut doc = Doc::new(cfg.clone());
                        doc.board = Some((port, cfg));
                        self.set_doc(doc);
                    }
                    // The edited layout came from this port: refresh what the board has stored,
                    // so "not written yet" and the control test stay truthful.
                    Some(d) if d.board.as_ref().is_some_and(|(p, _)| *p == port) => d.board = Some((port, cfg)),
                    _ => {}
                }
                self.update_flash_default();
            }
            Err(_) if attempt < IDENTIFY_ATTEMPTS => {
                let at = Instant::now() + self.identify_delay;
                self.identify.insert(port, (at, attempt + 1));
            }
            Err(e) => {
                let msg = format!("{e:#}");
                self.error(format!("{port}: {msg}"));
                self.port_state.insert(port, PortState::Failed(msg));
            }
        }
    }

    // ---- layout editing ----

    pub fn add_device(&mut self, kind: NewKind) {
        let Some(d) = &mut self.doc else { return };
        let dev = edit::new_device(&d.cfg, d.def.as_ref(), kind);
        d.cfg.devices.push(dev);
        self.device = Some(d.cfg.devices.len() - 1);
    }

    pub fn remove_device(&mut self, i: usize) {
        let Some(d) = &mut self.doc else { return };
        if i < d.cfg.devices.len() {
            d.cfg.devices.remove(i);
            self.device = (!d.cfg.devices.is_empty()).then(|| i.min(d.cfg.devices.len() - 1));
        }
    }

    /// Exchanges an encoder's left and right pins (it counts the wrong way otherwise).
    pub fn swap_encoder_pins(&mut self, i: usize) {
        let Some(d) = &mut self.doc else { return };
        if let Some(ConfigDevice::Encoder {
            pin_left, pin_right, ..
        }) = d.cfg.devices.get_mut(i)
        {
            std::mem::swap(pin_left, pin_right);
        }
    }

    /// Moves a device up (`-1`) or down (`1`) in the list.
    pub fn move_device(&mut self, i: usize, delta: isize) {
        let Some(d) = &mut self.doc else { return };
        let j = i as isize + delta;
        if i < d.cfg.devices.len() && (0..d.cfg.devices.len() as isize).contains(&j) {
            d.cfg.devices.swap(i, j as usize);
            self.device = Some(j as usize);
        }
    }

    pub fn save(&mut self, path: &Path) {
        let Some(d) = &mut self.doc else { return };
        match d.cfg.save(path) {
            Ok(()) => {
                d.file = Some(path.to_path_buf());
                d.baseline = d.cfg.clone();
                self.info(format!("saved {}", path.display()));
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// Why the layout can't be written to the selected board right now, if it can't.
    pub fn write_blocker(&self) -> Option<String> {
        let d = self.doc.as_ref()?;
        let Some(info) = self.selected_info() else {
            return Some("select a board running MobiFlight firmware".into());
        };
        if !d.cfg.module_type.is_empty() && d.cfg.module_type != info.kind {
            return Some(format!(
                "this layout is for a {}, the board is a {}",
                d.cfg.module_type, info.kind
            ));
        }
        let n = d.problems().len();
        (n > 0).then(|| format!("fix the {n} problem(s) first"))
    }

    pub fn request_write(&mut self) {
        match (self.write_blocker(), self.port.clone()) {
            (None, Some(p)) => self.confirm = Some(Confirm::Write(p)),
            (Some(why), _) => self.error(why),
            _ => {}
        }
    }

    fn do_write(&mut self, port: String) {
        let Some(d) = &self.doc else { return };
        let cfg = d.cfg.clone();
        self.run(format!("Writing layout to {port}…"), move |ops| {
            Done::Written(port.clone(), ops.write(&port, &cfg))
        });
    }

    // ---- firmware ----

    /// Options for installing MobiFlight, or the reset (wipe) firmware when `reset`.
    pub fn flash_opts(&self, reset: bool) -> Option<FlashOpts> {
        Some(FlashOpts {
            port: self.port.clone()?,
            key: self.flash.key.clone(),
            release: Some(self.release().to_string()),
            reset,
            ..Default::default()
        })
    }

    /// avrdude command lines that flashing would run, or why it can't.
    pub fn flash_plan(&self, reset: bool) -> Result<Vec<String>> {
        flash::describe(&self.flash_opts(reset).ok_or_else(|| anyhow!("select a board first"))?)
    }

    pub fn request_flash(&mut self, reset: bool) {
        match (self.flash_plan(reset), self.port.clone()) {
            (Ok(_), Some(port)) => self.confirm = Some(Confirm::Flash { port, reset }),
            (Err(e), _) => self.error(format!("{e:#}")),
            _ => {}
        }
    }

    fn do_flash(&mut self, port: String, reset: bool) {
        let Some(opts) = self.flash_opts(reset) else { return };
        self.run(format!("Flashing {port} (don't unplug it)…"), move |ops| {
            Done::Flashed(port.clone(), reset, ops.flash(&opts))
        });
    }

    /// The selected MobiFlight release, trimmed.
    pub fn release(&self) -> &str {
        self.flash.release.trim()
    }

    pub fn release_downloaded(&self) -> bool {
        self.downloaded.iter().any(|r| r == self.release())
    }

    /// Firmware version the selected release installs on the selected board type, once downloaded.
    pub fn target_firmware(&mut self) -> Option<String> {
        if !self.release_downloaded() {
            return None;
        }
        let k = (self.release().to_string(), self.flash.key.clone());
        if let Some(v) = self.firmware_versions.get(&k) {
            return v.clone();
        }
        let v = self.ops.release_firmware(&k.0, &k.1);
        self.firmware_versions.insert(k, v.clone());
        v
    }

    pub fn fetch_firmware(&mut self) {
        let release = self.release().to_string();
        if release.is_empty() {
            self.error("enter the MobiFlight version first");
            return;
        }
        self.run(format!("Downloading MobiFlight {release}…"), move |ops| {
            let r = ops.fetch_firmware(&release);
            Done::Fetched(release.clone(), r)
        });
    }

    pub fn load_releases(&mut self) {
        self.run("Looking up MobiFlight releases…".into(), |ops| {
            Done::Releases(ops.list_releases())
        });
    }

    // ---- live test ----

    pub fn connect_live(&mut self) {
        let Some(p) = self.selected().cloned() else { return };
        self.run(format!("Connecting to {}…", p.port), move |ops| {
            Done::Connected(p.port.clone(), ops.connect(&p))
        });
    }

    pub fn disconnect_live(&mut self) {
        self.resume_live = false;
        if let Some(l) = self.live.take() {
            self.info(format!("disconnected from {}", l.port));
        }
    }

    fn poll_live(&mut self) {
        let Some(live) = &mut self.live else { return };
        let mut gone = false;
        while let Ok(ev) = live.rx.try_recv() {
            let line = match &ev {
                BoardEvent::Button { key, event, .. } | BoardEvent::Encoder { key, event, .. } => {
                    let kind = if matches!(ev, BoardEvent::Button { .. }) {
                        InputKind::Button
                    } else {
                        InputKind::Encoder
                    };
                    let device = key.split(':').next().unwrap_or(key).to_string();
                    let name = bench::event_name(kind, *event).unwrap_or("?");
                    let recent = live.recent.entry(device.clone()).or_default();
                    recent.push_back(name.to_string());
                    if recent.len() > MAX_RECENT {
                        recent.pop_front();
                    }
                    live.activity.insert(device, Instant::now());
                    format!("{key}  {name}")
                }
                BoardEvent::Debug { text, .. } => format!("debug: {text}"),
                BoardEvent::Disconnected { .. } => {
                    gone = true;
                    "board disconnected".into()
                }
            };
            live.events.push_back(line);
            if live.events.len() > MAX_EVENTS {
                live.events.pop_front();
            }
        }
        if gone {
            let port = live.port.clone();
            self.live = None;
            self.error(format!("{port} disconnected"));
            // If it was only replugged, the port may never leave the list: check it again.
            self.port_state.insert(port.clone(), PortState::Unknown);
            self.identify.insert(port, (Instant::now() + self.identify_delay, 1));
        }
    }

    /// Whether the selected control can be tested: it must be stored on the selected board
    /// exactly as it is in the editor.
    pub fn device_test(&self) -> Option<DeviceTest> {
        let doc = self.doc.as_ref()?;
        let dev = doc.cfg.devices.get(self.device?)?;
        let un = |why: &str| Some(DeviceTest::Unavailable(why.into()));
        if NewKind::of(dev).is_none() {
            return un("mfx can't test this control type.");
        }
        let (port, stored) = match &doc.board {
            Some((port, cfg)) if self.port.as_ref() == Some(port) => (port, cfg),
            _ => return un("Read this board, or write the layout to it, to test controls."),
        };
        if !stored.devices.contains(dev) {
            return un("Write to board first: the board doesn't have this control as shown.");
        }
        let Some(live) = self.live.as_ref().filter(|l| l.port == *port) else {
            return Some(DeviceTest::NotConnected);
        };
        match live.board.info().devices.iter().find(|d| d.name == dev.name()) {
            Some(d) => Some(DeviceTest::Ready {
                name: d.name.clone(),
                kind: d.kind,
            }),
            None => un("The connected board doesn't report this control. Reconnect to refresh."),
        }
    }

    /// Switches an output or 7-segment display on (test pattern) or off.
    pub fn toggle_lit(&mut self, kind: Kind, name: &str) {
        let Some(live) = &mut self.live else { return };
        let on = !live.lit.contains(name);
        let result = match kind {
            Kind::Output => live.board.set_output(name, if on { 255 } else { 0 }),
            Kind::LedSegment => {
                let modules = live
                    .board
                    .info()
                    .devices
                    .iter()
                    .find(|d| d.kind == Kind::LedSegment && d.name == name)
                    .and_then(|d| d.pins.last().copied())
                    .unwrap_or(1)
                    .clamp(1, 8);
                let text = if on { "88888888" } else { "        " };
                (0..modules).try_for_each(|m| live.board.set_display(name, m, text, if on { 0xff } else { 0 }, 0xff))
            }
            _ => Ok(()),
        };
        match result {
            Ok(()) if on => {
                live.lit.insert(name.to_string());
            }
            Ok(()) => {
                live.lit.remove(name);
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    pub fn set_brightness(&mut self, name: &str, value: i32) {
        let Some(live) = &mut self.live else { return };
        live.brightness.insert(name.to_string(), value);
        let modules = live
            .board
            .info()
            .devices
            .iter()
            .find(|d| d.kind == Kind::LedSegment && d.name == name)
            .and_then(|d| d.pins.last().copied())
            .unwrap_or(1)
            .clamp(1, 8);
        if let Err(e) = (0..modules).try_for_each(|m| live.board.set_brightness(name, m, value)) {
            self.error(format!("{e:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::board::device::parse_config;
    use std::sync::Mutex;

    const WIRE: &str =
        "16.0.2.3.4.1.1.LedModule:8.6.5.0.Encoder:8.8.7.0.Encoder 1:1.9.xrf:16.0.10.11.12.1.1.VOR2:8.15.16.0.encVOR2:";

    fn info() -> BoardInfo {
        BoardInfo {
            port: "/dev/ttyUSB0".into(),
            kind: "MobiFlight Nano".into(),
            name: "adf".into(),
            serial: "SN-1".into(),
            version: "3.1.4".into(),
            devices: parse_config(WIRE),
            raw_config: WIRE.into(),
        }
    }

    struct FakeBoard {
        info: BoardInfo,
        sent: Arc<Mutex<Vec<String>>>,
    }

    impl BoardApi for FakeBoard {
        fn info(&self) -> &BoardInfo {
            &self.info
        }
        fn set_output(&self, n: &str, v: i32) -> Result<()> {
            self.sent.lock().unwrap().push(format!("out {n}={v}"));
            Ok(())
        }
        fn set_display(&self, n: &str, s: u32, v: &str, _: u8, _: u8) -> Result<()> {
            self.sent.lock().unwrap().push(format!("seg {n}/{s} '{v}'"));
            Ok(())
        }
        fn set_brightness(&self, n: &str, s: u32, v: i32) -> Result<()> {
            self.sent.lock().unwrap().push(format!("bri {n}/{s}={v}"));
            Ok(())
        }
        fn set_lcd(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Fake {
        stored: Mutex<Option<BoardConfig>>,
        sent: Arc<Mutex<Vec<String>>>,
        events: Mutex<Option<Sender<BoardEvent>>>,
        downloaded: Mutex<Vec<String>>,
        unplugged: Mutex<bool>,
        /// The next this many reads fail (a board still booting).
        fail_reads: Mutex<u32>,
        last_project: Mutex<Option<PathBuf>>,
        /// The HubHop list has been "downloaded".
        hubhop: Mutex<bool>,
        aircraft: Mutex<BTreeMap<PathBuf, String>>,
    }

    impl Ops for Fake {
        fn discover(&self) -> Vec<PortCandidate> {
            if *self.unplugged.lock().unwrap() {
                return vec![];
            }
            vec![PortCandidate {
                port: "/dev/ttyUSB0".into(),
                description: "USB 0403:6001".into(),
                board: defs::match_usb(0x0403, 0x6001),
            }]
        }
        fn read(&self, _: &str) -> Result<(BoardInfo, BoardConfig)> {
            let mut fail = self.fail_reads.lock().unwrap();
            if *fail > 0 {
                *fail -= 1;
                return Err(anyhow!("no answer"));
            }
            let cfg = self.stored.lock().unwrap().clone();
            let cfg = cfg.unwrap_or_else(|| BoardConfig::from_wire("MobiFlight Nano", "adf", WIRE).unwrap());
            Ok((info(), cfg))
        }
        fn write(&self, _: &str, cfg: &BoardConfig) -> Result<BoardInfo> {
            *self.stored.lock().unwrap() = Some(cfg.clone());
            Ok(BoardInfo {
                name: cfg.module_name.clone(),
                ..info()
            })
        }
        fn flash(&self, o: &FlashOpts) -> Result<Option<BoardInfo>> {
            // Like flash::flash: the reset firmware has nothing to read back.
            Ok((!o.reset).then(info))
        }
        fn fetch_firmware(&self, release: &str) -> Result<PathBuf> {
            self.downloaded.lock().unwrap().push(release.to_string());
            Ok(PathBuf::from("/tmp"))
        }
        fn downloaded_releases(&self) -> Vec<String> {
            let mut v = self.downloaded.lock().unwrap().clone();
            flash::sort_releases(&mut v);
            v
        }
        fn release_firmware(&self, release: &str, _: &str) -> Option<String> {
            Some(if release == "11.3.1" { "3.1.4" } else { "3.2.0" }.into())
        }
        fn list_releases(&self) -> Result<Vec<Release>> {
            Ok(vec![Release {
                version: "11.4.0".into(),
                prerelease: false,
                date: "2026-12-01".into(),
            }])
        }
        fn connect(&self, _: &PortCandidate) -> Result<(Arc<dyn BoardApi>, Receiver<BoardEvent>)> {
            let (tx, rx) = channel();
            *self.events.lock().unwrap() = Some(tx);
            let b = FakeBoard {
                info: info(),
                sent: self.sent.clone(),
            };
            Ok((Arc::new(b), rx))
        }
        fn last_project(&self) -> Option<PathBuf> {
            self.last_project.lock().unwrap().clone()
        }
        fn set_last_project(&self, path: &Path) {
            *self.last_project.lock().unwrap() = Some(path.to_path_buf());
        }
        fn load_lists(&self) -> Result<Lists> {
            let mut l = Lists::default();
            if *self.hubhop.lock().unwrap() {
                l.catalog.add_hubhop(HUBHOP)?;
            }
            Ok(l)
        }
        fn fetch_hubhop(&self) -> Result<Lists> {
            *self.hubhop.lock().unwrap() = true;
            self.load_lists()
        }
        fn import_lists(&self, files: &[PathBuf]) -> Result<(Vec<String>, Lists)> {
            let mut l = self.load_lists()?;
            l.catalog.add_datarefs_txt(DATAREFS);
            Ok((files.iter().map(|f| format!("imported {}", f.display())).collect(), l))
        }
        fn project_aircraft(&self, project: &Path) -> Option<String> {
            self.aircraft.lock().unwrap().get(project).cloned()
        }
        fn set_project_aircraft(&self, project: &Path, aircraft: &str) {
            self.aircraft
                .lock()
                .unwrap()
                .insert(project.to_path_buf(), aircraft.to_string());
        }
    }

    const HUBHOP: &str = r#"[
      {"vendor":"Laminar Research","aircraft":"Generic","system":"Lights","label":"Landing Lights On",
       "code":"sim/lights/landing_lights_on","presetType":"Input","codeType":"Command"},
      {"vendor":"Laminar Research","aircraft":"King Air C90","system":"Avionics","label":"EFIS FD Power Toggle",
       "code":"laminar/c90/avionics/switch/fd","presetType":"Input","codeType":"Command"},
      {"vendor":"Laminar Research","aircraft":"King Air C90","system":"Lights","label":"Landing light left",
       "code":"laminar/c90/lights/landing_left","presetType":"Input","codeType":"Command"},
      {"vendor":"Toliss","aircraft":"Airbus A319","system":"Overhead","label":"Strobe",
       "code":"toliss_airbus/lightcommands/StrobeLightUp","presetType":"Input","codeType":"Command"}
    ]"#;

    const DATAREFS: &str = "2 1200 header\n\
        sim/cockpit2/switches/landing_lights_on\tint\ty\tboolean\tLanding lights\n\
        sim/cockpit2/switches/panel_brightness_ratio\tfloat[4]\ty\tratio\tPanel brightness\n";

    fn app() -> (App, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        let mut app = App::new(fake.clone(), Arc::new(|| {}));
        app.wait();
        (app, fake)
    }

    #[test]
    fn detected_board_is_read_on_start() {
        let (app, _) = app();
        assert_eq!(app.port.as_deref(), Some("/dev/ttyUSB0"));
        assert_eq!(app.selected_info().unwrap().name, "adf");
        let doc = app.doc.as_ref().unwrap();
        assert_eq!(doc.cfg.devices.len(), 6);
        assert!(!doc.dirty() && !doc.differs_from_board());
        assert_eq!(app.flash.key, "nano");
        assert!(app.write_blocker().is_none());
    }

    #[test]
    fn edit_then_write_round_trip() {
        let (mut app, fake) = app();
        app.add_device(NewKind::Button);
        let doc = app.doc.as_ref().unwrap();
        assert!(doc.dirty() && doc.differs_from_board());
        assert_eq!(app.device, Some(6));

        app.request_write();
        assert_eq!(app.confirm, Some(Confirm::Write("/dev/ttyUSB0".into())));
        app.answer(true);
        app.wait();
        assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().devices.len(), 7);
        assert!(!app.doc.as_ref().unwrap().differs_from_board());
    }

    #[test]
    fn problems_block_writing() {
        let (mut app, _) = app();
        app.add_device(NewKind::Button);
        let d = app.doc.as_mut().unwrap();
        d.cfg.devices[6] = crate::board::mfmc::ConfigDevice::Button {
            name: "xrf".into(),
            pin: 9,
        };
        assert!(app.write_blocker().unwrap().contains("problem"));
        app.request_write();
        assert_eq!(app.confirm, None);
    }

    #[test]
    fn unsaved_changes_ask_before_being_replaced() {
        let (mut app, _) = app();
        app.add_device(NewKind::Encoder);
        app.replace(Replace::New("uno".into()));
        assert_eq!(app.confirm, Some(Confirm::Discard(Replace::New("uno".into()))));
        app.answer(false);
        assert_eq!(app.doc.as_ref().unwrap().cfg.devices.len(), 7);
        app.replace(Replace::New("uno".into()));
        app.answer(true);
        let d = app.doc.as_ref().unwrap();
        assert_eq!(d.cfg.module_type, "MobiFlight Uno");
        assert!(d.cfg.devices.is_empty());
        assert!(app.write_blocker().unwrap().contains("for a MobiFlight Uno"));
    }

    #[test]
    fn save_and_open_mfmc() {
        let (mut app, _) = app();
        let dir = std::env::temp_dir().join(format!("mfx-gui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("adf.mfmc");
        app.remove_device(0);
        app.save(&path);
        assert!(!app.doc.as_ref().unwrap().dirty());
        app.replace(Replace::OpenFile(path.clone()));
        assert_eq!(app.doc.as_ref().unwrap().cfg.devices.len(), 5);
        assert_eq!(app.doc.as_ref().unwrap().file.as_deref(), Some(path.as_path()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn move_and_remove_keep_selection_valid() {
        let (mut app, _) = app();
        app.move_device(0, 1);
        assert_eq!(app.device, Some(1));
        assert_eq!(app.doc.as_ref().unwrap().cfg.devices[1].name(), "LedModule");
        app.move_device(0, -1);
        assert_eq!(app.device, Some(1));
        app.remove_device(5);
        assert_eq!(app.device, Some(4));
    }

    #[test]
    fn live_test_shows_inputs_and_drives_outputs() {
        let (mut app, fake) = app();
        app.connect_live();
        app.wait();
        assert!(app.live.is_some());
        let tx = fake.events.lock().unwrap().clone().unwrap();
        tx.send(BoardEvent::Encoder {
            board: 0,
            key: "encVOR2".into(),
            event: 2,
        })
        .unwrap();
        tx.send(BoardEvent::Button {
            board: 0,
            key: "xrf".into(),
            event: 0,
        })
        .unwrap();
        app.tick();
        let live = app.live.as_ref().unwrap();
        assert_eq!(live.events, ["encVOR2  onRight", "xrf  onPress"]);
        assert!(live.activity.contains_key("encVOR2"));

        app.toggle_lit(Kind::LedSegment, "VOR2");
        app.toggle_lit(Kind::LedSegment, "VOR2");
        app.set_brightness("VOR2", 5);
        assert_eq!(
            *fake.sent.lock().unwrap(),
            ["seg VOR2/0 '88888888'", "seg VOR2/0 '        '", "bri VOR2/0=5"]
        );

        tx.send(BoardEvent::Disconnected { board: 0 }).unwrap();
        app.tick();
        assert!(app.live.is_none());
    }

    #[test]
    fn wiping_marks_the_board_blank_and_flashing_reads_it_back() {
        let (mut app, _) = app();
        app.do_flash("/dev/ttyUSB0".into(), true);
        app.wait();
        assert!(matches!(app.port_state.get("/dev/ttyUSB0"), Some(PortState::Failed(_))));
        assert!(app.selected_info().is_none());
        assert!(app.log.last().unwrap().1.contains("reset firmware installed"));

        app.do_flash("/dev/ttyUSB0".into(), false);
        app.wait(); // flash
        app.wait(); // automatic read-back
        assert_eq!(app.selected_info().unwrap().kind, "MobiFlight Nano");
    }

    #[test]
    fn firmware_follows_the_selected_mobiflight_release() {
        let fake = Arc::new(Fake::default());
        fake.downloaded.lock().unwrap().push("11.3.1".into());
        let mut app = App::new(fake.clone(), Arc::new(|| {}));
        app.wait();
        assert_eq!(app.release(), "11.3.1");
        assert_eq!(app.target_firmware().as_deref(), Some("3.1.4"));
        assert_eq!(app.flash_opts(false).unwrap().release.as_deref(), Some("11.3.1"));

        app.load_releases();
        app.wait();
        assert_eq!(app.github.as_ref().unwrap()[0].version, "11.4.0");

        app.flash.release = " 11.4.0 ".into();
        assert!(!app.release_downloaded());
        assert_eq!(app.target_firmware(), None);
        app.fetch_firmware();
        app.wait();
        assert_eq!(app.downloaded, ["11.4.0", "11.3.1"]);
        assert_eq!(app.target_firmware().as_deref(), Some("3.2.0"));
        assert!(app
            .log
            .last()
            .unwrap()
            .1
            .contains("MobiFlight 11.4.0 downloaded: firmware 3.2.0"));
    }

    #[test]
    fn jobs_release_the_live_connection() {
        let (mut app, _) = app();
        app.connect_live();
        app.wait();
        app.replace(Replace::ReadBoard("/dev/ttyUSB0".into()));
        assert!(app.live.is_none());
        app.wait();
        app.wait();
        assert!(app.busy.is_none());
        assert!(app.live.is_some(), "the test connection comes back after the job");
    }

    fn select(app: &mut App, name: &str) {
        app.device = app
            .doc
            .as_ref()
            .unwrap()
            .cfg
            .devices
            .iter()
            .position(|d| d.name() == name);
    }

    #[test]
    fn selected_control_is_testable_once_on_the_board() {
        let (mut app, fake) = app();
        select(&mut app, "xrf");
        assert_eq!(app.device_test(), Some(DeviceTest::NotConnected));
        app.connect_live();
        app.wait();
        assert_eq!(
            app.device_test(),
            Some(DeviceTest::Ready {
                name: "xrf".into(),
                kind: Kind::Button
            })
        );
        let tx = fake.events.lock().unwrap().clone().unwrap();
        for event in [0, 1] {
            tx.send(BoardEvent::Button {
                board: 0,
                key: "xrf".into(),
                event,
            })
            .unwrap();
        }
        app.tick();
        assert_eq!(app.live.as_ref().unwrap().recent["xrf"], ["onPress", "onRelease"]);

        // Edited but not written: no test.
        let i = app.device.unwrap();
        if let ConfigDevice::Button { pin, .. } = &mut app.doc.as_mut().unwrap().cfg.devices[i] {
            *pin = 17;
        }
        assert!(matches!(app.device_test(), Some(DeviceTest::Unavailable(_))));

        // Writing closes the test connection and reopens it afterwards.
        app.request_write();
        app.answer(true);
        assert!(app.live.is_none());
        app.wait();
        assert!(app.busy.is_some(), "reconnecting");
        app.wait();
        assert!(app.live.is_some());
        assert!(matches!(app.device_test(), Some(DeviceTest::Ready { .. })));
    }

    #[test]
    fn unsupported_or_unread_controls_cannot_be_tested() {
        let (mut app, _) = app();
        app.replace(Replace::New("nano".into()));
        app.add_device(NewKind::Button);
        assert!(matches!(app.device_test(), Some(DeviceTest::Unavailable(_))));
        app.device = None;
        assert_eq!(app.device_test(), None);
    }

    #[test]
    fn disconnecting_stays_disconnected_after_jobs() {
        let (mut app, _) = app();
        app.connect_live();
        app.wait();
        app.disconnect_live();
        app.replace(Replace::ReadBoard("/dev/ttyUSB0".into()));
        app.wait();
        assert!(app.busy.is_none() && app.live.is_none());
    }

    fn replug(app: &mut App, fake: &Fake, failing_reads: u32) {
        app.identify_delay = Duration::ZERO;
        *fake.unplugged.lock().unwrap() = true;
        app.scan();
        assert!(app.ports.is_empty() && app.port_state.is_empty());
        *fake.fail_reads.lock().unwrap() = failing_reads;
        *fake.unplugged.lock().unwrap() = false;
        app.scan();
        assert!(matches!(app.port_state["/dev/ttyUSB0"], PortState::Unknown));
    }

    /// Lets queued identifications run until nothing is left to do.
    fn settle(app: &mut App) {
        for _ in 0..10 {
            app.tick();
            app.wait();
        }
    }

    #[test]
    fn replugged_board_is_recognised_and_the_edit_kept() {
        let (mut app, fake) = app();
        app.doc.as_mut().unwrap().cfg.module_name = "edited".into();
        // The first read hits the board while it is still booting.
        replug(&mut app, &fake, 1);
        settle(&mut app);
        assert_eq!(app.selected_info().unwrap().name, "adf");
        let doc = app.doc.as_ref().unwrap();
        assert_eq!(doc.cfg.module_name, "edited");
        assert!(doc.differs_from_board());
        assert!(app.write_blocker().is_none());
    }

    #[test]
    fn silent_board_is_marked_and_clicking_it_retries() {
        let (mut app, fake) = app();
        replug(&mut app, &fake, 100);
        settle(&mut app);
        assert!(matches!(app.port_state["/dev/ttyUSB0"], PortState::Failed(_)));
        *fake.fail_reads.lock().unwrap() = 0;
        app.select_port("/dev/ttyUSB0");
        settle(&mut app);
        assert!(app.selected_info().is_some());
    }

    #[test]
    fn board_lost_during_the_live_test_is_checked_again() {
        let (mut app, fake) = app();
        app.identify_delay = Duration::ZERO;
        app.connect_live();
        app.wait();
        let tx = fake.events.lock().unwrap().clone().unwrap();
        tx.send(BoardEvent::Disconnected { board: 0 }).unwrap();
        app.tick();
        assert!(app.live.is_none());
        settle(&mut app);
        assert!(app.selected_info().is_some());
        assert!(app.live.is_none(), "an unplugged board isn't reconnected unasked");
    }

    #[test]
    fn swapping_encoder_pins() {
        let (mut app, _) = app();
        select(&mut app, "encVOR2");
        let i = app.device.unwrap();
        let pins = |app: &App| edit::pins(&app.doc.as_ref().unwrap().cfg.devices[i]);
        let before = pins(&app);
        app.swap_encoder_pins(i);
        let after = pins(&app);
        assert_eq!((after[0].0, after[1].0), (before[1].0, before[0].0));
        assert!(app.doc.as_ref().unwrap().differs_from_board());
        // Other devices are left alone.
        select(&mut app, "xrf");
        let j = app.device.unwrap();
        let button = app.doc.as_ref().unwrap().cfg.devices[j].clone();
        app.swap_encoder_pins(j);
        assert_eq!(app.doc.as_ref().unwrap().cfg.devices[j], button);
    }

    #[test]
    fn editing_the_tested_control_disconnects_until_written() {
        let (mut app, _) = app();
        app.connect_live();
        app.wait();
        select(&mut app, "xrf");
        app.tick();
        assert!(app.live.is_some());

        // Selecting a control that isn't testable is not an edit.
        app.add_device(NewKind::Button);
        app.tick();
        assert!(app.live.is_some());

        select(&mut app, "xrf");
        app.tick();
        let i = app.device.unwrap();
        if let ConfigDevice::Button { pin, .. } = &mut app.doc.as_mut().unwrap().cfg.devices[i] {
            *pin = 17;
        }
        app.tick();
        assert!(app.live.is_none());
        assert!(app.busy.is_none(), "no reconnect before writing");

        let last = app.doc.as_ref().unwrap().cfg.devices.len() - 1;
        app.remove_device(last);
        select(&mut app, "xrf");
        app.request_write();
        app.answer(true);
        app.wait();
        app.wait();
        assert!(app.live.is_some(), "the test connection is back after the write");
    }

    // ---- Inputs page: project and assignments ----

    fn press(path: &str) -> crate::config::Action {
        crate::config::Action {
            command: true,
            path: path.into(),
            expression: "$".into(),
        }
    }

    fn temp_project() -> PathBuf {
        std::env::temp_dir().join(format!("mfx-test-{}.mfproj", crate::config::author::new_guid()))
    }

    fn row<'a>(v: &'a InputView, name: &str) -> &'a InputRow {
        v.rows.iter().find(|r| r.device == name).unwrap()
    }

    #[test]
    fn inputs_need_a_project_and_a_read_board() {
        let (mut app, _) = app();
        assert!(app.input_view().is_none(), "no project");
        app.new_project("A320");
        let v = app.input_view().unwrap();
        assert_eq!((v.board_name.as_str(), v.serial.as_str()), ("adf", "SN-1"));
        // Buttons and encoders of the board, nothing assigned yet.
        assert_eq!(row(&v, "xrf").kind, Kind::Button);
        assert_eq!(row(&v, "encVOR2").kind, Kind::Encoder);
        assert!(v.rows.iter().all(|r| r.on_board && r.item.is_none()));
        assert!(!v.rows.iter().any(|r| r.device == "VOR2"), "outputs aren't inputs");

        app.port_state
            .insert("/dev/ttyUSB0".into(), PortState::Failed("blank".into()));
        assert!(app.input_view().is_none(), "no serial number to match items by");
    }

    #[test]
    fn assign_save_and_reopen() {
        let (mut app, fake) = app();
        app.new_project("A320");
        app.set_button_event("xrf", "onPress", Some(press("sim/autopilot/servos_toggle")));
        assert!(app.project.as_ref().unwrap().dirty());
        let item = row(&app.input_view().unwrap(), "xrf").item.unwrap();
        app.rename_item(item, "AP arm");

        let path = temp_project();
        app.save_project(&path);
        assert!(!app.project.as_ref().unwrap().dirty());
        assert_eq!(fake.last_project.lock().unwrap().as_deref(), Some(path.as_path()));

        // A fresh start reopens it.
        let mut again = App::new(fake.clone(), Arc::new(|| {}));
        again.wait();
        let v = again.input_view().unwrap();
        let it = &again.project.as_ref().unwrap().project.items[row(&v, "xrf").item.unwrap()];
        assert_eq!(it.name, "AP arm");
        assert_eq!(it.controller, "adf/ SN-1");
        let crate::config::ItemKind::Input(input) = &it.kind else {
            panic!()
        };
        assert_eq!(input.actions["onPress"].path, "sim/autopilot/servos_toggle");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn unsaved_project_asks_before_being_replaced() {
        let (mut app, _) = app();
        app.new_project("A320");
        app.set_button_event("xrf", "onPress", Some(press("sim/a")));
        app.new_project("B737");
        assert!(matches!(app.confirm, Some(Confirm::DiscardProject(_))));
        app.answer(false);
        assert_eq!(app.project.as_ref().unwrap().project.name, "A320");
        app.new_project("B737");
        app.answer(true);
        assert_eq!(app.project.as_ref().unwrap().project.name, "B737");
    }

    /// Types a new name into a control, the way the Board Setup name field does.
    fn type_name(app: &mut App, i: usize, to: &str) {
        let ConfigDevice::Button { name, .. } = &mut app.doc.as_mut().unwrap().cfg.devices[i] else {
            panic!("not a button")
        };
        let from = std::mem::replace(name, to.into());
        app.control_renamed(i, &from, to);
    }

    fn action_of(app: &App, device: &str) -> Option<String> {
        let p = &app.project.as_ref().unwrap().project;
        let i = crate::config::author::find_button(p, "SN-1", device)?;
        match &p.items[i].kind {
            crate::config::ItemKind::Input(inp) => inp.actions.get("onPress").map(|a| a.path.clone()),
            _ => None,
        }
    }

    #[test]
    fn renamed_control_keeps_its_assignment() {
        let (mut app, _) = app();
        app.new_project("A320");
        app.set_button_event("xrf", "onPress", Some(press("sim/a")));
        app.set_button_event("Encoder", "onPress", Some(press("sim/enc")));
        app.input = Some("xrf".into());
        // Typed one key at a time, passing over the name of another control.
        let i = app
            .doc
            .as_ref()
            .unwrap()
            .cfg
            .devices
            .iter()
            .position(|d| d.name() == "xrf");
        for to in ["xr", "x", "", "E", "Encoder", "Encoder2"] {
            type_name(&mut app, i.unwrap(), to);
        }
        let v = app.input_view().unwrap();
        assert!(v.orphans.is_empty());
        assert!(!row(&v, "Encoder2").on_board, "renamed but not written yet");
        assert_eq!(action_of(&app, "Encoder2").as_deref(), Some("sim/a"));
        assert_eq!(
            action_of(&app, "Encoder").as_deref(),
            Some("sim/enc"),
            "other control untouched"
        );
        assert_eq!(app.input.as_deref(), Some("Encoder2"), "selection follows");
        let p = &app.project.as_ref().unwrap().project;
        let i = crate::config::author::find_button(p, "SN-1", "Encoder2").unwrap();
        assert_eq!(p.items[i].name, "Encoder2", "item named after the control follows too");
    }

    fn picker_paths(app: &mut App) -> Vec<String> {
        app.refresh_picker();
        app.picker.as_ref().unwrap().hits.clone()
    }

    #[test]
    fn picker_needs_lists_and_offers_project_paths() {
        let (mut app, fake) = app();
        app.new_project("B90");
        app.set_button_event("xrf", "onPress", Some(press("my/plugin/cmd")));
        app.open_picker("xrf", "onRelease", PathKind::Command);
        app.wait();
        assert!(app.lists().unwrap().catalog.is_empty(), "nothing downloaded yet");
        assert_eq!(app.picker.as_ref().unwrap().scope, Scope::All);
        assert_eq!(
            picker_paths(&mut app),
            ["my/plugin/cmd"],
            "project paths without any list"
        );

        app.fetch_hubhop();
        app.wait();
        assert!(*fake.hubhop.lock().unwrap());
        assert_eq!(picker_paths(&mut app).len(), 4);
        app.set_picker_scope(Scope::Project);
        assert_eq!(
            picker_paths(&mut app),
            ["my/plugin/cmd"],
            "unknown project paths still offered"
        );
    }

    #[test]
    fn picker_opens_on_the_projects_aircraft_and_remembers_it() {
        let (mut app, fake) = app();
        *fake.hubhop.lock().unwrap() = true;
        let file = temp_project();
        app.new_project_at(&file);
        app.set_button_event("xrf", "onPress", Some(press("laminar/c90/avionics/switch/fd")));
        app.open_picker("xrf", "onRelease", PathKind::Command);
        app.wait();
        let c90 = "Laminar Research · King Air C90".to_string();
        assert_eq!(
            app.picker.as_ref().unwrap().scope,
            Scope::Aircraft(c90.clone()),
            "guessed"
        );
        // The aircraft plus generic paths; not the ToLiss ones.
        assert_eq!(
            picker_paths(&mut app),
            [
                "laminar/c90/avionics/switch/fd",
                "laminar/c90/lights/landing_left",
                "sim/lights/landing_lights_on"
            ]
        );
        app.picker.as_mut().unwrap().text = "landing".into();
        assert_eq!(picker_paths(&mut app).len(), 2);
        app.picker.as_mut().unwrap().with_generic = false;
        assert_eq!(picker_paths(&mut app), ["laminar/c90/lights/landing_left"]);

        let toliss = "Toliss · Airbus A319".to_string();
        app.set_picker_scope(Scope::System(toliss.clone(), "Overhead".into()));
        app.picker.as_mut().unwrap().text.clear();
        assert_eq!(picker_paths(&mut app), ["toliss_airbus/lightcommands/StrobeLightUp"]);
        assert_eq!(
            fake.aircraft.lock().unwrap()[&file],
            toliss,
            "remembered for the project"
        );
        app.close_picker();
        app.open_picker("xrf", "onRelease", PathKind::Command);
        assert_eq!(app.picker.as_ref().unwrap().scope, Scope::Aircraft(toliss));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn picking_sets_the_event_with_array_index() {
        let (mut app, _) = app();
        app.new_project("B90");
        app.import_xplane_lists(vec!["DataRefs.txt".into()]);
        app.wait();
        app.open_picker("xrf", "onPress", PathKind::Dataref);
        app.picker.as_mut().unwrap().text = "panel".into();
        assert_eq!(picker_paths(&mut app), ["sim/cockpit2/switches/panel_brightness_ratio"]);
        let p = app.picker.as_mut().unwrap();
        p.chosen = Some("sim/cockpit2/switches/panel_brightness_ratio".into());
        p.index = 2;
        app.pick();
        assert!(app.picker.is_none());
        let a = app.button_action("xrf", "onPress").unwrap();
        assert_eq!(
            (a.command, a.path.as_str(), a.expression.as_str()),
            (false, "sim/cockpit2/switches/panel_brightness_ratio[2]", "1")
        );
        // Choosing a command for the same event turns it into a command event.
        app.set_path("xrf", "onPress", PathKind::Command, "sim/lights/landing_lights_on");
        let a = app.button_action("xrf", "onPress").unwrap();
        assert!(a.command && a.expression == "$");
        assert_eq!(
            app.path_known("sim/cockpit2/switches/panel_brightness_ratio[3]"),
            Some(true)
        );
        assert_eq!(app.path_known("sim/nope"), Some(false));
    }

    #[test]
    fn suggestions_follow_the_typed_text() {
        let (mut app, fake) = app();
        *fake.hubhop.lock().unwrap() = true;
        app.new_project("B90");
        assert!(
            app.suggestions("landing", PathKind::Command).is_empty(),
            "lists not loaded"
        );
        app.ensure_lists();
        app.wait();
        let s = app.suggestions("landing", PathKind::Command);
        let labels: Vec<_> = s.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["Landing light left", "Landing Lights On"]);
        assert!(app.suggestions("l", PathKind::Command).is_empty(), "too short");
        assert!(app.suggestions("landing", PathKind::Dataref).is_empty());
    }

    #[test]
    fn orphans_can_be_reassigned() {
        let (mut app, _) = app();
        app.new_project("A320");
        app.set_button_event("xrf", "onPress", Some(press("sim/a")));
        // Renamed without the project open in mfx (e.g. by another tool).
        let d = app.doc.as_mut().unwrap();
        let i = d.cfg.devices.iter().position(|d| d.name() == "xrf").unwrap();
        if let ConfigDevice::Button { name, .. } = &mut d.cfg.devices[i] {
            *name = "btnAp".into();
        }
        let v = app.input_view().unwrap();
        assert_eq!(v.orphans.len(), 1);
        app.reassign_item(v.orphans[0], "btnAp");
        let v = app.input_view().unwrap();
        assert!(v.orphans.is_empty());
        assert!(row(&v, "btnAp").item.is_some());
    }

    #[test]
    fn other_boards_items_are_kept_and_can_be_moved_here() {
        let (mut app, _) = app();
        app.new_project("A320");
        let p = &mut app.project.as_mut().unwrap().project;
        crate::config::author::set_button_event(p, "Old", "SN-OLD", "xrf", "onPress", Some(press("sim/a")));
        let v = app.input_view().unwrap();
        assert_eq!(v.other_boards, [("SN-OLD".to_string(), "Old".to_string(), 1)]);
        assert!(row(&v, "xrf").item.is_none());
        app.move_board_items_here("SN-OLD");
        let v = app.input_view().unwrap();
        assert!(v.other_boards.is_empty());
        assert!(row(&v, "xrf").item.is_some());
    }
}
