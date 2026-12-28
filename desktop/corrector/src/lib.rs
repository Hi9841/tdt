//! Finds the self-corrections in a dictated text and takes them out.
//!
//! "I want pizza, no wait, tacos." becomes "I want tacos." A small ELECTRA model marks each
//! word (see [`Mark`]), and [`result`] makes the new text from the marks. The model never
//! writes a word, so the result has only words of the text.
//!
//! The result for a text is the same on each processor, to the last bit.

mod decode;
mod file;
mod kernel;
mod math;
mod model;
mod result;
mod team;
mod tokenizer;

pub use result::result;

use model::{Model, LABELS};
use tokenizer::Tokenizer;

/// What happens to one word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    /// The word stays.
    Keep,
    /// The person takes this word back.
    Old,
    /// The word only says that a correction comes, or repeats what already stands.
    Cut,
    /// The word takes the place of the old ones.
    New,
}

impl Mark {
    /// All marks, in the order of the labels of the model.
    pub const ALL: [Self; LABELS] = [Self::Keep, Self::Old, Self::Cut, Self::New];

    /// The mark with the highest probability, and the first one of two that are equal.
    #[must_use]
    pub fn best(probabilities: &[f32; LABELS]) -> Self {
        let mut best = 0;
        for i in 1..LABELS {
            if probabilities[i] > probabilities[best] {
                best = i;
            }
        }
        Self::ALL[best]
    }
}

/// The words of a text, as Python's `str.split` finds them.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
        .filter(|word| !word.is_empty())
}

/// The model with its tokenizer. It does not change, so threads can share it.
#[derive(Debug)]
pub struct Corrector {
    tokenizer: Tokenizer,
    model: Model,
}

impl Corrector {
    /// Reads a file that `export.py` wrote.
    ///
    /// # Errors
    ///
    /// When the file is damaged or is no model.
    pub fn from_bytes(file: &[u8]) -> Result<Self, String> {
        let (tokenizer, model) = model::read(file)?;
        Ok(Self { tokenizer, model })
    }

    /// The text without its corrections, or `None` when it stays as it is: it has none, or
    /// the model is less than `sure` (0 to 1) of a word that it would take out or move.
    ///
    /// The words of the new text have one space between them.
    #[must_use]
    pub fn correct(&self, text: &str, sure: f32) -> Option<String> {
        let (marks, lowest) = self.marks(text);
        if lowest < sure || marks.iter().all(|&mark| mark == Mark::Keep) {
            return None;
        }
        let words: Vec<&str> = words(text).collect();
        let new = result(&words, &marks);
        (!new.is_empty() && new != words.join(" ")).then_some(new)
    }

    /// The mark of each of the [`words`] of the text, and the lowest probability of a mark
    /// that is not [`Mark::Keep`] (1 when there is none). The marks always make valid
    /// corrections.
    #[must_use]
    pub fn marks(&self, text: &str) -> (Vec<Mark>, f32) {
        decode::decode(&self.probabilities(text))
    }

    /// The probabilities of the marks, in the order of [`Mark::ALL`], for each of the
    /// [`words`] of the text.
    ///
    /// The model reads a limited number of tokens at a time (512 for ELECTRA). A longer text
    /// goes through it in windows of whole words, and each window starts with the last
    /// quarter of the one before. Of the words that two windows have, the first ones come
    /// from the earlier window and the others from the later one, so each word has text
    /// around it. The change is where both windows keep the word, so that it does not cut a
    /// correction in two.
    #[must_use]
    pub fn probabilities(&self, text: &str) -> Vec<[f32; LABELS]> {
        let room = self.model.positions - 2;
        let mut tokens = Vec::new();
        // Where the tokens of each word start, and the end.
        let mut starts = vec![0];
        for word in words(text) {
            self.tokenizer.tokens(word, &mut tokens);
            // Only the first token of a word has its mark.
            tokens.truncate(starts[starts.len() - 1] + room);
            starts.push(tokens.len());
        }
        let count = starts.len() - 1;
        let mut out: Vec<[f32; LABELS]> = Vec::with_capacity(count);
        let mut first = 0;
        while out.len() < count {
            let end = starts.partition_point(|&start| start <= starts[first] + room) - 1;
            let window = self.window(&tokens, &starts[first..=end]);
            let kept = |p| Mark::best(p) == Mark::Keep;
            let middle = first.midpoint(out.len());
            let change = (first..out.len())
                .filter(|&word| kept(&out[word]) && kept(&window[word - first]))
                .min_by_key(|word| word.abs_diff(middle))
                .unwrap_or(middle);
            out.truncate(change);
            out.extend_from_slice(&window[change - first..]);
            if end == count {
                break;
            }
            // The next window must also have room for the word after this one.
            first = (first..end)
                .find(|&word| {
                    starts[end] - starts[word] <= room / 4 && starts[end + 1] - starts[word] <= room
                })
                .unwrap_or(end);
        }
        out
    }

    /// The probabilities for some words, from the places where their tokens start.
    fn window(&self, tokens: &[u32], starts: &[usize]) -> Vec<[f32; LABELS]> {
        let first = starts[0];
        let all = self.model.run(&tokens[first..starts[starts.len() - 1]]);
        starts
            .windows(2)
            .map(|word| match word[0] == word[1] {
                // A word with no token, such as a lone zero width space, stays.
                true => [1.0, 0.0, 0.0, 0.0],
                false => all[word[0] - first],
            })
            .collect()
    }

    /// The ids of the word pieces of a text, without the first and the last token.
    #[must_use]
    pub fn tokens(&self, text: &str) -> Vec<u32> {
        let mut tokens = Vec::new();
        self.tokenizer.tokens(text, &mut tokens);
        tokens
    }
}
