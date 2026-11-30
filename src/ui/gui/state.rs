//! Everything the board GUI does, without any drawing: the selected board, the layout
//! being edited, background jobs (read, write, flash, ...), and the live I/O test.
//! Hardware access goes through [`Ops`] so this can be tested with a fake.

use crate::board::defs::{self, PortCandidate};
use crate::board::device::Kind;
use crate::board::edit::{self, NewKind, Problem};
use crate::board::flash::{self, FlashOpts, Release};
use crate::board::mfmc::BoardConfig;
use crate::board::{bench, layout, Board, BoardApi, BoardEvent, BoardInfo};
use crate::config::InputKind;
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Layout,
    Test,
    Firmware,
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
}

const MAX_EVENTS: usize = 200;

enum Done {
    Read(String, Result<(BoardInfo, BoardConfig)>),
    Written(String, Result<BoardInfo>),
    Flashed(String, bool, Result<Option<BoardInfo>>),
    Fetched(String, Result<PathBuf>),
    Releases(Result<Vec<Release>>),
    Connected(String, Result<(Arc<dyn BoardApi>, Receiver<BoardEvent>)>),
}

pub struct App {
    ops: Arc<dyn Ops>,
    waker: Arc<dyn Fn() + Send + Sync>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pub tab: Tab,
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
    /// Firmware version per (release, board family), read from the downloaded release.
    firmware_versions: BTreeMap<(String, String), Option<String>>,
    last_scan: Option<Instant>,
}

impl App {
    /// `waker` is called from background threads when a job finishes (request a repaint).
    pub fn new(ops: Arc<dyn Ops>, waker: Arc<dyn Fn() + Send + Sync>) -> App {
        let (tx, rx) = channel();
        let mut app = App {
            ops,
            waker,
            tx,
            rx,
            tab: Tab::Layout,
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
            firmware_versions: BTreeMap::new(),
            last_scan: None,
        };
        app.downloaded = app.ops.downloaded_releases();
        // The newest download is most likely the version used on Windows.
        app.flash.release = app
            .downloaded
            .first()
            .cloned()
            .unwrap_or_else(|| flash::DEFAULT_RELEASE.to_string());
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
            }
        }
        // A replugged board may be a different one.
        self.port_state.retain(|k, _| ports.iter().any(|p| &p.port == k));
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
        self.tab = Tab::Layout;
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
        }
    }

    fn run(&mut self, label: String, job: impl FnOnce(&dyn Ops) -> Done + Send + 'static) {
        if let Some(b) = &self.busy {
            self.error(format!("wait for “{b}” to finish"));
            return;
        }
        // Each job opens the port itself, so the live test must let go of it first.
        let settle = self.live.take().is_some();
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
        match done {
            Done::Read(port, Ok((info, cfg))) => {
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
                });
            }
            Done::Connected(port, Err(e)) => {
                self.error(format!("{e:#}"));
                self.port_state.insert(port, PortState::Failed(format!("{e:#}")));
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
                    live.activity.insert(device, Instant::now());
                    format!("{key}  {}", bench::event_name(kind, *event).unwrap_or("?"))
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
    }

    impl Ops for Fake {
        fn discover(&self) -> Vec<PortCandidate> {
            vec![PortCandidate {
                port: "/dev/ttyUSB0".into(),
                description: "USB 0403:6001".into(),
                board: defs::match_usb(0x0403, 0x6001),
            }]
        }
        fn read(&self, _: &str) -> Result<(BoardInfo, BoardConfig)> {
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
    }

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
        assert!(app.busy.is_none());
    }
}
