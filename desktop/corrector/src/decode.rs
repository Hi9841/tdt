//! The most likely marks that make valid corrections: `decode` of decode.py.

use crate::model::LABELS;
use crate::Mark;

/// A place in a correction: the mark of the word there, and the places that
/// can come before it. The order is: old, words that stay, cut, new, cut.
struct Place {
    mark: Mark,
    before: &'static [usize],
}

const KEPT: usize = 0;
const FIRST: usize = 1;
const BETWEEN: usize = 2;
const CUTS: usize = 3;
/// "Monday, no, Tuesday, no wait, Wednesday": old words again.
const AGAIN: usize = 4;
const NEWS: usize = 5;
const AFTER: usize = 6;
/// The new words before the only cut words: "at five, six, I mean".
const EARLY: usize = 7;
const CLOSE: usize = 8;

const PLACES: [Place; 9] = [
    Place {
        mark: Mark::Keep,
        before: &OPEN,
    },
    Place {
        mark: Mark::Old,
        before: &[FIRST, KEPT, NEWS, AFTER, CLOSE],
    },
    Place {
        mark: Mark::Keep,
        before: &[BETWEEN, FIRST],
    },
    Place {
        mark: Mark::Cut,
        before: &[CUTS, FIRST, BETWEEN, AGAIN],
    },
    Place {
        mark: Mark::Old,
        before: &[AGAIN, CUTS],
    },
    Place {
        mark: Mark::New,
        before: &[NEWS, CUTS],
    },
    Place {
        mark: Mark::Cut,
        before: &[AFTER, NEWS],
    },
    Place {
        mark: Mark::New,
        before: &[EARLY, FIRST, BETWEEN],
    },
    Place {
        mark: Mark::Cut,
        before: &[CLOSE, EARLY],
    },
];
/// A text can end at these places, and the next word can stay.
const OPEN: [usize; 5] = [KEPT, CUTS, NEWS, AFTER, CLOSE];

/// The place of `among` with the highest score, and the first of equal ones.
fn best(among: &[usize], score: &[f64; PLACES.len()]) -> usize {
    let mut best = among[0];
    for &place in among {
        if score[place] > score[best] {
            best = place;
        }
    }
    best
}

/// The best marks for the probabilities of each word, and how sure they are:
/// the lowest probability of a word that does not stay, or 1.
pub(crate) fn decode(probabilities: &[[f32; LABELS]]) -> (Vec<Mark>, f32) {
    let log = |row: &[f32; LABELS], mark: Mark| f64::from(row[mark as usize]).max(1e-9).ln();
    let Some((first, rest)) = probabilities.split_first() else {
        return (Vec::new(), 1.0);
    };
    let mut score = [f64::NEG_INFINITY; PLACES.len()];
    for place in [KEPT, FIRST] {
        score[place] = log(first, PLACES[place].mark);
    }
    let mut back = Vec::with_capacity(rest.len());
    for row in rest {
        let from: [usize; PLACES.len()] =
            std::array::from_fn(|place| best(PLACES[place].before, &score));
        score = std::array::from_fn(|place| score[from[place]] + log(row, PLACES[place].mark));
        back.push(from);
    }
    let mut place = best(&OPEN, &score);
    let mut marks = vec![PLACES[place].mark];
    for from in back.iter().rev() {
        place = from[place];
        marks.push(PLACES[place].mark);
    }
    marks.reverse();
    let sure = marks
        .iter()
        .zip(probabilities)
        .filter(|(&mark, _)| mark != Mark::Keep)
        .map(|(&mark, row)| row[mark as usize])
        .fold(1.0, f32::min);
    (marks, sure)
}
