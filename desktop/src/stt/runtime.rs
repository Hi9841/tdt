//! A verified, optional Trit C library. Keep the library loaded until process
//! exit: Trit can retain worker threads and TLS after a model is freed.
use libloading::Library;
use parking_lot::Mutex;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};
use trit::{BiasWeights, Cancel, LoadOptions, Options};

pub const BUNDLED: &str = trit::VERSION;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
static ACTIVE: OnceLock<Option<Api>> = OnceLock::new();

pub fn version() -> &'static str {
    active().map_or(BUNDLED, |a| &a.version)
}

fn active() -> Option<&'static Api> {
    ACTIVE.get().and_then(Option::as_ref)
}

pub fn release_memory() {
    if let Some(api) = active() {
        (api.release)();
    }
    trit::release_memory();
}

pub fn asset_name() -> String {
    use std::env::consts::{ARCH, DLL_EXTENSION, OS};
    format!("trit-engine-v1-{ARCH}-{OS}.{DLL_EXTENSION}")
}

fn directory() -> Result<PathBuf, String> {
    crate::data_dir()
        .filter(|p| p.is_absolute())
        .map(|p| p.join("engines"))
        .ok_or_else(|| "No local engine directory.".into())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Package {
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.');
    let mut result = [0; 3];
    for n in &mut result {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if n.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(result)
}

impl Package {
    pub fn newer_than(&self, current: &str) -> bool {
        matches!((numbers(&self.version), numbers(current)),(Some(a), Some(b)) if a>b)
            && (1..=MAX_BYTES).contains(&self.size)
            && self.sha256.len() == 64
            && self.sha256.bytes().all(|c| c.is_ascii_hexdigit())
    }

    fn path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}-{}", self.sha256, asset_name()))
    }

    fn verify(&self, path: &Path) -> Result<(), String> {
        if !self.newer_than(BUNDLED)
            || !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == self.size)
            || super::models::file_sha256(path)? != self.sha256
        {
            return Err("Invalid Trit engine file.".into());
        }
        Ok(())
    }

    pub fn stage(&self, download: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
        if !self.newer_than(version()) {
            return Err("Invalid Trit update.".into());
        }
        let dir = directory()?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!("download-{}.tmp", std::process::id()));
        let result = download(&tmp).and_then(|()| self.verify(&tmp));
        if let Err(e) = result {
            let _ = std::fs::remove_file(tmp);
            return Err(e);
        }
        std::fs::rename(tmp, self.path(&dir)).map_err(|e| e.to_string())?;
        let next = dir.join("next.json");
        std::fs::write(&next, serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        std::fs::rename(next, dir.join("active.json")).map_err(|e| e.to_string())
    }
}

pub fn restore() -> Result<(), String> {
    match std::fs::remove_file(directory()?.join("active.json")) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Only the desktop instance calls this, never the CLI, tests or previews.
/// Move the pointer aside before executing native code. Even a fatal loader
/// error then falls back to bundled Trit on the following launch.
pub fn initialize() {
    ACTIVE.get_or_init(|| {
        let dir = directory().ok()?;
        let path = dir.join("active.json");
        let probe = dir.join("loading.json");
        if !path.is_file() {
            return None;
        }
        let load = || -> Result<Api, String> {
            std::fs::rename(&path, &probe).map_err(|e| e.to_string())?;
            let data = std::fs::read(&probe).map_err(|e| e.to_string())?;
            let pkg: Package = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
            let file = pkg.path(&dir);
            pkg.verify(&file)?;
            let api = Api::open(&file, &pkg.version)?;
            std::fs::rename(&probe, &path).map_err(|e| e.to_string())?;
            Ok(api)
        };
        match load() {
            Ok(api) => Some(api),
            Err(e) => {
                crate::log::note(&format!("Using bundled Trit: {e}"));
                None
            }
        }
    });
    crate::log::note(&format!("Trit {} active.", version()));
}

type Handle = *mut c_void;
struct Api {
    _library: Library,
    version: String,
    load: unsafe extern "C" fn(*const c_char, *const c_char) -> Handle,
    free: unsafe extern "C" fn(Handle),
    text: unsafe extern "C" fn(Handle, *const f32, usize, *const c_char) -> *mut c_char,
    dictionary: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    cancel: unsafe extern "C" fn(Handle) -> c_int,
    free_text: unsafe extern "C" fn(*mut c_char),
    gpu: extern "C" fn() -> *mut c_char,
    release: extern "C" fn(),
    last_error: extern "C" fn() -> *const c_char,
}

impl Api {
    fn open(path: &Path, expected: &str) -> Result<Self, String> {
        // SAFETY: only the verified platform library is loaded by absolute
        // path. Signatures match Trit's include/trit.h v1 C interface.
        unsafe {
            #[cfg(windows)]
            let lib: Library =
                libloading::os::windows::Library::load_with_flags(path, 0x00000800 | 0x00000100)
                    .map_err(|e| e.to_string())?
                    .into();
            #[cfg(not(windows))]
            let lib = Library::new(path).map_err(|e| e.to_string())?;
            macro_rules! symbol {
                ($name:literal) => {
                    *lib.get(concat!("trit_", $name, "\0").as_bytes())
                        .map_err(|e| e.to_string())?
                };
            }
            let version: extern "C" fn() -> *const c_char = symbol!("version");
            let raw = version();
            if raw.is_null() || CStr::from_ptr(raw).to_bytes() != expected.as_bytes() {
                return Err("Trit version mismatch.".into());
            }
            Ok(Self {
                load: symbol!("load_json"),
                free: symbol!("free"),
                text: symbol!("transcribe"),
                dictionary: symbol!("set_dictionary"),
                cancel: symbol!("cancel"),
                free_text: symbol!("free_text"),
                gpu: symbol!("gpu_info"),
                release: symbol!("release_memory"),
                last_error: symbol!("last_error"),
                version: expected.into(),
                _library: lib,
            })
        }
    }

    fn error(&self) -> String {
        let p = (self.last_error)();
        if p.is_null() {
            return "Trit failed.".into();
        }
        // SAFETY: borrowed TLS string is copied before another engine call.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    fn owned(&self, p: *mut c_char) -> Result<String, String> {
        if p.is_null() {
            return Err(self.error());
        }
        // SAFETY: trit_gpu_info and trit_transcribe return owned UTF-8 or null.
        unsafe {
            let text = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.free_text)(p);
            Ok(text)
        }
    }
}

