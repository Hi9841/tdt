//! Check GitHub for updates. Windows installs a verified setup; Linux
//! downloads and verifies the matching package (RPM, DEB, Arch, or portable
//! archive) and installs it in-app, falling back to the release page when no
//! supported package manager or privilege helper is present.

use std::io::{Read, Write};
#[cfg(any(not(target_os = "macos"), test))]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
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
    /// Setup or package installer is running. On Windows TDT quits immediately
    /// so Setup can replace TDT.exe; on Linux TDT waits for the installer to
    /// finish so a cancelled password prompt keeps the app open.
    Installing,
    /// Linux update finished installing; the main loop releases the instance
    /// lock and starts the new binary.
    #[cfg(target_os = "linux")]
    ReadyToRestart(PathBuf),
    Failed(String),
}

impl UpdatePhase {
    pub fn is_busy(&self) -> bool {
        self.is_loading() || matches!(self, Self::Downloading { .. })
    }

    pub fn is_loading(&self) -> bool {
        #[cfg(target_os = "linux")]
        if matches!(self, Self::ReadyToRestart(_)) {
            return true;
        }
        matches!(self, Self::Checking | Self::Installing)
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinuxInstallKind {
    Rpm,
    Deb,
    Pacman,
    Portable(PathBuf),
    BrowserOnly,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPackage {
    pub url: String,
    pub size: u64,
    /// Lowercase 64-character hex SHA-256 from GitHub's asset digest.
    pub sha256: String,
    pub kind: LinuxInstallKind,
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
    #[cfg(any(target_os = "linux", test))]
    package: Option<LinuxPackage>,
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
            #[cfg(any(target_os = "linux", test))]
            package: None,
        }
    }

    pub fn can_install(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.package.is_some();
        #[cfg(not(target_os = "linux"))]
        cfg!(windows)
    }

    #[cfg(not(windows))]
    pub fn downloads_url(&self) -> &str {
        &self.url
    }
}

#[derive(serde::Deserialize)]
struct GitHubRelease {
    tag_name: String,
    assets: Vec<GitHubAsset>,
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    #[serde(default)]
    draft: bool,
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    #[serde(default)]
    prerelease: bool,
}

#[derive(serde::Deserialize)]
struct GitHubAsset {
    name: String,
    #[cfg(any(not(target_os = "macos"), test))]
    browser_download_url: String,
    size: u64,
    /// `sha256:<hex>`, which GitHub computes for each uploaded asset.
    digest: Option<String>,
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    #[serde(default)]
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

pub mod engine;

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
    crate::hotkey::wake_loop();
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
        crate::hotkey::wake_loop();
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
    crate::hotkey::wake_loop();
    let cell = Arc::clone(cell);
    std::thread::spawn(move || {
        let result = download_windows(&release, |done| {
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
        crate::hotkey::wake_loop();
    });
}

/// Downloads, verifies, and installs the matching Linux package on a new thread.
#[cfg(target_os = "linux")]
pub fn install(cell: &Arc<Mutex<UpdatePhase>>) {
    let (release, pkg) = {
        let mut phase = cell.lock();
        let UpdatePhase::Available(release) = &*phase else {
            return;
        };
        let Some(pkg) = release.package.clone() else {
            return;
        };
        let release = release.clone();
        *phase = UpdatePhase::Downloading {
            done: 0,
            total: pkg.size,
        };
        (release, pkg)
    };
    crate::hotkey::wake_loop();
    let cell = Arc::clone(cell);
    std::thread::spawn(move || {
        let mut last_wake = Instant::now();
        let downloaded = download_linux(&release.version, &pkg, |done| {
            *cell.lock() = UpdatePhase::Downloading {
                done,
                total: pkg.size,
            };
            if last_wake.elapsed() >= Duration::from_millis(100) {
                crate::hotkey::wake_loop();
                last_wake = Instant::now();
            }
        });
        let (stage_dir, file_path) = match downloaded {
            Ok(paths) => paths,
            Err(error) => {
                *cell.lock() = UpdatePhase::Failed(error);
                crate::hotkey::wake_loop();
                return;
            }
        };
        *cell.lock() = UpdatePhase::Installing;
        crate::hotkey::wake_loop();

        let next = match apply_linux_package(&pkg.kind, &file_path) {
            LinuxInstallOutcome::Installed(exe) => UpdatePhase::ReadyToRestart(exe),
            LinuxInstallOutcome::Cancelled => UpdatePhase::Available(release),
            LinuxInstallOutcome::Failed(error) => UpdatePhase::Failed(error),
        };
        let _ = std::fs::remove_dir_all(&stage_dir);
        *cell.lock() = next;
        crate::hotkey::wake_loop();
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

fn fetch_releases(endpoint: &str) -> Result<Option<ureq::http::Response<ureq::Body>>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases{endpoint}");
    match agent(Duration::from_secs(15))
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => Ok(Some(response)),
        // No published release yet.
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(ureq::Error::StatusCode(403 | 429)) => {
            Err("GitHub is busy. Try again in a few minutes.".into())
        }
        Err(_) => Err("Could not reach GitHub. Check your connection.".into()),
    }
}

fn parse_sha256_digest(digest: Option<&str>) -> Option<String> {
    digest
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

#[cfg(windows)]
fn latest_release() -> Result<Option<Release>, String> {
    let Some(response) = fetch_releases("/latest")? else {
        return Ok(None);
    };
    let release: GitHubRelease = response
        .into_body()
        .read_json()
        .map_err(|_| "GitHub sent an unexpected answer.".to_string())?;
    windows_release(release, current_version())
}

#[cfg(windows)]
fn windows_release(release: GitHubRelease, current: &str) -> Result<Option<Release>, String> {
    let version = release.tag_name.trim().trim_start_matches(['v', 'V']);
    if !is_newer(version, current) {
        return Ok(None);
    }
    // A release that is still uploading has no setup yet.
    let Some(asset) = release.assets.into_iter().find(|a| a.name == ASSET) else {
        return Ok(None);
    };
    // No digest, no install: size and the MZ header prove nothing.
    let Some(sha256) = parse_sha256_digest(asset.digest.as_deref()) else {
        return Err("GitHub did not send the update's checksum. Try again later.".into());
    };
    Ok(Some(Release {
        version: version.to_string(),
        url: asset.browser_download_url,
        size: asset.size,
        sha256,
        #[cfg(test)]
        package: None,
    }))
}

#[cfg(not(windows))]
fn latest_release() -> Result<Option<Release>, String> {
    let releases = fetch_releases("?per_page=100")?
        .map(|response| response.into_body().read_json::<Vec<GitHubRelease>>())
        .transpose()
        .map_err(|_| "GitHub sent an unexpected answer.")?
        .unwrap_or_default();
    let arch = std::env::consts::ARCH;
    #[cfg(target_os = "linux")]
    return linux_release(
        releases,
        current_version(),
        arch,
        &detect_linux_install_kind(),
    );
    #[cfg(target_os = "macos")]
    macos_release(releases, current_version(), arch)
}

#[cfg(any(not(windows), test))]
impl GitHubRelease {
    fn uploaded(&self, name: &str) -> Option<&GitHubAsset> {
        self.assets
            .iter()
            .find(|a| a.name == name && a.state == "uploaded" && a.size > 0)
    }
}

#[cfg(any(not(windows), test))]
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

#[cfg(any(not(windows), test))]
fn newest_compatible(
    releases: Vec<GitHubRelease>,
    current: [u64; 3],
    platform: &str,
    tag_prefix: &str,
    archive: impl Fn(&str) -> String,
) -> Result<Option<(Release, GitHubRelease)>, String> {
    let (latest, number, release) = releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| {
            let tag = r.tag_name.strip_prefix(tag_prefix).unwrap_or(&r.tag_name);
            let number = tag.trim_start_matches(['v', 'V']);
            let parsed = version(number)?;
            r.uploaded(&archive(number))?;
            Some((parsed, number.to_owned(), r))
        })
        .max_by_key(|(parsed, ..)| *parsed)
        .ok_or_else(|| format!("No compatible {platform} release found."))?;
    Ok((latest > current).then(|| {
        (
            Release {
                version: number,
                url: format!(
                    "https://github.com/{REPO}/releases/tag/{}",
                    release.tag_name
                ),
                #[cfg(windows)]
                size: 0,
                #[cfg(windows)]
                sha256: String::new(),
                #[cfg(any(target_os = "linux", test))]
                package: None,
            },
            release,
        )
    }))
}

#[cfg(any(target_os = "linux", test))]
fn linux_asset_name(number: &str, arch: &str, kind: &LinuxInstallKind) -> Option<String> {
    match kind {
        LinuxInstallKind::Rpm if arch == "x86_64" => Some(format!("tdt-{number}-1.x86_64.rpm")),
        LinuxInstallKind::Deb if arch == "x86_64" => Some(format!("tdt_{number}-1_amd64.deb")),
        LinuxInstallKind::Pacman if arch == "x86_64" => {
            Some(format!("tdt-{number}-1-x86_64.pkg.tar.zst"))
        }
        LinuxInstallKind::Portable(_) => Some(format!("tdt-{number}-linux-{arch}.tar.gz")),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_release(
    releases: Vec<GitHubRelease>,
    current: &str,
    arch: &str,
    kind: &LinuxInstallKind,
) -> Result<Option<Release>, String> {
    let current = version(current).ok_or("Unexpected current TDT version.")?;
    let Some((mut release, source)) = newest_compatible(releases, current, "Linux", "", |n| {
        format!("tdt-{n}-linux-{arch}.tar.gz")
    })?
    else {
        return Ok(None);
    };
    release.package = linux_asset_name(&release.version, arch, kind).and_then(|name| {
        let asset = source.uploaded(&name)?;
        Some(LinuxPackage {
            url: asset.browser_download_url.clone(),
            size: asset.size,
            sha256: parse_sha256_digest(asset.digest.as_deref())?,
            kind: kind.clone(),
        })
    });
    Ok(Some(release))
}

#[cfg(any(target_os = "macos", test))]
fn macos_release(
    releases: Vec<GitHubRelease>,
    current: &str,
    arch: &str,
) -> Result<Option<Release>, String> {
    let current = version(current).ok_or("Unexpected current TDT version.")?;
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => return Ok(None),
    };
    let latest = newest_compatible(releases, current, "macOS", "macos-", |n| {
        format!("TDT-{n}-macos-{arch}.dmg")
    })?;
    Ok(latest.map(|(release, _)| release))
}

fn download_verified(
    url: &str,
    expected_size: u64,
    expected_sha256: &str,
    path: &std::path::Path,
    mut on_progress: impl FnMut(u64),
) -> Result<[u8; 2], String> {
    let failed = |e: &dyn std::fmt::Display| format!("Download failed: {e}");
    let response = agent(Duration::from_secs(10 * 60))
        .get(url)
        .header("Accept", "application/octet-stream")
        .call()
        .map_err(|e| failed(&e))?;
    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create(path).map_err(|e| failed(&e))?;
    let mut hasher = sha2::Sha256::new();
    let mut chunk = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut head = [0u8; 2];
    let mut head_filled = 0usize;
    loop {
        let read = reader.read(&mut chunk).map_err(|e| failed(&e))?;
        if read == 0 {
            break;
        }
        // The first bytes can arrive split across reads; fill the head
        // until it holds two bytes or the stream ends.
        if head_filled < head.len() {
            let take = (head.len() - head_filled).min(read);
            head[head_filled..head_filled + take].copy_from_slice(&chunk[..take]);
            head_filled += take;
        }
        if done + read as u64 > expected_size {
            return Err("Download exceeds expected size.".into());
        }
        hasher.update(&chunk[..read]);
        file.write_all(&chunk[..read]).map_err(|e| failed(&e))?;
        done += read as u64;
        on_progress(done);
    }
    drop(file);

    let hash = voice_stt_desktop::sha256_hex(hasher);
    let problem = if done != expected_size {
        Some("The download is incomplete. Try again.")
    } else if expected_sha256 != hash {
        Some("The download failed its integrity check. Try again.")
    } else {
        None
    };
    if let Some(problem) = problem {
        let _ = std::fs::remove_file(path);
        return Err(problem.into());
    }
    Ok(head)
}

#[cfg(windows)]
fn download_windows(release: &Release, on_progress: impl FnMut(u64)) -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(format!("TDT-Setup-{}.exe", release.version));
    let head = download_verified(
        &release.url,
        release.size,
        &release.sha256,
        &path,
        on_progress,
    )?;
    if &head != b"MZ" {
        let _ = std::fs::remove_file(&path);
        return Err("The download is not a Windows program.".into());
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn download_linux(
    version: &str,
    pkg: &LinuxPackage,
    on_progress: impl FnMut(u64),
) -> Result<(PathBuf, PathBuf), String> {
    use std::os::unix::fs::PermissionsExt;

    let stage_dir =
        std::env::temp_dir().join(format!("tdt-update-{version}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage_dir);
    std::fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("Could not prepare update folder: {e}"))?;
    let _ = std::fs::set_permissions(&stage_dir, std::fs::Permissions::from_mode(0o755));
    let filename = linux_asset_name(version, std::env::consts::ARCH, &pkg.kind)
        .unwrap_or_else(|| format!("tdt-{version}.pkg"));
    let file_path = stage_dir.join(filename);
    if let Err(error) = download_verified(&pkg.url, pkg.size, &pkg.sha256, &file_path, on_progress)
    {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(error);
    }
    let _ = std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o644));
    Ok((stage_dir, file_path))
}

#[cfg(target_os = "linux")]
enum LinuxInstallOutcome {
    Installed(PathBuf),
    Cancelled,
    Failed(String),
}

#[cfg(target_os = "linux")]
fn apply_linux_package(
    kind: &LinuxInstallKind,
    file_path: &std::path::Path,
) -> LinuxInstallOutcome {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    match kind {
        LinuxInstallKind::Rpm | LinuxInstallKind::Deb | LinuxInstallKind::Pacman => {
            let mut cmd = Command::new("pkexec");
            match kind {
                LinuxInstallKind::Rpm => {
                    cmd.args(["dnf", "install", "-y"]).arg(file_path);
                }
                LinuxInstallKind::Deb => {
                    cmd.args(["apt-get", "install", "-y"]).arg(file_path);
                }
                LinuxInstallKind::Pacman => {
                    cmd.args(["pacman", "-U", "--noconfirm"]).arg(file_path);
                }
                _ => unreachable!(),
            }
            match cmd.status() {
                Ok(status) if status.success() => {
                    let relaunch =
                        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/bin/tdt"));
                    LinuxInstallOutcome::Installed(relaunch)
                }
                Ok(status) if status.code() == Some(126) => LinuxInstallOutcome::Cancelled,
                Ok(status) => LinuxInstallOutcome::Failed(format!(
                    "Package install exited with status {}.",
                    status.code().unwrap_or(-1)
                )),
                Err(error) => {
                    LinuxInstallOutcome::Failed(format!("Could not start the installer: {error}"))
                }
            }
        }
        LinuxInstallKind::Portable(exe_path) => {
            let output = match Command::new("tar")
                .arg("-xOzf")
                .arg(file_path)
                .arg("usr/bin/tdt")
                .output()
            {
                Ok(output) => output,
                Err(error) => {
                    return LinuxInstallOutcome::Failed(format!(
                        "Could not extract the update archive: {error}"
                    ));
                }
            };
            if !output.status.success() || output.stdout.is_empty() {
                return LinuxInstallOutcome::Failed(
                    "Could not extract TDT from the update archive.".into(),
                );
            }
            let Some(parent) = exe_path.parent() else {
                return LinuxInstallOutcome::Failed("Could not locate TDT's folder.".into());
            };
            let staged = parent.join(format!(".tdt-update-{}.tmp", std::process::id()));
            if let Err(error) = std::fs::write(&staged, &output.stdout)
                .and_then(|()| {
                    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
                })
                .and_then(|()| std::fs::rename(&staged, exe_path))
            {
                let _ = std::fs::remove_file(&staged);
                return LinuxInstallOutcome::Failed(format!("Could not replace TDT: {error}"));
            }
            LinuxInstallOutcome::Installed(exe_path.clone())
        }
        LinuxInstallKind::BrowserOnly => {
            LinuxInstallOutcome::Failed("Automatic install is not available here.".into())
        }
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_install_kind() -> LinuxInstallKind {
    let Ok(raw_exe) = std::env::current_exe() else {
        return LinuxInstallKind::BrowserOnly;
    };
    let exe = std::fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
    let exe_str = exe.to_string_lossy();
    if command_exists("pkexec") {
        if command_succeeds("rpm", &["-qf", exe_str.as_ref()]) && command_exists("dnf") {
            return LinuxInstallKind::Rpm;
        }
        if command_succeeds("dpkg", &["-S", exe_str.as_ref()]) && command_exists("apt-get") {
            return LinuxInstallKind::Deb;
        }
        if command_succeeds("pacman", &["-Qo", exe_str.as_ref()]) && command_exists("pacman") {
            return LinuxInstallKind::Pacman;
        }
    }
    if command_exists("tar") && parent_dir_writable(&exe) {
        return LinuxInstallKind::Portable(exe);
    }
    LinuxInstallKind::BrowserOnly
}

#[cfg(target_os = "linux")]
fn command_exists(program: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
    })
}

#[cfg(target_os = "linux")]
fn command_succeeds(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
fn parent_dir_writable(exe: &std::path::Path) -> bool {
    let Some(parent) = exe.parent() else {
        return false;
    };
    let probe = parent.join(format!(".tdt-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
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
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(timeout))
        .user_agent(format!(
            "TDT/{} (+https://github.com/{REPO})",
            current_version()
        ))
        .build()
        .into()
}

/// Deletes the setup or package folder that an earlier update downloaded.
pub fn remove_downloaded_setups() {
    #[cfg(any(windows, target_os = "linux"))]
    {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            #[cfg(windows)]
            if name.starts_with("TDT-Setup-") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(entry.path());
            }
            #[cfg(target_os = "linux")]
            if name.starts_with("tdt-update-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn asset(name: &str, digest: Option<&str>) -> GitHubAsset {
        GitHubAsset {
            name: name.into(),
            browser_download_url: format!("https://example.invalid/{name}"),
            size: 1024,
            digest: digest.map(str::to_string),
            state: "uploaded".into(),
        }
    }

    fn release(tag: &str, assets: Vec<GitHubAsset>) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets,
        }
    }

    #[test]
    fn engine_checks_only_accept_a_matching_verified_library() {
        use voice_stt_desktop::stt::runtime::asset_name;
        let name = asset_name();
        let digest = format!("sha256:{SAMPLE_SHA}");
        let check = |name: &str, digest: Option<&str>| {
            engine::select(release("v99.1.2", vec![asset(name, digest)]))
        };
        assert!(check("trit.zip", Some(&digest)).is_err());
        assert!(check(&name, None).is_err());
        assert!(matches!(
            check(&name, Some(&digest)),
            Ok(engine::Phase::Available(_))
        ));
        assert_eq!(
            engine::select(release("v0.0.1", vec![])),
            Ok(engine::Phase::Current)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_upgrade_requires_a_newer_setup_with_a_checksum() {
        let setup = || asset(ASSET, Some(&format!("sha256:{SAMPLE_SHA}")));
        let candidate = || release("v0.9.26", vec![asset("SHA256SUMS.txt", None), setup()]);
        let update = windows_release(candidate(), "0.9.25").unwrap().unwrap();
        assert_eq!(update.version, "0.9.26");
        assert_eq!(update.url, "https://example.invalid/TDT-Setup.exe");
        assert_eq!(update.sha256, SAMPLE_SHA);
        assert_eq!(windows_release(candidate(), "0.9.26").unwrap(), None);
        assert_eq!(windows_release(candidate(), "0.9.27").unwrap(), None);
        assert_eq!(
            windows_release(release("v0.9.26", vec![]), "0.9.25").unwrap(),
            None
        );
        for digest in [None, Some("sha256:bad")] {
            let incomplete = release("v0.9.26", vec![asset(ASSET, digest)]);
            assert!(windows_release(incomplete, "0.9.25").is_err());
        }
    }

    fn packaged(tag: &str) -> GitHubRelease {
        let number = tag.trim_start_matches('v');
        let digest = format!("sha256:{SAMPLE_SHA}");
        release(
            tag,
            vec![
                asset(&format!("tdt-{number}-linux-x86_64.tar.gz"), Some(&digest)),
                asset(&format!("tdt-{number}-1.x86_64.rpm"), Some(&digest)),
                asset(&format!("tdt_{number}-1_amd64.deb"), Some(&digest)),
                asset(&format!("tdt-{number}-1-x86_64.pkg.tar.zst"), Some(&digest)),
            ],
        )
    }

    #[test]
    fn selects_the_newest_published_linux_release_and_matching_package() {
        let mut draft = packaged("v0.9.25");
        draft.draft = true;
        let mut prerelease = packaged("v0.9.24");
        prerelease.prerelease = true;
        let mut incomplete = packaged("v0.9.23");
        incomplete.assets[0].state = "new".into();
        let update = linux_release(
            vec![
                release("macos-v0.9.26", vec![asset("TDT.dmg", None)]),
                draft,
                prerelease,
                incomplete,
                release("0.9.22", vec![asset("TDT-Setup.exe", None)]),
                packaged("0.9.19"),
                packaged("v0.9.21"),
            ],
            "0.9.20",
            "x86_64",
            &LinuxInstallKind::Rpm,
        )
        .unwrap()
        .unwrap();
        assert_eq!(update.version, "0.9.21");
        assert_eq!(
            update.url,
            format!("https://github.com/{REPO}/releases/tag/v0.9.21")
        );
        let pkg = update.package.expect("rpm package selected");
        assert_eq!(pkg.url, "https://example.invalid/tdt-0.9.21-1.x86_64.rpm");
        assert_eq!(pkg.sha256, SAMPLE_SHA);
        assert_eq!(pkg.kind, LinuxInstallKind::Rpm);

        let arch_pkg = linux_release(
            vec![packaged("v0.9.21")],
            "0.9.20",
            "x86_64",
            &LinuxInstallKind::Pacman,
        )
        .unwrap()
        .unwrap()
        .package
        .expect("arch package selected");
        assert_eq!(
            arch_pkg.url,
            "https://example.invalid/tdt-0.9.21-1-x86_64.pkg.tar.zst"
        );

        let portable_path = PathBuf::from("/home/user/tdt/usr/bin/tdt");
        let portable_pkg = linux_release(
            vec![packaged("v0.9.21")],
            "0.9.20",
            "x86_64",
            &LinuxInstallKind::Portable(portable_path.clone()),
        )
        .unwrap()
        .unwrap()
        .package
        .expect("portable archive selected");
        assert_eq!(
            portable_pkg.url,
            "https://example.invalid/tdt-0.9.21-linux-x86_64.tar.gz"
        );
        assert_eq!(portable_pkg.kind, LinuxInstallKind::Portable(portable_path));
    }

    #[test]
    fn falls_back_to_browser_download_when_digest_is_missing_or_unsupported() {
        let mut no_digest = packaged("v0.9.21");
        for asset in &mut no_digest.assets {
            asset.digest = None;
        }
        let update = linux_release(vec![no_digest], "0.9.20", "x86_64", &LinuxInstallKind::Deb)
            .unwrap()
            .unwrap();
        assert_eq!(update.version, "0.9.21");
        assert_eq!(update.package, None);

        let browser_only = linux_release(
            vec![packaged("v0.9.21")],
            "0.9.20",
            "x86_64",
            &LinuxInstallKind::BrowserOnly,
        )
        .unwrap()
        .unwrap();
        assert_eq!(browser_only.package, None);
    }

    #[test]
    fn never_offers_an_older_or_incompatible_linux_package() {
        assert_eq!(
            linux_release(
                vec![packaged("0.9.20")],
                "0.9.21",
                "x86_64",
                &LinuxInstallKind::Rpm
            )
            .unwrap(),
            None
        );
        assert_eq!(
            linux_release(
                vec![packaged("v0.9.21")],
                "0.9.21",
                "x86_64",
                &LinuxInstallKind::Rpm
            )
            .unwrap(),
            None
        );
        assert!(linux_release(
            vec![release("v0.9.22", vec![asset("TDT-Setup.exe", None)])],
            "0.9.21",
            "x86_64",
            &LinuxInstallKind::Rpm
        )
        .is_err());
    }

    #[test]
    fn selects_the_newest_published_macos_release() {
        let mut draft = release("v0.9.25", vec![asset("TDT-0.9.25-macos-arm64.dmg", None)]);
        draft.draft = true;
        let update = macos_release(
            vec![
                draft,
                release("v0.9.23", vec![asset("TDT-Setup.exe", None)]),
                release(
                    "macos-v0.9.16",
                    vec![asset("TDT-0.9.16-macos-arm64.dmg", None)],
                ),
                release(
                    "v0.9.22",
                    vec![
                        asset("TDT-Setup.exe", None),
                        asset("TDT-0.9.22-macos-arm64.dmg", None),
                    ],
                ),
            ],
            "0.9.16",
            "aarch64",
        )
        .unwrap()
        .unwrap();
        assert_eq!(update.version, "0.9.22");
        assert_eq!(
            update.url,
            format!("https://github.com/{REPO}/releases/tag/v0.9.22")
        );
        assert_eq!(
            macos_release(
                vec![release(
                    "v0.9.22",
                    vec![asset("TDT-0.9.22-macos-arm64.dmg", None)],
                )],
                "0.9.22",
                "aarch64",
            )
            .unwrap(),
            None
        );
    }
}
