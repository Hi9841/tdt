//! Self-corrections: "Friday, no wait, Thursday" becomes "Thursday".
//!
//! TDT's own small model (`corrector`) marks the words that the user took
//! back. It never writes a word, so the text has only words that the user said.

use corrector::Corrector;
use std::sync::OnceLock;

/// A text changes only when the model is this sure of each word that it takes
/// out or moves. A missed correction costs little. A wrong one destroys what
/// the user said.
const SURE: f32 = 0.98;

fn corrector() -> Option<&'static Corrector> {
    static CORRECTOR: OnceLock<Option<Corrector>> = OnceLock::new();
    CORRECTOR
        .get_or_init(|| {
            Corrector::from_bytes(include_bytes!("../../assets/corrector.bin"))
                .inspect_err(|error| crate::log::note(&format!("No self-corrections: {error}")))
                .ok()
        })
        .as_ref()
}

/// Loads the model, so the first take does not wait for it.
pub fn prepare() {
    corrector();
}

/// The text without the words that the user took back, or `None` when it has
/// no correction.
pub fn fix(text: &str) -> Option<String> {
    corrector()?.correct(text, SURE)
}
