use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use mfx::app::{App, Options};
use mfx::board::defs;
use mfx::config::{self, author};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "mfx",
    about = "Linux X-Plane connector for MobiFlight boards (opens the UI when run without a subcommand)",
    version,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    #[command(flatten)]
    args: RunArgs,
}

#[derive(Parser)]
struct RunArgs {
    /// Project file (.mfproj, .mcc, or native .json); optional, starts empty if omitted
    project: Option<PathBuf>,
    /// X-Plane host (UDP port 49000 unless given as host:port)
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    /// Serial port(s) to use instead of auto-detection (repeatable)
    #[arg(long = "port")]
    ports: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List serial ports and detected MobiFlight boards
    Ports,
    /// Import a .mcc/.mfproj file; print a summary and optionally write native JSON
    Import {
        file: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Check that a project loads and show unsupported items
    Validate { file: PathBuf },
    /// Write a MobiFlight .mfproj (for MobiFlight Connector on Windows) from any supported project file
    Export {
        file: PathBuf,
        /// Output path (default: input name with .mfproj extension)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Create an empty native project file
    New {
        file: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    /// Add an output (LED pin or 7-segment) driven by an X-Plane dataref
    AddOutput {
        /// Native project (.json); created if missing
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
    /// Remove all items with the given name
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
        /// Firmware file (default: latest for the board type from the fetched release)
        #[arg(long)]
        hex: Option<PathBuf>,
        /// Firmware version, e.g. 3.1.4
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
    /// Run headless (logs to stdout)
    Run(RunArgs),
    /// Run with the interactive terminal UI
    Tui(RunArgs),
}

fn summarize(imp: &config::Import) {
    use config::ItemKind::*;
    let items = &imp.project.items;
    let outs = items.iter().filter(|i| matches!(i.kind, Output(_))).count();
    println!(
        "{}: {} outputs, {} inputs imported",
        imp.project.name,
        outs,
        items.len() - outs
    );
    for w in &imp.warnings {
        println!("  warning: {w}");
    }
}

fn load_or_new(file: &Path) -> Result<config::Project> {
    if file.exists() {
        return Ok(config::load_any(file)?.project);
    }
    let name = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(config::Project { name, items: vec![] })
}

fn start(args: &RunArgs) -> Result<App> {
    let project = match &args.project {
        Some(p) => {
            let imp = config::load_any(p)?;
            summarize(&imp);
            imp.project
        }
        None => config::Project {
            name: "(no project loaded)".into(),
            items: vec![],
        },
    };
    App::start(
        project,
        &Options {
            host: args.host.clone(),
            ports: args.ports.clone(),
        },
    )
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Cmd::Tui(cli.args)) {
        Cmd::Ports => {
            for p in defs::discover() {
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
            imp.project.save_mfproj(&out)?;
            println!("wrote {} ({} items)", out.display(), imp.project.items.len());
        }
        Cmd::New { file, name } => {
            if file.exists() {
                bail!("{} already exists", file.display());
            }
            let name = name
                .or_else(|| file.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_default();
            config::Project { name, items: vec![] }.save_native(&file)?;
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
            project.save_native(&file)?;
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
            project.save_native(&file)?;
            println!("added input '{name}' ({} items)", project.items.len());
        }
        Cmd::Remove { file, name } => {
            let mut project = config::load_any(&file)?.project;
            let n = author::remove_by_name(&mut project, &name);
            project.save_native(&file)?;
            println!("removed {n} item(s)");
        }
        Cmd::Import { file, output } => {
            let imp = config::load_any(&file)?;
            summarize(&imp);
            if let Some(out) = output {
                imp.project.save_native(&out)?;
                println!("wrote {}", out.display());
            }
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
            let dir = dir.unwrap_or_else(mfx::board::flash::cache_dir);
            mfx::board::flash::fetch(&release, &dir)?;
            println!(
                "MobiFlight {release} firmware and avrdude installed in {}",
                dir.display()
            );
        }
        Cmd::BoardFlash {
            port,
            board_type,
            hex,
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
        Cmd::Run(args) => {
            let mut app = start(&args)?;
            for n in &app.startup_notes {
                println!("{n}");
            }
            let mut printed = 0;
            loop {
                app.pump(Duration::from_millis(200));
                while printed < app.engine.log.len() {
                    println!("{}", app.engine.log[printed]);
                    printed += 1;
                }
                if app.engine.log.len() >= 300 {
                    printed = app.engine.log.len();
                }
            }
        }
        Cmd::Tui(args) => {
            let save = match &args.project {
                Some(p) => {
                    if !p.exists() {
                        bail!("{} not found", p.display());
                    }
                    Path::new(p).with_extension("mfx.json")
                }
                None => PathBuf::from("mfx-project.json"),
            };
            mfx::ui::tui::run(start(&args)?, &save)?;
        }
    }
    Ok(())
}
