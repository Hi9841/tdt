//! Trit updates are opt-in and independent of the app's automatic checks.
use super::{agent, download_verified, parse_sha256_digest, GitHubRelease};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use voice_stt_desktop::stt::runtime::{self, Package};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Busy,
    Available(Package),
    Current,
    Restart(String),
    Failed(String),
}

pub(super) fn select(release: GitHubRelease) -> Result<Phase, String> {
    let version = release
        .tag_name
        .strip_prefix('v')
        .ok_or("Invalid Trit release.")?;
    if !runtime::is_newer(version, runtime::version()) {
        return Ok(Phase::Current);
    }
    let Some(asset) = release
        .assets
        .into_iter()
        .find(|a| a.name == runtime::asset_name())
    else {
        return Err("No compatible Trit library available yet.".into());
    };
    let pkg = Package {
        version: version.to_owned(),
        size: asset.size,
        sha256: parse_sha256_digest(asset.digest.as_deref()).ok_or("Missing Trit checksum.")?,
    };
    if !pkg.newer_than(runtime::version()) {
        return Err("Invalid Trit package.".into());
    }
    Ok(Phase::Available(pkg))
}

fn run(previous: Phase, restore: bool) -> Result<Phase, String> {
    if restore {
        runtime::restore()?;
        return Ok(Phase::Restart(runtime::BUNDLED.into()));
    }
    if super::updates_disabled() {
        return Err("Updates disabled.".into());
    }
    if let Phase::Available(pkg) = previous {
        let url = format!(
            "https://github.com/Hi9841/trit/releases/download/v{}/{}",
            pkg.version,
            runtime::asset_name()
        );
        pkg.stage(|path| download_verified(&url, pkg.size, &pkg.sha256, path, |_| {}).map(|_| ()))?;
        return Ok(Phase::Restart(pkg.version));
    }
    let release = agent(Duration::from_secs(25))
        .get("https://api.github.com/repos/Hi9841/trit/releases/latest")
        .call()
        .map_err(|_| "Could not check Trit releases.")?
        .into_body()
        .read_json()
        .map_err(|_| "Invalid Trit release metadata.")?;
    select(release)
}

pub fn start(cell: &Arc<Mutex<Phase>>, restore: bool) {
    let mut phase = cell.lock();
    if matches!(*phase, Phase::Busy) {
        return;
    }
    let previous = std::mem::replace(&mut *phase, Phase::Busy);
    let target = cell.clone();
    if std::thread::Builder::new()
        .name("trit-update".into())
        .spawn(move || {
            let result = run(previous, restore).unwrap_or_else(Phase::Failed);
            *target.lock() = result;
        })
        .is_err()
    {
        *phase = Phase::Failed("Could not start updater.".into())
    }
}
