//! The speech engine of TDT: one installed model on Trit.

use super::boost::boost_quiet_speech;
use super::dictionary;
use super::models::ModelSpec;
use super::runtime::Model as Trit;
use super::take::{LiveAudio, Read, Reader, StopTimes, Take};
use crate::SAMPLE_RATE;
use crossbeam_channel::Receiver;
use parking_lot::Mutex;
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use trit::{Cancel, Device};

/// Engine calls that run now; each has a `catch_unwind` around it.
static ENGINE_CALLS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// This thread is inside an engine call.
    static IN_ENGINE_CALL: Cell<bool> = const { Cell::new(false) };
}

/// True for a panic that an engine call catches: on the thread of the call,
/// or on a Trit team thread while a call runs (the team gives its panic to
/// the call). Such a panic costs one take, not the app. A panic of a team
/// thread during a model load has no such call around it.
pub fn panic_in_engine_call() -> bool {
    let team_thread = || {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or_default();
        name.starts_with("trit-speech-") && ENGINE_CALLS.load(Ordering::Relaxed) > 0
    };
    IN_ENGINE_CALL.get() || team_thread()
}

/// The result of `call`, or the error for the pill when the engine panics.
pub(super) fn engine_call<T>(call: impl FnOnce() -> T) -> Result<T, String> {
    IN_ENGINE_CALL.set(true);
    ENGINE_CALLS.fetch_add(1, Ordering::Relaxed);
    let result = catch_unwind(AssertUnwindSafe(call));
    ENGINE_CALLS.fetch_sub(1, Ordering::Relaxed);
    IN_ENGINE_CALL.set(false);
    result.map_err(|_| "The speech engine failed on this take. Try again.".to_string())
}

/// What an error is about. A microphone error offers Retry microphone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Microphone,
    Other,
}

/// How to read one take.
#[derive(Clone, Copy, Debug, Default)]
pub struct TakeOptions {
    /// Favor the terms of the user's dictionary.
    pub use_dictionary: bool,
}

/// Facts about a take that explain a slow one in the log.
#[derive(Clone, Copy, Debug, Default)]
pub struct TakeDiagnostics {
    /// Time between the key event and the stop of the capture by the UI loop.
    pub dispatch_ms: u64,
    pub packet_age_ms: u64,
    /// The take waited this long for the model to load.
    pub load_ms: u64,
    /// Two windows did not join, so the model read the whole take again.
    pub whole_again: bool,
    /// The take had no text until its quiet speech was amplified.
    pub boosted: bool,
    /// Page faults of the process during the take (Windows).
    pub page_faults: Option<u32>,
}

impl std::fmt::Display for TakeDiagnostics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "dispatch {} ms, packet age {} ms, load {} ms, whole again {}, boosted {}",
            self.dispatch_ms, self.packet_age_ms, self.load_ms, self.whole_again, self.boosted
        )?;
        match self.page_faults {
            Some(faults) => write!(f, ", page faults {faults}"),
            None => Ok(()),
        }
    }
}

#[cfg(windows)]
fn process_page_faults() -> Option<u32> {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: `GetCurrentProcess` returns the current process pseudo-handle and
    // `counters` is valid for `size` bytes.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.is_ok();
    ok.then_some(counters.PageFaultCount)
}

#[cfg(not(windows))]
fn process_page_faults() -> Option<u32> {
    None
}

pub struct LiveTranscript {
    pub text: String,
    /// The text before a self-correction was taken out of it, if there was one.
    pub said: Option<String>,
    /// The audio that the model heard, for a test take.
    pub audio: Vec<f32>,
    pub duration_secs: f32,
    /// Audio covered by the final transcript and total time spent in Trit.
    pub read_secs: f32,
    pub read_took: Duration,
    pub stop: StopTimes,
    /// The model's text was ready.
    pub transcribed: Instant,
    pub diagnostics: TakeDiagnostics,
}

impl LiveTranscript {
    /// Trit inference time, independent of capture, post-processing and delivery.
    pub fn transcription_ms(&self) -> u64 {
        self.read_took.as_millis() as u64
    }

    /// The wait from the stop request until `delivered`, in its parts.
    pub fn latency(&self, delivered: Instant) -> Latency {
        Latency {
            last_word: self.stop.closed.saturating_duration_since(self.stop.asked),
            model: self.transcribed.saturating_duration_since(self.stop.closed),
            delivery: delivered.saturating_duration_since(self.transcribed),
        }
    }

