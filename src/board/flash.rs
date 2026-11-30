//! Installing MobiFlight firmware on a blank board with `avrdude`, as MobiFlight Connector does.
//! Firmware `.hex` files and a bundled `avrdude` come from a MobiFlight Connector release
//! (`mfx fetch-firmware`) or an existing install (`--mobiflight-dir`).

use crate::board::defs::{self, AvrDudeSettings};
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const DEFAULT_RELEASE: &str = "11.3.1";

#[derive(Debug, Clone, Default)]
pub struct FlashOpts {
    pub port: String,
    /// Firmware family: nano, uno or mega.
    pub key: String,
    pub hex: Option<PathBuf>,
    pub version: Option<String>,
    /// Install the board reset (wipe) firmware instead of MobiFlight.
    pub reset: bool,
    pub root: Option<PathBuf>,
    pub avrdude: Option<PathBuf>,
}

pub fn cache_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("mfx").join("mobiflight")
}

fn resolve_root(opt: &Option<PathBuf>) -> Option<PathBuf> {
    opt.clone()
        .or_else(|| std::env::var_os("MFX_MOBIFLIGHT_DIR").map(PathBuf::from))
        .or_else(|| Some(cache_dir()))
        .filter(|p| p.join("firmware").is_dir())
}

/// Downloads a MobiFlight Connector release (firmware + avrdude) into `dir`.
pub fn fetch(release: &str, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let zip = dir.join("release.zip");
    let url = format!(
        "https://github.com/MobiFlight/MobiFlight-Connector/releases/download/{release}/MobiFlightConnector-{release}.zip"
    );
    let ok = Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&zip)
        .arg(&url)
        .status()
        .context("cannot run curl")?
        .success();
    if !ok {
        bail!("download failed: {url}");
    }
    let status = if cfg!(windows) {
        Command::new("tar").arg("-xf").arg(&zip).arg("-C").arg(dir).status()
    } else {
        Command::new("unzip")
            .args(["-oq"])
            .arg(&zip)
            .arg("-d")
            .arg(dir)
            .status()
    }
    .context("cannot run tar/unzip to extract the release")?;
    if !status.success() {
        bail!("extracting {} failed", zip.display());
    }
    std::fs::remove_file(&zip).ok();
    Ok(())
}

pub fn avrdude_args(s: &AvrDudeSettings, conf: Option<&Path>, port: &str, baud: &str, hex: &Path) -> Vec<String> {
    let mut a = Vec::new();
    if let Some(c) = conf {
        a.extend(["-C".to_string(), c.display().to_string()]);
    }
    let port = if cfg!(windows) && !port.starts_with('\\') {
        format!("\\\\.\\{port}")
    } else {
        port.to_string()
    };
    a.extend(
        [
            "-p",
            &s.device,
            "-c",
            &s.programmer,
            "-P",
            &port,
            "-b",
            baud,
            "-D",
            "-U",
        ]
        .map(String::from),
    );
    a.push(format!("flash:w:{}:i", hex.display()));
    a
}

#[derive(Debug)]
struct Plan {
    avrdude: PathBuf,
    conf: Option<PathBuf>,
    hex: PathBuf,
    settings: AvrDudeSettings,
    reset_wait: Duration,
}

fn plan(o: &FlashOpts) -> Result<Plan> {
    let board =
        defs::by_key(&o.key).ok_or_else(|| anyhow!("unknown board type '{}' (use nano, uno or mega)", o.key))?;
    let settings = board
        .avr_dude_settings
        .clone()
        .ok_or_else(|| anyhow!("no flash settings for '{}'", o.key))?;
    if !matches!(settings.programmer.as_str(), "arduino" | "wiring") {
        bail!(
            "flashing '{}' boards (programmer {}) is not supported yet",
            o.key,
            settings.programmer
        );
    }
    let root = resolve_root(&o.root);
    let hex = match (&o.hex, &root) {
        (Some(h), _) => h.clone(),
        (None, Some(r)) => {
            let file = if o.reset {
                board.info.reset_firmware_file.clone()
            } else {
                let v = o
                    .version
                    .clone()
                    .unwrap_or_else(|| board.info.latest_firmware_version.clone());
                format!("{}_{}.hex", board.info.firmware_base_name, v.replace('.', "_"))
            };
            r.join("firmware").join(file)
        }
        (None, None) => bail!("no firmware found: run `mfx fetch-firmware`, or pass --hex / --mobiflight-dir"),
    };
    if !hex.is_file() {
        bail!("firmware file not found: {}", hex.display());
    }
    let (avrdude, conf) = match (&o.avrdude, &root) {
        (Some(a), _) => (a.clone(), None),
        (None, Some(r)) => {
            let bin =
                r.join("Arduino/hardware/tools/avr/bin")
                    .join(if cfg!(windows) { "avrdude.exe" } else { "avrdude" });
            if bin.is_file() && cfg!(windows) {
                (bin, Some(r.join("Arduino/hardware/tools/avr/etc/avrdude.conf")))
            } else {
                (PathBuf::from("avrdude"), None)
            }
        }
        (None, None) => (PathBuf::from("avrdude"), None),
    };
    Ok(Plan {
        avrdude,
        conf,
        hex,
        settings,
        reset_wait: Duration::from_millis(board.connection.delay_after_firmware_update),
    })
}

