use super::models::{ModelFile, COHERE_WEIGHTS};
use flate2::read::GzDecoder;
use libloading::Library;
use parking_lot::Mutex;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Weak};

const VERSION: &str = "v0.8.59";

#[cfg(all(windows, target_arch = "x86_64"))]
const ASSET: (&str, &str, u64) = (
    "libcrispasr-windows-x86_64-vulkan",
    "16f396c7dae6fe89de07c22aa77d5afa0f2ffec92e943b59e91d4c583327d7c0",
    92_953_201,
);
#[cfg(all(windows, target_arch = "x86_64"))]
const WINDOWS_CPU_ASSET: (&str, &str, u64) = (
    "libcrispasr-windows-x86_64-cpu-legacy",
    "cf5927373b931b1d43d607204f57315adb279421e908b1f13c151d80ee4c6004",
    64_966_526,
);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const ASSET: (&str, &str, u64) = (
    "libcrispasr-linux-x86_64-vulkan",
    "f9948975ccb0f2ddfa41382b72fe22b337822eaa50217390893de87009f14020",
    26_225_064,
);
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const ASSET: (&str, &str, u64) = (
    "libcrispasr-macos-arm64",
    "a4013d796af0382d66ebe9b55a26d604d33b7c5233e13bc9da1197789a8c5300",
    10_479_628,
);
#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
const ASSET: (&str, &str, u64) = ("", "", 0);

pub(super) const RUNTIME_ARCHIVE: ModelFile = ModelFile {
    name: "crispasr-runtime.tar.gz",
    sha256: ASSET.1,
};
pub(super) const RUNTIME_BYTES: u64 = ASSET.2;