    /// Seconds of speech that the model reads in one second.
    pub fn speed(&self) -> f32 {
        let took = self.read_took.as_secs_f32();
        if took > 0.0 {
            self.read_secs / took
        } else {
            0.0
        }
    }
}

/// Time from the stop request through input submission or clipboard delivery.
#[derive(Clone, Copy, Debug)]
pub struct Latency {
    /// The microphone stayed open for the end of the last word.
    pub last_word: Duration,
    /// The model finished the speech not yet transcribed.
    pub model: Duration,
    /// Filler removal, the clipboard, focus, and typing.
    pub delivery: Duration,
}

impl Latency {
    pub fn total_ms(&self) -> u64 {
        (self.last_word + self.model + self.delivery).as_millis() as u64
    }
}

impl std::fmt::Display for Latency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ms (last word {}, model {}, delivery {})",
            self.total_ms(),
            self.last_word.as_millis(),
            self.model.as_millis(),
            self.delivery.as_millis()
        )
    }
}

struct Loaded {
    trit: Arc<Trit>,
    /// Where the model runs. The CPU when the GPU failed at the load.
    device: Device,
}

/// Speech to text for one installed model. The model loads on first use.
pub struct SttEngine {
    model_dir: PathBuf,
    spec: ModelSpec,
    device: Device,
    loaded: Mutex<Option<Loaded>>,
    /// Held during a load, so a take that starts during the startup load
    /// waits for it instead of loading a second model.
    loading: Mutex<()>,
    /// The dictionary file as last applied to the engine.
    dictionary: Mutex<dictionary::Watch>,
}

impl SttEngine {
    pub fn new(model_dir: &Path, spec: &ModelSpec, device: Device) -> Self {
        Self {
            model_dir: model_dir.to_path_buf(),
            spec: *spec,
            device,
            loaded: Mutex::new(None),
            loading: Mutex::new(()),
            dictionary: Mutex::new(dictionary::Watch::default()),
        }
    }

    /// Where the model runs, or will run once it is loaded.
    pub fn device(&self) -> Device {
        self.loaded
            .lock()
            .as_ref()
            .map_or(self.device, |loaded| loaded.device)
    }

    /// The GPU that the model runs on, once it is loaded there.
    pub fn gpu_adapter(&self) -> Option<String> {
        let on_gpu = self
            .loaded
            .lock()
            .as_ref()
            .is_some_and(|loaded| loaded.device == Device::Gpu);
        on_gpu.then(|| self.trit())??.gpu_adapter().ok()
    }

    fn trit(&self) -> Option<Arc<Trit>> {
        self.loaded
            .lock()
            .as_ref()
            .map(|loaded| Arc::clone(&loaded.trit))
    }

    /// Loads the model when it is not loaded. When the GPU fails, the model
    /// runs on the CPU, so the user can dictate.
    pub fn prepare(&self) -> Result<(), String> {
        let _loading = self.loading.lock();
        if self.loaded.lock().is_some() {
            return Ok(());
        }
        match self.load(self.device, None) {
            Err(error) if self.device == Device::Gpu => {
                crate::log::note(&format!(
                    "Could not load the speech model on the GPU, so it runs on the CPU. {error}"
                ));
                self.load(Device::Cpu, None)
            }
            result => result,
        }
    }

    /// Loads the model on the device that the user chose, with no change to
    /// the CPU. `progress` gets the fraction loaded, from 0 to 1.
    pub fn load_reporting(&self, progress: Arc<dyn Fn(f32) + Send + Sync>) -> Result<(), String> {
        let _loading = self.loading.lock();
        self.load(self.device, Some(progress))
    }

    fn load(
        &self,
        device: Device,
        progress: Option<Arc<dyn Fn(f32) + Send + Sync>>,
    ) -> Result<(), String> {
        let started = Instant::now();
        let options = self.spec.load_options(device);
        let trit = engine_call(|| Trit::load(&self.model_dir, &options, progress))
            .map_err(|_| "The speech engine failed while loading the model.".to_string())??;
        let adapter = if device == Device::Gpu {
            // Warm both short and long reads. Metal runs the encoder even
            // on short takes, which can use different kernels.
            for seconds in [5, 1] {
                let quiet = vec![0.0; seconds * SAMPLE_RATE];
                engine_call(|| trit.transcribe(&quiet, &Cancel::new()))??;
            }
            format!(", {}", trit.gpu_adapter()?)
        } else {
            String::new()
        };
        crate::log::note(&format!(
            "Speech model ready in {} ms (device {}{adapter}, cache {}).",
            started.elapsed().as_millis(),
            device.name(),
            if trit.loaded_from_cache() {
                "hit"
            } else {
                "rebuilt"
            }
        ));
        let trit = Arc::new(trit);
        // A fresh engine has no dictionary yet.
        self.dictionary.lock().forget();
        *self.loaded.lock() = Some(Loaded {
            trit: Arc::clone(&trit),
            device,
        });
        prefetch(trit);
        Ok(())
    }

