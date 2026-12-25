//! The uncased BERT tokenizer: basic tokenization, then WordPiece.
//!
//! What happens to each character comes from the model file, where `export.py` wrote what
//! the Hugging Face tokenizer does with it. So the result does not depend on the Unicode
//! version of the Rust compiler.

use crate::file::Reader;

/// The Hangul syllables. They come apart by a rule, so the file does not list them.
const HANGUL: std::ops::Range<u32> = 0xac00..0xac00 + 11172;

#[derive(Debug)]
pub struct Tokenizer {
    /// All pieces, with a line feed after each.
    text: String,
    /// Start and end in `text` and the id of each piece, sorted by the piece.
    pieces: Vec<(usize, usize, u32)>,
    dropped: Vec<[u32; 2]>,
    alone: Vec<[u32; 2]>,
    /// A character and what it becomes, filled with '\0'.
    mapped: Vec<(u32, [char; 3])>,
    longest: usize,
    unknown: u32,
}

impl Tokenizer {
    /// Reads the vocabulary of `count` pieces in `bytes` bytes, and the character lists.
    pub fn read(
        file: &mut Reader,
        count: usize,
        bytes: usize,
        longest: usize,
        unknown: u32,
    ) -> Result<Self, String> {
        let text = std::str::from_utf8(file.bytes(bytes)?)
            .map_err(|_| "the vocabulary is not UTF-8")?
            .to_owned();
        let mut pieces = Vec::new();
        let mut start = 0;
        for (id, piece) in (0..).zip(text.split_terminator('\n')) {
            pieces.push((start, start + piece.len(), id));
            start += piece.len() + 1;
        }
        pieces.shrink_to_fit();
        if pieces.len() != count {
            return Err("the vocabulary has the wrong size".into());
        }
        pieces.sort_unstable_by_key(|&(start, end, _)| &text[start..end]);

        let mut list = || {
            let count = file.size("a list of characters", 0..=u32::MAX)?;
            file.numbers::<2>(count)
        };
        let (dropped, alone) = (list()?, list()?);
        let count = file.size("a list of characters", 0..=u32::MAX)?;
        let mapped = file
            .numbers::<4>(count)?
            .into_iter()
            .map(|[from, a, b, c]| {
                let to = [char::from_u32(a)?, char::from_u32(b)?, char::from_u32(c)?];
                Some((from, to))
            })
            .collect::<Option<_>>()
            .ok_or("the model file has a character that does not exist")?;
        Ok(Self {
            text,
            pieces,
            dropped,
            alone,
            mapped,
            longest,
            unknown,
        })
    }

    /// Adds the ids of the pieces of `text` to `ids`.
    pub fn tokens(&self, text: &str, ids: &mut Vec<u32>) {
        let mut word = String::new();
        for c in text.chars() {
            if contains(&self.dropped, c) {
                continue;
            }
            if c.is_whitespace() {
                self.word(&mut word, ids);
                continue;
            }
            for c in self.normal(c).into_iter().filter(|&c| c != '\0') {
                if contains(&self.alone, c) {
                    self.word(&mut word, ids);
                    word.push(c);
                    self.word(&mut word, ids);
                } else {
                    word.push(c);
                }
            }
        }
        self.word(&mut word, ids);
    }

    /// The character in lower case and with no accent, filled with '\0'.
    fn normal(&self, c: char) -> [char; 3] {
        let code = u32::from(c);
        if HANGUL.contains(&code) {
            // A syllable is the number of its lead, vowel, and tail, in the base 28 * 21.
            let index = code - HANGUL.start;
            let tail = match index % 28 {
                0 => 0,
                tail => 0x11a7 + tail,
            };
            return [0x1100 + index / 588, 0x1161 + index % 588 / 28, tail]
                .map(|code| char::from_u32(code).unwrap_or('\0'));
        }
        match self.mapped.binary_search_by_key(&code, |&(from, _)| from) {
            Ok(at) => self.mapped[at].1,
            Err(_) => [c, '\0', '\0'],
        }
    }

    /// Adds the ids of one word, and empties it. The longest piece that fits comes first. A
    /// word with a part that is in no piece is unknown as a whole.
    fn word(&self, word: &mut String, ids: &mut Vec<u32>) {
        if word.is_empty() {
            return;
        }
        let before = ids.len();
        let mut rest = word.as_str();
        let mut key = String::new();
        if word.chars().count() > self.longest {
            rest = "";
            ids.push(self.unknown);
        }
        while !rest.is_empty() {
            let prefix = if ids.len() > before { "##" } else { "" };
            let found = rest.char_indices().rev().find_map(|(at, c)| {
                let end = at + c.len_utf8();
                key.clear();
                key.push_str(prefix);
                key.push_str(&rest[..end]);
                Some((end, self.id(&key)?))
            });
            let Some((end, id)) = found else {
                ids.truncate(before);
                ids.push(self.unknown);
                break;
            };
            ids.push(id);
            rest = &rest[end..];
        }
        word.clear();
    }

    fn id(&self, piece: &str) -> Option<u32> {
        let at = self
            .pieces
            .binary_search_by_key(&piece, |&(start, end, _)| &self.text[start..end])
            .ok()?;
        Some(self.pieces[at].2)
    }
}

/// Whether `c` is in one of the sorted ranges.
fn contains(ranges: &[[u32; 2]], c: char) -> bool {
    let code = u32::from(c);
    let after = ranges.partition_point(|&[first, _]| first <= code);
    after > 0 && code <= ranges[after - 1][1]
}
