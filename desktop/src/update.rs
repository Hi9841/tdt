//! Check GitHub for updates. Windows installs a verified setup; Linux opens
//! the release so the user can upgrade with their package manager.

#[cfg(windows)]
use std::io::{Read, Write};
#[cfg(windows)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
#[cfg(windows)]
use sha2::Digest;

/// Fixed at compile time, so a release build cannot be redirected at runtime.
const REPO: &str = match option_env!("TDT_UPDATE_REPO") {
    Some(repo) => repo,
    None => "Hi9841/tdt",
};
#[cfg(windows)]
const ASSET: &str = "TDT-Setup.exe";
/// Automatic checks (start, every hour, panel open) run at most this often.
const AUTO_CHECK_EVERY: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading {
        done: u64,
        total: u64,
    },
    /// Setup is running. TDT quits so that setup can replace it.
    Installing,
    Failed(String),
}

impl UpdatePhase {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    url: String,
    #[cfg(windows)]
    size: u64,
    /// Lowercase hex. A release without one is never offered.
    #[cfg(windows)]
    sha256: String,
}

impl Release {
    /// A frozen release for the preview captures.
    pub fn preview(version: &str) -> Self {
        Self {
            version: version.into(),
            url: String::new(),
            #[cfg(windows)]
            size: 7_900_000,
            #[cfg(windows)]
            sha256: String::new(),
        }
    }

    #[cfg(target_os = "linux")]
    pub fn downloads_url(&self) -> &str {
        &self.url
    }
}

#[derive(serde::Deserialize)]
struct GitHubRelease {
    tag_name: String,
    assets: Vec<GitHubAsset>,
    #[cfg(target_os = "linux")]
    draft: bool,
    #[cfg(target_os = "linux")]
    prerelease: bool,
}

#[derive(serde::Deserialize)]
struct GitHubAsset {
    name: String,
    #[cfg(windows)]
    browser_download_url: String,
    size: u64,
    /// `sha256:<hex>`, which GitHub computes for each uploaded asset.
    #[cfg(windows)]
    digest: Option<String>,
    #[cfg(target_os = "linux")]
    state: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn updates_disabled() -> bool {
    matches!(
        std::env::var("TDT_DISABLE_UPDATES")
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref(),
        Ok("1" | "true" | "yes" | "on")
    )
}

const FIRST_CHECK_AFTER: Duration = Duration::from_secs(8);
const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// The Settings text of the automatic checks: `FIRST_CHECK_AFTER`,
/// `CHECK_EVERY`, and the check when the panel opens.
pub const AUTOMATIC_SCHEDULE: &str = "At start, every hour, and when Settings opens.";

/// Checks soon after the start, then each `CHECK_EVERY`, while
/// `auto_checks` gives true. Opening the panel checks too (`AUTOMATIC_SCHEDULE`).
pub fn start_automatic_checks(
    cell: Arc<Mutex<UpdatePhase>>,
    auto_checks: impl Fn() -> bool + Send + 'static,
) {
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK_AFTER);
        loop {
            check(&cell, CheckKind::Automatic, auto_checks());
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// Who asked for an update check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckKind {
    /// The user pressed "Check for updates".
    Manual,
    /// TDT checks by itself, when it starts and when the panel opens.
    Automatic,
}

/// Starts one check. The phase changes on the calling thread, so a second
/// call finds it busy; the network work runs on a new thread. A manual
/// check always runs and shows its errors. An automatic check runs only when
/// the last one is `AUTO_CHECK_EVERY` old, and a failure keeps the previous
/// state. `auto_checks` is the "Check for updates automatically" setting; a
/// manual check runs when it is off.
pub fn check(cell: &Arc<Mutex<UpdatePhase>>, kind: CheckKind, auto_checks: bool) {
    let manual = kind == CheckKind::Manual;
    if updates_disabled() || (!manual && !auto_checks) {
        return;
    }
    let previous = {
        let mut phase = cell.lock();
        if phase.is_busy() || !claim_check_slot(kind) {
            return;
        }
        std::mem::replace(&mut *phase, UpdatePhase::Checking)
    };
    let cell = Arc::clone(cell);
    std::thread::spawn(move || {
        let next = match latest_release() {
            Ok(Some(release)) => UpdatePhase::Available(release),
            Ok(None) => UpdatePhase::UpToDate,
            Err(error) if kind == CheckKind::Manual => UpdatePhase::Failed(error),
            Err(error) => {
                voice_stt_desktop::log::note(&format!(
                    "The automatic update check failed: {error}"
                ));
                previous
            }
        };
        *cell.lock() = next;
    });
}

/// Downloads the available release on a new thread and starts its setup.
/// On success the phase becomes `Installing`, and the main loop quits TDT.
#[cfg(windows)]
pub fn install(cell: &Arc<Mutex<UpdatePhase>>) {
    let release = {
        let mut phase = cell.lock();
        let UpdatePhase::Available(release) = &*phase else {
            return;
        };
        let release = release.clone();
        *phase = UpdatePhase::Downloading {
            done: 0,
            total: release.size,
        };
        release
    };
    let cell = Arc::clone(cell);
    std::thread::spawn(move || {
        let result = download(&release, |done| {
            *cell.lock() = UpdatePhase::Downloading {
                done,
                total: release.size,
            };
        })
        .and_then(|setup| {
            std::process::Command::new(&setup)
                .arg("/S")
                .spawn()
                .map(drop)
                .map_err(|e| format!("Could not start the update: {e}"))
        });
        *cell.lock() = match result {
            Ok(()) => UpdatePhase::Installing,
            Err(error) => UpdatePhase::Failed(error),
        };
    });
}

fn claim_check_slot(kind: CheckKind) -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock();
    if kind == CheckKind::Automatic && last.is_some_and(|at| at.elapsed() < AUTO_CHECK_EVERY) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

fn fetch_releases(endpoint: &str) -> Result<Option<ureq::Response>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases{endpoint}");
    match agent(Duration::from_secs(15))
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => Ok(Some(response)),
        // No published release yet.
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Status(403 | 429, _)) => {
            Err("GitHub is busy. Try again in a few minutes.".into())
        }
        Err(_) => Err("Could not reach GitHub. Check your connection.".into()),
    }
}

