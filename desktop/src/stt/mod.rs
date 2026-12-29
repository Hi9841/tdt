mod boost;
pub mod corrections;
pub mod dictionary;
pub mod engine;
pub mod fillers;
pub mod models;
pub mod runtime;
pub mod segment;
mod spelling;
pub mod take;
pub mod takes;

pub use engine::{
    panic_in_engine_call, ErrorKind, Latency, LiveTranscript, SttEngine, TakeOptions,
};
pub use fillers::remove_fillers;
pub use models::{DownloadPhase, CATALOG, DEFAULT_MODEL_ID};
pub use take::{LiveAudio, StopTimes};

use crate::SAMPLE_RATE;
use parking_lot::Mutex;
use std::sync::Arc;

/// The longest take. The recorder stops here, and the engine reads no more.
pub const MAX_TAKE_SECONDS: usize = 120;
pub const MAX_TAKE_SAMPLES: usize = MAX_TAKE_SECONDS * SAMPLE_RATE;

/// The single STT engine slot shared by the hotkey loop and the settings UI.
/// Hides the lock so callers cannot nest it or forget the clone.
#[derive(Clone, Default)]
pub struct EngineSlot(Arc<Mutex<Option<Arc<SttEngine>>>>);

impl EngineSlot {
    pub fn get(&self) -> Option<Arc<SttEngine>> {
        self.0.lock().clone()
    }

    /// Puts `engine` in the slot, and gives back the one before it.
    pub fn swap(&self, engine: Option<Arc<SttEngine>>) -> Option<Arc<SttEngine>> {
        std::mem::replace(&mut *self.0.lock(), engine)
    }

    pub fn is_some(&self) -> bool {
        self.0.lock().is_some()
    }
}
