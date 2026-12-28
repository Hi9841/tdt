//! Makes the new text from the marks: `groups` and `result` of marks.py.

use std::ops::Range;

use crate::Mark;

/// The text without the corrections. Marks that make no sense change nothing.
///
/// The words of the result have one space between them.
///
/// # Panics
///
/// When `words` and `marks` do not have the same length.
#[must_use]
pub fn result(words: &[&str], marks: &[Mark]) -> String {
    assert_eq!(words.len(), marks.len(), "each word has one mark");
    let Some(corrections) = groups(marks) else {
        return words.join(" ");
    };
    let mut words: Vec<String> = words.iter().map(|&word| word.to_owned()).collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut at = 0;
    for Correction { old, tail, new } in corrections {
        out.extend_from_slice(&words[at..old.start]);
        let first = out.last().is_none_or(|word| word.ends_with(is_end));
        let between = &words[old.end..tail.start];
        let mut moved = words[new.clone()].to_vec();
        let last = split(&words[tail.end - 1]).1;
        let after = tail.end < words.len();
        // A text with no capitals stays so.
        let capital = starts_upper(&words[old.start]);
        let old_mark = split(&words[old.end - 1]).1;
        if let Some(word) = moved.first_mut() {
            if first && capital {
                *word = upper(word);
            } else if !first
                && words[new.start - 1].ends_with(is_end)
                && starts_lower(&words[old.start])
                && !second_is_upper(word)
            {
                // It had a capital only because it started a sentence.
                *word = lower_first(word);
            }
        }
        if let (Some(word), false) = (moved.last_mut(), between.is_empty()) {
            *word = split(word).0.to_owned() + old_mark;
        }
        let nothing = moved.is_empty() && between.is_empty();
        // The new words end the correction.
        let new_ends = !moved.is_empty() && between.is_empty();
        out.append(&mut moved);
        out.extend_from_slice(between);
        if let (Some(word), false) = (out.last_mut(), first && nothing) {
            // The word that now ends the correction takes the punctuation of its end.
            let (core, own) = split(word);
            let mark = if new_ends && new.end == tail.end || !new_ends && own.contains(is_end) {
                own
            } else if after || last.contains(is_end) {
                last
            } else {
                ""
            };
            let question = old_mark.contains('?') && between.is_empty() && mark.contains(is_end);
            let mark = if question { "?" } else { mark };
            *word = format!("{core}{mark}");
        }
        at = tail.end;
        if nothing && first && after && capital {
            words[at] = upper(&words[at]);
        }
    }
    out.extend_from_slice(&words[at..]);
    out.join(" ")
}

/// One correction, as ranges of words.
struct Correction {
    /// The first run of old words.
    old: Range<usize>,
    /// All after the words that stay, to the last marked word.
    tail: Range<usize>,
    /// The run of new words, maybe empty.
    new: Range<usize>,
}

/// The corrections, or `None` for marks that make none.
///
/// The order is: old, words that stay, cut, new, cut. The new words can also come before
/// the only cut words ("at five, six, I mean").
fn groups(marks: &[Mark]) -> Option<Vec<Correction>> {
    // The run of `mark` that starts at `i`.
    let run = |mark, i: usize| {
        let length = marks[i..].iter().take_while(|&&m| m == mark).count();
        i..i + length
    };
    // The end of a run that must have a word.
    let some = |mark, i| Some(run(mark, i)).filter(|run| !run.is_empty());
    let mut found = Vec::new();
    let mut i = run(Mark::Keep, 0).end;
    while i < marks.len() {
        let old = some(Mark::Old, i)?;
        let start = run(Mark::Keep, old.end).end;
        let mut new = run(Mark::New, start);
        i = some(Mark::Cut, new.end)?.end;
        if new.is_empty() {
            // "Monday, no, Tuesday, no wait, Wednesday": old words again.
            while let Some(old) = some(Mark::Old, i) {
                i = some(Mark::Cut, old.end)?.end;
            }
            new = run(Mark::New, i);
            i = run(Mark::Cut, new.end).end;
        }
        found.push(Correction {
            old,
            tail: start..i,
            new,
        });
        i = run(Mark::Keep, i).end;
    }
    Some(found)
}

fn is_end(c: char) -> bool {
    matches!(c, '.' | '?' | '!')
}

/// The word and the punctuation at its end.
fn split(word: &str) -> (&str, &str) {
    match word.trim_end_matches(['.', ',', ';', ':', '?', '!']) {
        "" => (word, ""),
        core => word.split_at(core.len()),
    }
}

/// Whether lower case would change the first character.
fn starts_upper(word: &str) -> bool {
    word.chars()
        .next()
        .is_some_and(|c| !c.to_lowercase().eq([c]))
}

/// Whether the first character is a letter in lower case.
fn starts_lower(word: &str) -> bool {
    word.starts_with(char::is_lowercase)
}

/// Whether the second character is the same in upper case. Then a capital before it is not
/// only the start of a sentence. A word of one character counts too.
fn second_is_upper(word: &str) -> bool {
    word.chars().nth(1).is_none_or(|c| c.to_uppercase().eq([c]))
}

fn lower_first(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars.next().into_iter().flat_map(char::to_lowercase);
    first.chain(chars.clone()).collect()
}

/// The word with its first letter in upper case.
fn upper(word: &str) -> String {
    let Some((at, letter)) = word.char_indices().find(|&(_, c)| is_letter(c)) else {
        return word.to_owned();
    };
    let (before, rest) = word.split_at(at);
    let after = &rest[letter.len_utf8()..];
    format!("{before}{}{after}", letter.to_uppercase())
}

/// Python's `isalpha`: Rust also counts letter numbers and circled letters.
fn is_letter(c: char) -> bool {
    c.is_alphabetic()
        && !c.is_numeric()
        && !matches!(c, '\u{24b6}'..='\u{24e9}' | '\u{1f130}'..='\u{1f189}')
}