/// Describes what `flash` would run.
pub fn describe(o: &FlashOpts) -> Result<Vec<String>> {
    let p = plan(o)?;
    Ok(p.settings
        .baud_rates
        .iter()
        .map(|b| {
            format!(
                "{} {}",
                p.avrdude.display(),
                avrdude_args(&p.settings, p.conf.as_deref(), &o.port, b, &p.hex).join(" ")
            )
        })
        .collect())
}

fn run_with_timeout(cmd: &mut Command, limit: Duration) -> Result<bool> {
    let mut child = cmd
        .spawn()
        .context("cannot start avrdude (install it or pass --avrdude / run `mfx fetch-firmware`)")?;
    let start = Instant::now();
    loop {
        if let Some(st) = child.try_wait()? {
            return Ok(st.success());
        }
        if start.elapsed() > limit {
            child.kill().ok();
            child.wait().ok();
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Flashes the board, trying each configured baud rate. For MobiFlight firmware, reads the
/// board back afterwards and returns its identity.
pub fn flash(o: &FlashOpts) -> Result<Option<crate::board::BoardInfo>> {
    let p = plan(o)?;
    let limit = Duration::from_millis(p.settings.timeout.max(30_000));
    let mut ok = false;
    for baud in &p.settings.baud_rates {
        let mut c = Command::new(&p.avrdude);
        c.args(avrdude_args(&p.settings, p.conf.as_deref(), &o.port, baud, &p.hex));
        if run_with_timeout(&mut c, limit)? {
            ok = true;
            break;
        }
    }
    if !ok {
        bail!(
            "avrdude failed on {} (wrong --type? board in use by another program?)",
            o.port
        );
    }
    if o.reset {
        return Ok(None);
    }
    std::thread::sleep(p.reset_wait + Duration::from_secs(2));
    Ok(Some(crate::board::layout::read(&o.port)?.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nano_settings_come_from_board_definition() {
        let b = defs::by_key("nano").unwrap();
        let s = b.avr_dude_settings.unwrap();
        assert_eq!((s.device.as_str(), s.programmer.as_str()), ("atmega328p", "arduino"));
        assert_eq!(s.baud_rates, ["115200", "57600"]);
        assert_eq!(b.info.firmware_base_name, "mobiflight_nano");
    }

    #[test]
    fn avrdude_command_line() {
        let s = defs::by_key("uno").unwrap().avr_dude_settings.unwrap();
        let a = avrdude_args(&s, None, "/dev/ttyUSB0", "115200", Path::new("fw.hex"));
        let expected: Vec<String> = "-p atmega328p -c arduino -P /dev/ttyUSB0 -b 115200 -D -U flash:w:fw.hex:i"
            .split(' ')
            .map(String::from)
            .collect();
        if cfg!(windows) {
            assert!(a.contains(&"\\\\.\\/dev/ttyUSB0".to_string()));
        } else {
            assert_eq!(a, expected);
        }
    }

    #[test]
    fn micro_is_rejected() {
        let o = FlashOpts {
            port: "COM9".into(),
            key: "micro".into(),
            hex: Some(PathBuf::from("Cargo.toml")),
            ..Default::default()
        };
        assert!(plan(&o).unwrap_err().to_string().contains("not supported"));
    }
}