pub(super) fn runtime_download() -> (String, &'static str) {
    let asset = ASSET;
    #[cfg(all(windows, target_arch = "x86_64"))]
    let asset = if std::is_x86_feature_detected!("avx2") && windows_has_vulkan() {
        asset
    } else {
        WINDOWS_CPU_ASSET
    };
    (
        format!(
            "https://github.com/CrispStrobe/CrispASR/releases/download/{VERSION}/{}.tar.gz",
            asset.0
        ),
        asset.1,
    )
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn windows_has_vulkan() -> bool {
    use windows::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32;

    // SAFETY: Only probe the system loader in the Windows system directory.
    unsafe {
        libloading::os::windows::Library::load_with_flags(
            "vulkan-1.dll",
            LOAD_LIBRARY_SEARCH_SYSTEM32.0,
        )
        .is_ok()
    }
}

pub(super) fn require_supported_platform() -> Result<(), String> {
    if RUNTIME_BYTES == 0 {
        return Err("Cohere Transcribe 2 requires 64-bit Intel or AMD Windows or Linux, or Apple Silicon macOS.".into());
    }
    Ok(())
}

// The versioned session C ABI keeps the C++ types behind opaque handles.
type Handle = NonNull<c_void>;
#[repr(C)]
struct OpenParams {
    abi_version: c_int,
    threads: c_int,
    use_gpu: c_int,
    verbosity: c_int,
    reserved: [c_int; 8],
}

type Open = unsafe extern "C" fn(*const c_char, *const c_char, *const OpenParams) -> Option<Handle>;
type Close = unsafe extern "C" fn(Handle);
type SetTimestamps = unsafe extern "C" fn(Handle, c_int) -> c_int;
type SetHotwords = unsafe extern "C" fn(Handle, *const c_char, f32) -> c_int;
type Transcribe = unsafe extern "C" fn(Handle, *const f32, c_int, *const c_char) -> Option<Handle>;
type Count = unsafe extern "C" fn(Handle) -> c_int;
type Text = unsafe extern "C" fn(Handle, c_int) -> *const c_char;

struct Runtime {
    open: Open,
    close: Close,
    set_timestamps: SetTimestamps,
    set_hotwords: SetHotwords,
    transcribe: Transcribe,
    result_count: Count,
    segment_text: Text,
    result_free: Close,
    gpu_available: bool,
    _library: Library,
    _directory: tempfile::TempDir,
}

// Reuse the extracted library while any sessions are alive.
static RUNTIME: Mutex<Weak<Runtime>> = Mutex::new(Weak::new());

impl Runtime {
    fn load(dir: &Path) -> Result<Self, String> {
        require_supported_platform()?;
        let directory = tempfile::Builder::new()
            .prefix("tdt-cohere-")
            .tempdir()
            .map_err(|error| {
                format!("Could not create a folder for the Cohere runtime. {error}")
            })?;
        let (path, gpu_available) =
            extract_runtime(&dir.join(RUNTIME_ARCHIVE.name), directory.path())
                .map_err(|error| format!("Could not unpack the Cohere runtime. {error}"))?;
        let library = open_library(&path).map_err(|error| {
            let prerequisite = if cfg!(windows) {
                " Cohere requires the Microsoft Visual C++ 2015?2022 x64 Redistributable."
            } else {
                ""
            };
            format!("Could not load the Cohere runtime. {error}.{prerequisite}")
        })?;

        // SAFETY: The archive was checked against the pinned release digest.
        // Each symbol matches its signature in crispasr_session.h at VERSION.
        let runtime = unsafe {
            (|| -> Result<Self, libloading::Error> {
                Ok(Self {
                    open: *library.get(b"crispasr_session_open_with_params\0")?,
                    close: *library.get(b"crispasr_session_close\0")?,
                    set_timestamps: *library.get(b"crispasr_session_set_word_timestamps\0")?,
                    set_hotwords: *library.get(b"crispasr_session_set_hotwords\0")?,
                    transcribe: *library.get(b"crispasr_session_transcribe_lang\0")?,
                    result_count: *library.get(b"crispasr_session_result_n_segments\0")?,
                    segment_text: *library.get(b"crispasr_session_result_segment_text\0")?,
                    result_free: *library.get(b"crispasr_session_result_free\0")?,
                    gpu_available,
                    _library: library,
                    _directory: directory,
                })
            })()
        };
        runtime.map_err(|error| format!("The Cohere runtime has an incompatible API. {error}"))
    }
}

fn extract_runtime(source: &Path, dest: &Path) -> io::Result<(PathBuf, bool)> {
    use sha2::{Digest, Sha256};

    let mut file = File::open(source)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let len = file.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        hash.update(&buffer[..len]);
    }
    let digest = format!("{:x}", hash.finalize());
    let asset = Some(ASSET).filter(|asset| digest == asset.1);
    #[cfg(all(windows, target_arch = "x86_64"))]
    let asset = asset.or_else(|| (digest == WINDOWS_CPU_ASSET.1).then_some(WINDOWS_CPU_ASSET));
    let asset = asset
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Runtime checksum mismatch."))?;
    file.rewind()?;

    let mut archive = tar::Archive::new(GzDecoder::new(file));
    let lib = Path::new(asset.0).join("lib");
    let bin = Path::new(asset.0).join("bin");
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if cfg!(windows) {
            // bin holds the runtime and its ggml dependencies side by side.
            if path.starts_with(&bin)
                && entry.header().entry_type().is_file()
                && path.extension().is_some_and(|ext| ext == "dll")
            {
                if let Some(name) = path.file_name() {
                    entry.unpack(dest.join(name))?;
                }
            }
        } else if path.starts_with(&lib) {
            entry.unpack_in(dest)?;
        }
    }
    let library = if cfg!(windows) {
        dest.join("crispasr.dll")
    } else if cfg!(target_os = "macos") {
        dest.join(lib).join("libcrispasr.dylib")
    } else {
        dest.join(lib).join("libcrispasr.so")
    };
    Ok((library, asset == ASSET))
}

fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    #[cfg(windows)]
    {
        use windows::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        // SAFETY: The library and its adjacent DLLs came from the verified archive.
        unsafe {
            libloading::os::windows::Library::load_with_flags(
                path,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR.0 | LOAD_LIBRARY_SEARCH_SYSTEM32.0,
            )
            .map(Into::into)
        }
    }
    #[cfg(not(windows))]
    {
        // SAFETY: The library and its adjacent libraries came from the verified archive.
        unsafe { Library::new(path) }
    }
}

