/// The speech model reads 16 kHz mono audio. The capture, the takes, and the
/// bench all give it audio at this rate.
pub const SAMPLE_RATE: usize = 16_000;

/// Lowercase hex used by GitHub release digests and model checksums.
pub fn sha256_hex(hasher: sha2::Sha256) -> String {
    use sha2::Digest;
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize().iter() {
        write!(hex, "{byte:02x}").expect("writing to a string");
    }
    hex
}

#[test]
fn checksum_preserves_leading_zeroes() {
    use sha2::Digest;
    assert_eq!(
        sha256_hex(sha2::Sha256::new_with_prefix(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// `%LOCALAPPDATA%\TDT`: the models, the dictionary, and the test takes.
/// Setup installs TDT.exe here too, and uninstall keeps `models` and
/// `dictionary.txt` (`packaging/tdt-setup`, `USER_DATA`).
#[cfg(windows)]
pub fn data_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| std::path::PathBuf::from(dir).join(DATA_DIR_NAME))
}

/// The name of the data folder in `%LOCALAPPDATA%` on Windows and
/// `~/Library/Application Support` on macOS.
#[cfg(any(windows, target_os = "macos"))]
pub const DATA_DIR_NAME: &str = "TDT";

#[cfg(target_os = "macos")]
pub fn data_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        return Some(std::path::PathBuf::from(dir).join(DATA_DIR_NAME));
    }
    directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join(DATA_DIR_NAME))
}

#[cfg(target_os = "linux")]
pub fn data_dir() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("com", "tdt", "TDT")
        .map(|dirs| dirs.data_local_dir().to_path_buf())
}

/// Milliseconds since the Unix epoch, or 0 before it.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

pub mod log;
pub mod resample;
pub mod stt;
pub mod wav;

/// Returns the unique Windows WASAPI endpoint ID of the default capture
/// microphone, so devices that share a display name can be distinguished.
#[cfg(windows)]
pub fn default_capture_endpoint_id() -> Option<String> {
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };
    // SAFETY: Standard Win32 COM calls; `CoUninitialize` only runs if this call
    // initialized COM, and the string from `GetId` is freed with `CoTaskMemFree`.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = (|| -> Option<String> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eCapture, eConsole)
                .ok()?;
            let raw_id = device.GetId().ok()?;
            let text = raw_id.to_string().ok();
            CoTaskMemFree(Some(raw_id.0.cast()));
            text
        })();
        if initialized {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn default_capture_endpoint_id() -> Option<String> {
    None
}