#[cfg(windows)]
fn latest_release() -> Result<Option<Release>, String> {
    let Some(response) = fetch_releases("/latest")? else {
        return Ok(None);
    };
    let release: GitHubRelease = response
        .into_json()
        .map_err(|_| "GitHub sent an unexpected answer.".to_string())?;
    let version = release.tag_name.trim().trim_start_matches(['v', 'V']);
    if !is_newer(version, current_version()) {
        return Ok(None);
    }
    // A release that is still uploading has no setup yet.
    let Some(asset) = release.assets.into_iter().find(|a| a.name == ASSET) else {
        return Ok(None);
    };
    // No digest, no install: size and the MZ header prove nothing.
    let Some(sha256) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64)
        .map(str::to_ascii_lowercase)
    else {
        return Err("GitHub did not send the update's checksum. Try again later.".into());
    };
    Ok(Some(Release {
        version: version.to_string(),
        url: asset.browser_download_url,
        size: asset.size,
        sha256,
    }))
}

#[cfg(target_os = "linux")]
fn latest_release() -> Result<Option<Release>, String> {
    let releases = fetch_releases("?per_page=100")?
        .map(|response| response.into_json::<Vec<GitHubRelease>>())
        .transpose()
        .map_err(|_| "GitHub sent an unexpected answer.")?
        .unwrap_or_default();
    linux_release(releases, current_version())
}

#[cfg(target_os = "linux")]
fn linux_release(releases: Vec<GitHubRelease>, current: &str) -> Result<Option<Release>, String> {
    fn version(raw: &str) -> Option<[u64; 3]> {
        let mut parts = raw.split('.');
        let mut numbers = [0; 3];
        for number in &mut numbers {
            let part = parts.next()?;
            if !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            *number = part.parse().ok()?;
        }
        parts.next().is_none().then_some(numbers)
    }

    let current = version(current).ok_or("Unexpected current TDT version.")?;
    let (latest, release) = releases
        .into_iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| {
            let tag = &release.tag_name;
            let number = tag.trim_start_matches(['v', 'V']);
            let parsed = version(number)?;
            let archive = format!("tdt-{number}-linux-{}.tar.gz", std::env::consts::ARCH);
            release
                .assets
                .iter()
                .any(|asset| asset.name == archive && asset.state == "uploaded" && asset.size > 0)
                .then(|| {
                    (
                        parsed,
                        Release {
                            version: number.to_string(),
                            url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
                        },
                    )
                })
        })
        .max_by_key(|(number, _)| *number)
        .ok_or("No compatible Linux release found.")?;
    Ok((latest > current).then_some(release))
}