struct Session {
    handle: Handle,
    runtime: Arc<Runtime>,
}

// SAFETY: A session has a single owner and all calls on it are made under
// Cohere's mutex. The C API does not require calls on the creating thread.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: This session owns the handle and the runtime still lives.
        unsafe { (self.runtime.close)(self.handle) }
    }
}

struct Transcript<'a> {
    handle: Handle,
    runtime: &'a Runtime,
}

impl Drop for Transcript<'_> {
    fn drop(&mut self) {
        // SAFETY: The result is owned by this wrapper.
        unsafe { (self.runtime.result_free)(self.handle) }
    }
}

pub(super) struct Cohere(Mutex<Session>);

impl Cohere {
    pub(super) fn load(dir: &Path, device: trit::Device) -> Result<Self, String> {
        let path = dir.join(COHERE_WEIGHTS);
        let utf8_path = path
            .to_str()
            .ok_or("The Cohere model path must be UTF-8.")?;
        // GGML's Windows file I/O expects the ordinary UTF-8 path spelling.
        let path = utf8_path.strip_prefix(r"\\?\UNC\").map_or_else(
            || {
                utf8_path
                    .strip_prefix(r"\\?\")
                    .unwrap_or(utf8_path)
                    .to_owned()
            },
            |unc| format!(r"\\{unc}"),
        );
        let path = CString::new(path).map_err(|error| error.to_string())?;
        let runtime = {
            let mut shared = RUNTIME.lock();
            match shared.upgrade() {
                Some(runtime) => runtime,
                None => {
                    let runtime = Arc::new(Runtime::load(dir)?);
                    *shared = Arc::downgrade(&runtime);
                    runtime
                }
            }
        };
        let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(1, 8));
        if device == trit::Device::Gpu && !runtime.gpu_available {
            return Err("Cohere requires the Vulkan runtime for GPU transcription.".into());
        }
        let params = OpenParams {
            abi_version: 1,
            threads: threads as c_int,
            use_gpu: c_int::from(device != trit::Device::Cpu && runtime.gpu_available),
            verbosity: 0,
            reserved: [0; 8],
        };
        // SAFETY: The C strings and parameters live through the call and the
        // returned handle is owned by Session.
        let handle = unsafe { (runtime.open)(path.as_ptr(), c"cohere_v2".as_ptr(), &params) }
            .ok_or("CrispASR could not open the Cohere model.")?;
        // SAFETY: The session is live. Dictation only needs transcript text.
        unsafe { (runtime.set_timestamps)(handle, 0) };
        Ok(Self(Mutex::new(Session { handle, runtime })))
    }

    pub(super) fn set_dictionary(&self, terms: &[String]) -> Result<(), String> {
        let hotwords = CString::new(terms.join(",")).map_err(|error| error.to_string())?;
        let session = self.0.lock();
        // SAFETY: The session is live and the lock excludes transcription.
        let status =
            unsafe { (session.runtime.set_hotwords)(session.handle, hotwords.as_ptr(), 2.0) };
        if status != 0 {
            return Err("CrispASR could not apply the dictionary.".into());
        }
        Ok(())
    }

    pub(super) fn transcribe(&self, samples: &[f32]) -> Result<String, String> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        let len = c_int::try_from(samples.len()).map_err(|error| error.to_string())?;
        let session = self.0.lock();
        let runtime = &session.runtime;
        // SAFETY: The input slice and live session remain valid for the call.
        let handle =
            unsafe { (runtime.transcribe)(session.handle, samples.as_ptr(), len, c"en".as_ptr()) }
                .ok_or("CrispASR could not transcribe this take.")?;
        let result = Transcript { handle, runtime };
        // SAFETY: The runtime owns the NUL-terminated UTF-8 strings until result_free.
        unsafe {
            let mut parts = Vec::new();
            for i in 0..(runtime.result_count)(result.handle) {
                let text = (runtime.segment_text)(result.handle, i);
                if !text.is_null() {
                    let text = CStr::from_ptr(text)
                        .to_str()
                        .map_err(|error| error.to_string())?
                        .trim();
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
            }
            Ok(parts.join(" "))
        }
    }
}