pub(super) struct External {
    api: &'static Api,
    handle: NonNull<c_void>,
    gate: Mutex<()>,
    running: Mutex<Option<Cancel>>,
}

// SAFETY: the handle owns a thread-safe Trit. An Arc keeps it alive for every
// call, and only the final drop frees it through the originating library.
unsafe impl Send for External {}
// SAFETY: inference is serialized because trit_cancel targets a whole model.
// Dictionary and GPU queries are shared operations on Trit.
unsafe impl Sync for External {}

impl Drop for External {
    fn drop(&mut self) {
        // SAFETY: unique owner of the model returned by trit_load_json.
        unsafe { (self.api.free)(self.handle.as_ptr()) }
    }
}

pub(super) enum Model {
    BuiltIn(Box<trit::Trit>),
    External(External),
}

impl Model {
    pub(super) fn load(
        path: &Path,
        opts: &LoadOptions,
        progress: Option<Arc<dyn Fn(f32) + Send + Sync>>,
    ) -> Result<Self, String> {
        if let Some(api) = active() {
            let path = CString::new(path.to_str().ok_or("Invalid model path")?)
                .map_err(|e| e.to_string())?;
            let options=CString::new(serde_json::json!({"device":opts.device.name(),"precision":opts.precision.name(),"cache":opts.cache}).to_string()).map_err(|e|e.to_string())?;
            // SAFETY: both strings remain live for the duration of load_json.
            let handle = unsafe { (api.load)(path.as_ptr(), options.as_ptr()) };
            let handle = NonNull::new(handle).ok_or_else(|| api.error())?;
            return Ok(Self::External(External {
                api,
                handle,
                gate: Mutex::new(()),
                running: Mutex::new(None),
            }));
        }
        trit::Trit::load_reporting(path, opts, progress).map(|t| Self::BuiltIn(Box::new(t)))
    }

    pub(super) fn transcribe(&self, samples: &[f32], flag: &Cancel) -> Result<String, String> {
        match self {
            Self::BuiltIn(t) => Ok(t.transcribe_with(
                samples,
                &Options {
                    cancel: Some(flag.clone()),
                    ..Options::language("en")
                },
            )),
            Self::External(e) => {
                let _guard = e.gate.lock();
                *e.running.lock() = Some(flag.clone());
                if flag.is_cancelled() {
                    e.running.lock().take();
                    return Ok(String::new());
                }
                // SAFETY: self holds the engine and the slice lives through the call.
                let p = unsafe {
                    (e.api.text)(
                        e.handle.as_ptr(),
                        samples.as_ptr(),
                        samples.len(),
                        c"en".as_ptr(),
                    )
                };
                e.running.lock().take();
                e.api.owned(p)
            }
        }
    }

    pub(super) fn cancel(&self, flag: &Cancel) {
        flag.cancel();
        if let Self::External(e) = self {
            let running = e.running.lock();
            if running.as_ref() == Some(flag) {
                // SAFETY: the running lock prevents another invocation from
                // registering until this cancellation returns.
                unsafe {
                    (e.api.cancel)(e.handle.as_ptr());
                }
            }
        }
    }

    pub(super) fn gpu_adapter(&self) -> Result<String, String> {
        match self {
            Self::BuiltIn(_) => trit::gpu_adapter(),
            Self::External(e) => e.api.owned((e.api.gpu)()),
        }
    }

    pub(super) fn dictionary(&self, terms: &[String]) -> Result<usize, String> {
        match self {
            Self::BuiltIn(t) => Ok(t.set_dictionary(terms, BiasWeights::default()).len()),
            Self::External(e) => {
                let s = CString::new(terms.join("\n")).map_err(|e| e.to_string())?;
                // SAFETY: valid model and newline-separated UTF-8 through the call.
                let count = unsafe { (e.api.dictionary)(e.handle.as_ptr(), s.as_ptr()) };
                usize::try_from(count).map_err(|_| e.api.error())
            }
        }
    }

    pub(super) fn prefetch_weights(&self) {
        if let Self::BuiltIn(t) = self {
            t.prefetch_weights()
        }
    }

    pub(super) fn loaded_from_cache(&self) -> bool {
        matches!(self,Self::BuiltIn(t) if t.loaded_from_cache())
    }
}
