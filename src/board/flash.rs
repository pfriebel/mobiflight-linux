//! Installing MobiFlight firmware on a blank board with `avrdude`, as MobiFlight Connector does.
//! Firmware `.hex` files come from a MobiFlight Connector release (`mfx fetch-firmware`), cached
//! per release so the firmware can match the Connector version used on Windows, or from an
//! existing install (`--mobiflight-dir`).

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
    /// Firmware version; defaults to the one `release` ships.
    pub version: Option<String>,
    /// MobiFlight Connector release to take the firmware from; defaults to [`DEFAULT_RELEASE`].
    pub release: Option<String>,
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

/// Full path of an executable found on `PATH`.
fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Where a downloaded MobiFlight Connector release is kept.
pub fn release_dir(release: &str) -> PathBuf {
    let dir = cache_dir().join(release);
    // mfx before per-release folders unpacked DEFAULT_RELEASE straight into the cache folder.
    if release == DEFAULT_RELEASE && !dir.join("firmware").is_dir() && cache_dir().join("firmware").is_dir() {
        return cache_dir();
    }
    dir
}

/// Releases already downloaded, newest first.
pub fn downloaded_releases() -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(cache_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("firmware").is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    if cache_dir().join("firmware").is_dir() && !out.iter().any(|r| r == DEFAULT_RELEASE) {
        out.push(DEFAULT_RELEASE.to_string());
    }
    sort_releases(&mut out);
    out
}

/// Sorts version strings like `11.3.1.5` newest first.
pub fn sort_releases(v: &mut [String]) {
    let key = |s: &String| -> Vec<u64> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    v.sort_by_key(|s| std::cmp::Reverse(key(s)));
}

/// Firmware version a downloaded release installs on boards of family `key`, read from the
/// release's own board definitions (what MobiFlight Connector of that version expects).
pub fn release_firmware_version(dir: &Path, key: &str) -> Option<String> {
    let base = format!("mobiflight_{}", key.to_lowercase());
    std::fs::read_dir(dir.join("Boards"))
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".board.json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|s| serde_json::from_str::<defs::Board>(&s).ok())
        .find(|b| b.info.firmware_base_name == base)
        .map(|b| b.info.latest_firmware_version)
        .filter(|v| !v.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub prerelease: bool,
    /// Publication date, `YYYY-MM-DD`.
    pub date: String,
}

/// Recent MobiFlight Connector releases on GitHub, newest first.
pub fn list_releases() -> Result<Vec<Release>> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "https://api.github.com/repos/MobiFlight/MobiFlight-Connector/releases?per_page=40",
        ])
        .output()
        .context("cannot run curl")?;
    if !out.status.success() {
        bail!(
            "cannot list MobiFlight releases: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_releases(&String::from_utf8_lossy(&out.stdout))
}

fn parse_releases(json: &str) -> Result<Vec<Release>> {
    let v: serde_json::Value = serde_json::from_str(json).context("unexpected reply from GitHub")?;
    let list = v.as_array().ok_or_else(|| anyhow!("unexpected reply from GitHub"))?;
    Ok(list
        .iter()
        .filter(|r| {
            r["assets"].as_array().is_some_and(|a| {
                a.iter()
                    .any(|a| a["name"].as_str().is_some_and(|n| n.ends_with(".zip")))
            })
        })
        .filter_map(|r| {
            Some(Release {
                version: r["tag_name"].as_str()?.to_string(),
                prerelease: r["prerelease"].as_bool().unwrap_or(false),
                date: r["published_at"].as_str().unwrap_or("").chars().take(10).collect(),
            })
        })
        .collect())
}

fn resolve_root(opt: &Option<PathBuf>, release: &str) -> Option<PathBuf> {
    opt.clone()
        .or_else(|| std::env::var_os("MFX_MOBIFLIGHT_DIR").map(PathBuf::from))
        .or_else(|| Some(release_dir(release)))
        .filter(|p| p.join("firmware").is_dir())
}

/// Downloads a MobiFlight Connector release into `dir`, keeping only the firmware and board
/// definitions (plus the bundled avrdude on Windows).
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
        Command::new("tar")
            .arg("-xf")
            .arg(&zip)
            .arg("-C")
            .arg(dir)
            .args(["firmware", "Boards", "Arduino/hardware/tools/avr"])
            .status()
    } else {
        Command::new("unzip")
            .args(["-oq"])
            .arg(&zip)
            .args(["firmware/*", "Boards/*"])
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
    let release = o.release.as_deref().unwrap_or(DEFAULT_RELEASE);
    let root = resolve_root(&o.root, release);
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
    // Checked before the firmware file: installing avrdude happens outside mfx.
    if o.avrdude.is_none() && conf.is_none() && find_in_path("avrdude").is_none() {
        bail!("avrdude is not installed: run `sudo apt install avrdude` (or your distribution's package)");
    }
    let hex = match (&o.hex, &root) {
        (Some(h), _) => h.clone(),
        (None, Some(r)) => {
            let file = if o.reset {
                board.info.reset_firmware_file.clone()
            } else {
                let v = o
                    .version
                    .clone()
                    .or_else(|| release_firmware_version(r, &o.key))
                    .unwrap_or_else(|| board.info.latest_firmware_version.clone());
                format!("{}_{}.hex", board.info.firmware_base_name, v.replace('.', "_"))
            };
            r.join("firmware").join(file)
        }
        (None, None) => bail!(
            "no firmware found for MobiFlight {release}: run `mfx fetch-firmware --release {release}`, \
             or pass --hex / --mobiflight-dir"
        ),
    };
    if !hex.is_file() {
        bail!("firmware file not found: {}", hex.display());
    }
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
    fn release_versions_sort_newest_first() {
        let mut v: Vec<String> = ["11.2.0", "11.3.1", "11.3.1.5", "9.9", "11.10.0"]
            .map(String::from)
            .to_vec();
        sort_releases(&mut v);
        assert_eq!(v, ["11.10.0", "11.3.1.5", "11.3.1", "11.2.0", "9.9"]);
    }

    #[test]
    fn parses_github_release_list() {
        let json = r#"[
            {"tag_name":"11.3.1.5","prerelease":true,"published_at":"2026-11-28T10:00:00Z",
             "assets":[{"name":"MobiFlightConnector-11.3.1.5.zip"}]},
            {"tag_name":"11.3.1","prerelease":false,"published_at":"2026-10-06T10:00:00Z",
             "assets":[{"name":"MobiFlightConnector-11.3.1.zip"}]},
            {"tag_name":"docs","prerelease":false,"published_at":"2026-01-01T00:00:00Z","assets":[]}
        ]"#;
        let r = parse_releases(json).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(
            r[1],
            Release {
                version: "11.3.1".into(),
                prerelease: false,
                date: "2026-10-06".into()
            }
        );
        assert!(r[0].prerelease);
    }

    #[test]
    fn firmware_version_comes_from_the_release() {
        let dir = std::env::temp_dir().join(format!("mfx-release-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Boards")).unwrap();
        let nano = include_str!("../../boards/arduino_nano.board.json").replace("\"3.1.4\"", "\"3.2.0\"");
        std::fs::write(dir.join("Boards/arduino_nano.board.json"), nano).unwrap();
        assert_eq!(release_firmware_version(&dir, "nano").as_deref(), Some("3.2.0"));
        assert_eq!(release_firmware_version(&dir, "mega"), None);
        std::fs::remove_dir_all(&dir).unwrap();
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
