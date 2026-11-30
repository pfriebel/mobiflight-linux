use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use mfx::board::bench::{self, Bench};
use mfx::board::defs;
use mfx::config::{self, author};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "mfx",
    about = "Configure MobiFlight boards and X-Plane projects on Linux (opens the board GUI when run without arguments)",
    version,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    /// Project to open in the editor (.mfproj, or a legacy .mcc to convert)
    project: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List USB serial ports and detected MobiFlight boards
    Ports {
        /// Also list non-USB ports (e.g. /dev/ttyS*)
        #[arg(long)]
        all: bool,
    },
    /// Check that a .mfproj/.mcc loads and list items mfx can't edit
    Validate { file: PathBuf },
    /// Convert a legacy .mcc to .mfproj (or rewrite a .mfproj)
    Export {
        file: PathBuf,
        /// Output path (default: input name with .mfproj extension)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Create an empty .mfproj
    New {
        file: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    /// Add an output (LED pin or 7-segment) driven by an X-Plane dataref
    AddOutput {
        /// Project (.mfproj); created if missing
        file: PathBuf,
        #[arg(long)]
        name: String,
        /// Board controller id, e.g. "My Board/ SN-123-abc" (see `mfx ports` / board info in the UI)
        #[arg(long)]
        controller: String,
        #[arg(long)]
        dataref: String,
        /// Output device name on the board (LED/output)
        #[arg(long)]
        pin: Option<String>,
        /// Drive the pin with PWM (value 0..255)
        #[arg(long)]
        pwm: bool,
        /// 7-segment module as NAME or NAME:CONNECTOR
        #[arg(long)]
        seg: Option<String>,
        /// Digit indexes used on the 7-segment module, e.g. 0,1,2
        #[arg(long, value_delimiter = ',')]
        digits: Vec<u8>,
        /// Transformation expression, e.g. "$ * 255"
        #[arg(long)]
        transform: Option<String>,
    },
    /// Add a button or encoder that writes a dataref or runs an X-Plane command
    AddInput {
        /// Project (.mfproj); created if missing
        file: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        controller: String,
        /// Device name on the board (use NAME:CHANNEL for shift registers)
        #[arg(long)]
        device: String,
        #[arg(long)]
        encoder: bool,
        /// EVENT=cmd:PATH or EVENT=set:PATH[:EXPR]; repeatable. Buttons: onPress, onRelease, ...
        /// Encoders: onLeft, onLeftFast, onRight, onRightFast
        #[arg(long = "on")]
        on: Vec<String>,
    },
    /// Remove all items with the given name from a .mfproj
    Remove { file: PathBuf, name: String },
    /// Read the device layout stored on a board and save it as a MobiFlight .mfmc
    BoardRead {
        #[arg(long)]
        port: String,
        /// Output .mfmc (default: <board name>.mfmc)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Write a .mfmc device layout to a board's EEPROM (dry run unless --apply)
    BoardWrite {
        file: PathBuf,
        #[arg(long)]
        port: String,
        /// Actually write to the board; without this only the planned config is printed
        #[arg(long)]
        apply: bool,
    },
    /// Download MobiFlight firmware + avrdude (from a MobiFlight Connector release) into the cache
    FetchFirmware {
        /// MobiFlight Connector version; match the one on your Windows machine
        #[arg(long, default_value = mfx::board::flash::DEFAULT_RELEASE)]
        release: String,
        /// Target directory (default: per-user cache)
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Install MobiFlight firmware on a blank board with avrdude (dry run unless --apply)
    BoardFlash {
        #[arg(long)]
        port: String,
        /// Board family: nano, uno or mega (a blank board can't be auto-detected)
        #[arg(long = "type")]
        board_type: String,
        /// Firmware file (default: the one the MobiFlight release ships for the board type)
        #[arg(long)]
        hex: Option<PathBuf>,
        /// MobiFlight Connector version to take the firmware from (see `fetch-firmware`)
        #[arg(long, default_value = mfx::board::flash::DEFAULT_RELEASE)]
        release: String,
        /// Firmware version, e.g. 3.1.4 (default: the one the release ships)
        #[arg(long)]
        version: Option<String>,
        /// Install the reset firmware (wipes MobiFlight from the board)
        #[arg(long)]
        reset: bool,
        /// MobiFlight install/release folder containing firmware/ and Arduino/
        #[arg(long)]
        mobiflight_dir: Option<PathBuf>,
        #[arg(long)]
        avrdude: Option<PathBuf>,
        /// Actually flash the board
        #[arg(long)]
        apply: bool,
    },
    /// Connect to boards and print every button/encoder event (Ctrl-C to stop)
    Monitor {
        /// Project (.mfproj/.mcc) used to name the item each event belongs to
        project: Option<PathBuf>,
        /// Serial port(s) to use instead of auto-detection (repeatable)
        #[arg(long = "port")]
        ports: Vec<String>,
    },
    /// Open the board configuration window
    Gui,
    /// Open the terminal project editor
    Tui {
        /// Project (.mfproj, or a legacy .mcc to convert); starts empty if omitted
        project: Option<PathBuf>,
    },
}

fn summarize(imp: &config::Import) {
    use config::ItemKind::*;
    let items = &imp.project.items;
    let count = |f: fn(&config::ItemKind) -> bool| items.iter().filter(|i| f(&i.kind)).count();
    println!(
        "{}: {} outputs, {} inputs, {} not editable (kept as-is)",
        imp.project.name,
        count(|k| matches!(k, Output(_))),
        count(|k| matches!(k, Input(_))),
        count(|k| matches!(k, Unsupported { .. })),
    );
    for w in &imp.warnings {
        println!("  warning: {w}");
    }
}

fn stem(file: &Path) -> String {
    file.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Commands that edit a project write it back in place, so they only accept `.mfproj`.
fn require_mfproj(file: &Path) -> Result<()> {
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("mfproj")) {
        return Ok(());
    }
    bail!(
        "{} is not a .mfproj; editing commands only change .mfproj files (convert a .mcc with `mfx export`)",
        file.display()
    )
}

fn load_or_new(file: &Path) -> Result<config::Project> {
    require_mfproj(file)?;
    if file.exists() {
        return Ok(config::load_any(file)?.project);
    }
    Ok(config::Project::new(&stem(file)))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let default = match cli.project {
        Some(project) => Cmd::Tui { project: Some(project) },
        None => Cmd::Gui,
    };
    match cli.command.unwrap_or(default) {
        Cmd::Gui => mfx::ui::gui::run()?,
        Cmd::Ports { all } => {
            let ports: Vec<_> = defs::discover()
                .into_iter()
                .filter(|p| all || p.description.starts_with("USB"))
                .collect();
            if ports.is_empty() {
                println!("no USB serial ports found (is the board plugged in? --all lists every port)");
            }
            for p in ports {
                let board = p
                    .board
                    .map(|b| b.info.friendly_name)
                    .unwrap_or_else(|| "unknown".into());
                println!("{:<20} {:<40} {board}", p.port, p.description);
            }
        }
        Cmd::Validate { file } => summarize(&config::load_any(&file)?),
        Cmd::Export { file, output } => {
            let imp = config::load_any(&file)?;
            summarize(&imp);
            let out = output.unwrap_or_else(|| file.with_extension("mfproj"));
            if out.exists() && out != file {
                bail!("{} already exists; pass -o to choose another name", out.display());
            }
            imp.project.save_mfproj(&out)?;
            println!("wrote {} ({} items)", out.display(), imp.project.items.len());
        }
        Cmd::New { file, name } => {
            require_mfproj(&file)?;
            if file.exists() {
                bail!("{} already exists", file.display());
            }
            config::Project::new(&name.unwrap_or_else(|| stem(&file))).save_mfproj(&file)?;
            println!("created {}", file.display());
        }
        Cmd::AddOutput {
            file,
            name,
            controller,
            dataref,
            pin,
            pwm,
            seg,
            digits,
            transform,
        } => {
            let mut project = load_or_new(&file)?;
            let target = author::parse_target(pin.as_deref(), pwm, seg.as_deref(), &digits)?;
            project.items.push(author::output_item(
                &name,
                &controller,
                &dataref,
                target,
                transform.as_deref(),
            ));
            project.save_mfproj(&file)?;
            println!("added output '{name}' ({} items)", project.items.len());
        }
        Cmd::AddInput {
            file,
            name,
            controller,
            device,
            encoder,
            on,
        } => {
            let mut project = load_or_new(&file)?;
            project
                .items
                .push(author::input_item(&name, &controller, &device, encoder, &on)?);
            project.save_mfproj(&file)?;
            println!("added input '{name}' ({} items)", project.items.len());
        }
        Cmd::Remove { file, name } => {
            require_mfproj(&file)?;
            let mut project = config::load_any(&file)?.project;
            let n = author::remove_by_name(&mut project, &name);
            project.save_mfproj(&file)?;
            println!("removed {n} item(s)");
        }
        Cmd::BoardRead { port, output } => {
            let (info, cfg) = mfx::board::layout::read(&port)?;
            let out = output.unwrap_or_else(|| PathBuf::from(format!("{}.mfmc", info.name)));
            cfg.save(&out)?;
            println!(
                "{} '{}' ({}) fw {}: {} devices -> {}",
                info.kind,
                info.name,
                info.serial,
                info.version,
                cfg.devices.len(),
                out.display()
            );
        }
        Cmd::BoardWrite { file, port, apply } => {
            let cfg = mfx::board::mfmc::BoardConfig::load(&file)?;
            let wire = cfg.to_wire()?;
            println!(
                "{} '{}': {} devices\n{wire}",
                cfg.module_type,
                cfg.module_name,
                cfg.devices.len()
            );
            if apply {
                let info = mfx::board::layout::write(&port, &cfg)?;
                println!("written and verified on {} ({})", info.name, info.serial);
            } else {
                println!("dry run; pass --apply to write it to {port}");
            }
        }
        Cmd::FetchFirmware { release, dir } => {
            let dir = dir.unwrap_or_else(|| mfx::board::flash::cache_dir().join(&release));
            mfx::board::flash::fetch(&release, &dir)?;
            println!("MobiFlight {release} firmware installed in {}", dir.display());
        }
        Cmd::BoardFlash {
            port,
            board_type,
            hex,
            release,
            version,
            reset,
            mobiflight_dir,
            avrdude,
            apply,
        } => {
            let opts = mfx::board::flash::FlashOpts {
                port: port.clone(),
                key: board_type,
                hex,
                release: Some(release),
                version,
                reset,
                root: mobiflight_dir,
                avrdude,
            };
            for line in mfx::board::flash::describe(&opts)? {
                println!("{line}");
            }
            if !apply {
                println!("dry run; pass --apply to flash {port}");
            } else if let Some(info) = mfx::board::flash::flash(&opts)? {
                println!(
                    "flashed: {} '{}' ({}) fw {}",
                    info.kind, info.name, info.serial, info.version
                );
            } else {
                println!("reset firmware installed on {port}");
            }
        }
        Cmd::Monitor { project, ports } => {
            let project = match &project {
                Some(p) => config::load_any(p)?.project,
                None => config::Project::new(""),
            };
            let candidates: Vec<defs::PortCandidate> = if ports.is_empty() {
                defs::discover().into_iter().filter(|p| p.board.is_some()).collect()
            } else {
                let known = defs::discover();
                ports
                    .iter()
                    .map(|port| {
                        known
                            .iter()
                            .find(|k| &k.port == port)
                            .cloned()
                            .unwrap_or(defs::PortCandidate {
                                port: port.clone(),
                                description: String::new(),
                                board: None,
                            })
                    })
                    .collect()
            };
            if candidates.is_empty() {
                bail!("no MobiFlight boards detected (use --port to force a port)");
            }
            let (bench, errors) = Bench::connect(&candidates);
            for e in &errors {
                eprintln!("error: {e}");
            }
            if bench.boards.is_empty() {
                bail!("could not connect to any board");
            }
            for b in &bench.boards {
                let i = b.info();
                println!("{} '{}' {} fw {} on {}", i.kind, i.name, i.serial, i.version, i.port);
                for d in &i.devices {
                    println!("  {:?} {}", d.kind, d.name);
                }
            }
            println!("waiting for input events (Ctrl-C to stop)");
            loop {
                for ev in bench.poll() {
                    println!("{}", bench::describe_event(&ev, &bench, &project).0);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        Cmd::Tui { project } => {
            let (project, save_to) = match &project {
                Some(p) => {
                    let save_to = p.with_extension("mfproj");
                    if &save_to != p && save_to.exists() {
                        bail!("{} already exists; open that instead", save_to.display());
                    }
                    let imp = config::load_any(p)?;
                    summarize(&imp);
                    (imp.project, save_to)
                }
                None => (config::Project::new("untitled"), PathBuf::from("untitled.mfproj")),
            };
            mfx::ui::tui::run(mfx::ui::tui::Editor::new(project, save_to))?;
        }
    }
    Ok(())
}
