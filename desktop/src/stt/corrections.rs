//! Self-corrections: "Friday, no wait, Thursday" becomes "Thursday".
//!
//! TDT's own small model (`corrector`) marks the words that the user took
//! back. It never writes a word, so the text has only words that the user said.

use corrector::Corrector;
use std::sync::OnceLock;

/// A text changes only when the model is this sure of each word that it takes
/// out or moves. A missed correction costs little. A wrong one destroys what
/// the user said.
const SURE: f32 = 0.995;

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

#[cfg(test)]
mod tests {
    use super::fix;

    #[test]
    fn fixes_chained_casual_and_full_restarts() {
        assert_eq!(
            fix("I wanna eat tacos for dinner. No, I wanna eat pizza. No, actually I wanna eat some Jewish food.").as_deref(),
            Some("I wanna eat some Jewish food for dinner.")
        );
        assert_eq!(
            fix("I wanna eat pizza for lunch, wait no, I want tacos.").as_deref(),
            Some("I wanna eat tacos for lunch.")
        );
        assert_eq!(
            fix("Send it to Bob. Scratch that. Call Alice.").as_deref(),
            Some("Call Alice.")
        );
        assert_eq!(
            fix("Let's meet on Monday, no Tuesday, no actually Wednesday.").as_deref(),
            Some("Let's meet on Wednesday.")
        );
    }

    #[test]
    fn leaves_plain_sentences_unchanged() {
        for plain in [
            "I wanna eat tacos for dinner. No, I don't like pizza at all.",
            "I wanna eat pizza for lunch, and I want tacos for dinner.",
            "Send it to Bob. Don't scratch that off the checklist yet.",
            "Do you wanna eat tacos for dinner, or do you wanna eat pizza?",
        ] {
            assert_eq!(fix(plain), None, "unexpected change on: {plain}");
        }
    }
}