#[cfg(windows)]
fn download(release: &Release, mut on_progress: impl FnMut(u64)) -> Result<PathBuf, String> {
    let failed = |e: &dyn std::fmt::Display| format!("Download failed: {e}");
    let path = std::env::temp_dir().join(format!("TDT-Setup-{}.exe", release.version));
    let response = agent(Duration::from_secs(10 * 60))
        .get(&release.url)
        .set("Accept", "application/octet-stream")
        .call()
        .map_err(|e| failed(&e))?;
    let mut reader = response.into_reader();
    let mut file = std::fs::File::create(&path).map_err(|e| failed(&e))?;
    let mut hasher = sha2::Sha256::new();
    let mut chunk = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut head = [0u8; 2];
    loop {
        let read = reader.read(&mut chunk).map_err(|e| failed(&e))?;
        if read == 0 {
            break;
        }
        if done == 0 && read >= 2 {
            head.copy_from_slice(&chunk[..2]);
        }
        hasher.update(&chunk[..read]);
        file.write_all(&chunk[..read]).map_err(|e| failed(&e))?;
        done += read as u64;
        on_progress(done);
    }
    drop(file);

    let hash = format!("{:x}", hasher.finalize());
    let problem = if done != release.size {
        Some("The download is incomplete. Try again.")
    } else if release.sha256 != hash {
        Some("The download failed its integrity check. Try again.")
    } else if &head != b"MZ" {
        Some("The download is not a Windows program.")
    } else {
        None
    };
    if let Some(problem) = problem {
        let _ = std::fs::remove_file(&path);
        return Err(problem.into());
    }
    Ok(path)
}

#[cfg(windows)]
fn is_newer(latest: &str, current: &str) -> bool {
    fn parse(raw: &str) -> Option<(u64, u64, u64)> {
        let mut parts = raw.split(['.', '-', '+']);
        Some((
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next().unwrap_or("0").parse().ok()?,
        ))
    }
    matches!((parse(latest), parse(current)), (Some(l), Some(c)) if l > c)
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(timeout)
        .user_agent(&format!(
            "TDT/{} (+https://github.com/{REPO})",
            current_version()
        ))
        .build()
}

/// Deletes the setup that an earlier update downloaded.
#[cfg(windows)]
pub fn remove_downloaded_setups() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("TDT-Setup-") && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn release(tag: &str, names: &[&str]) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: names
                .iter()
                .map(|name| GitHubAsset {
                    name: (*name).into(),
                    size: 1024,
                    state: "uploaded".into(),
                })
                .collect(),
        }
    }

    fn packaged(tag: &str) -> GitHubRelease {
        let number = tag.trim_start_matches('v');
        release(
            tag,
            &[&format!(
                "tdt-{number}-linux-{}.tar.gz",
                std::env::consts::ARCH
            )],
        )
    }

    #[test]
    fn selects_the_newest_published_linux_release() {
        let mut draft = packaged("v0.9.25");
        draft.draft = true;
        let mut prerelease = packaged("v0.9.24");
        prerelease.prerelease = true;
        let mut incomplete = packaged("v0.9.23");
        incomplete.assets[0].state = "new".into();
        let update = linux_release(
            vec![
                release("macos-v0.9.26", &["TDT.dmg"]),
                draft,
                prerelease,
                incomplete,
                release("0.9.22", &["TDT-Setup.exe"]),
                packaged("0.9.19"),
                packaged("v0.9.20"),
            ],
            "0.9.9",
        )
        .unwrap()
        .unwrap();
        assert_eq!(update.version, "0.9.20");
        assert_eq!(
            update.downloads_url(),
            format!("https://github.com/{REPO}/releases/tag/v0.9.20")
        );
    }

    #[test]
    fn never_offers_an_older_or_incompatible_linux_package() {
        assert_eq!(
            linux_release(vec![packaged("0.9.19")], "0.9.20").unwrap(),
            None
        );
        assert_eq!(
            linux_release(vec![packaged("v0.9.20")], "0.9.20").unwrap(),
            None
        );
        assert!(linux_release(vec![release("v0.9.21", &["TDT-Setup.exe"])], "0.9.20").is_err());
    }
}