    /// True when the loaded engine mapped an existing weight cache directly.
    pub fn loaded_from_cache(&self) -> bool {
        self.trit().is_some_and(|trit| trit.loaded_from_cache())
    }

    /// Reads the weights that the system took out of memory back in.
    pub fn prefetch_weights(&self) {
        if let Some(trit) = self.trit() {
            trit.prefetch_weights();
        }
    }

    /// Applies the user's dictionary file when it changed.
    fn refresh_dictionary(&self, trit: &Trit, enabled: bool) {
        // Passing no path clears any terms from an earlier take. The next
        // enabled take sees the file again even when its timestamp is unchanged.
        let path = enabled.then(dictionary::user_file).flatten();
        let mut watch = self.dictionary.lock();
        let Some(terms) = watch.changed_terms(path.as_deref()) else {
            return;
        };
        match engine_call(|| trit.dictionary(&terms)).and_then(|r| r) {
            // The count only: the log holds no text of the user.
            Ok(skipped) if skipped > 0 => crate::log::note(&format!(
                "The model cannot spell {} of the {} dictionary terms. TDT does not use them.",
                skipped,
                terms.len()
            )),
            Ok(_) => {}
            Err(_) => {
                crate::log::note("Applying the dictionary failed; TDT retries on the next take.");
                watch.forget();
            }
        }
    }

    /// The text of one take. `audio` gives the recording while the user
    /// talks, and `Finish` at its end.
    pub fn transcribe(
        &self,
        audio: &Receiver<LiveAudio>,
        options: TakeOptions,
    ) -> Result<LiveTranscript, String> {
        let faults_before = process_page_faults();
        let started = Instant::now();
        self.prepare().map_err(|error| {
            format!("Could not load the speech model. Choose another model in Settings. {error}")
        })?;
        let load_ms = started.elapsed().as_millis() as u64;
        let trit = self.trit().ok_or("The speech model is not loaded.")?;
        self.refresh_dictionary(&trit, options.use_dictionary);
        prefetch(Arc::clone(&trit));

        let reader = Reader {
            engine: trit,
            end_quiet: self.spec.end_quiet_samples,
        };
        let mut take = Take::new(reader.clone());
        let stop = take.record(audio)?;
        let (mut read, audio) = take.finish()?;
        let mut boosted = false;
        if read.text.is_empty() {
            if let Some(louder) = boost_quiet_speech(&audio) {
                boosted = true;
                if let Ok(retry) = reader.read_end(&louder, &Cancel::new()) {
                    read = Read {
                        whole_again: read.whole_again,
                        ..retry
                    };
                }
            }
        }
        let Read {
            text,
            samples,
            took,
            whole_again,
        } = read;
        let text = if options.use_dictionary {
            self.dictionary.lock().format(text)
        } else {
            text
        };
        let transcribed = Instant::now();
        let seconds = |samples: usize| samples as f32 / SAMPLE_RATE as f32;
        Ok(LiveTranscript {
            text,
            said: None,
            duration_secs: seconds(audio.len()),
            read_secs: seconds(samples),
            read_took: took,
            audio,
            stop,
            transcribed,
            diagnostics: TakeDiagnostics {
                dispatch_ms: stop
                    .dispatched
                    .saturating_duration_since(stop.asked)
                    .as_millis() as u64,
                packet_age_ms: stop.packet_age_ms,
                load_ms,
                whole_again,
                boosted,
                page_faults: process_page_faults()
                    .zip(faults_before)
                    .map(|(after, before)| after.saturating_sub(before)),
            },
        })
    }

    pub fn release(&self) {
        *self.loaded.lock() = None;
    }
}

/// Reads weights that the system took out of memory back in while the user
/// starts to talk, on a thread of its own.
fn prefetch(trit: Arc<Trit>) {
    let _ = std::thread::Builder::new().spawn(move || {
        let _ = engine_call(|| trit.prefetch_weights());
    });
}
