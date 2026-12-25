//! Shows what the model does with each line of a file.
//!
//! usage: corrector-check MODEL FILE [marks | fix | probabilities | tokens | time]
//!        corrector-check result FILE
//!
//! `marks` (the default) prints the text with its marks, as in SPEC.md, and the result.
//! `probabilities` prints the four of each word, `tokens` the ids, and `time` the tokens and
//! the best time of 20 calls in milliseconds. `compare.py` reads these.
//! `result` needs no model: its lines are the marks as digits, a space, and the words.

use std::hint::black_box;
use std::time::Instant;
use std::{env, fs, process};

use corrector::{result, words, Corrector, Mark};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["result", file] => read(file).map(|lines| lines.lines().for_each(print_result)),
        [model, file] => run(model, file, "marks"),
        [model, file, what] => run(model, file, what),
        _ => Err(
            "usage: corrector-check MODEL FILE [marks | fix | probabilities | tokens | time]"
                .into(),
        ),
    };
    if let Err(error) = done {
        eprintln!("{error}");
        process::exit(1);
    }
}

fn read(name: &str) -> Result<String, String> {
    fs::read_to_string(name).map_err(|error| format!("{name}: {error}"))
}

fn run(model: &str, file: &str, what: &str) -> Result<(), String> {
    let bytes = fs::read(model).map_err(|error| format!("{model}: {error}"))?;
    let start = Instant::now();
    let model = Corrector::from_bytes(&bytes)?;
    if what == "time" {
        println!("load {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    }
    // Not `lines`, which would also take a carriage return away.
    for line in read(file)?.split_terminator('\n') {
        match what {
            "marks" => print_marks(line, &model),
            "probabilities" => {
                for p in model.probabilities(line) {
                    print!("{:e} {:e} {:e} {:e};", p[0], p[1], p[2], p[3]);
                }
                println!();
            }
            // The new text, or the old one when the model is less than 99.5 % sure (matches TDT).
            "fix" => println!("{}", model.correct(line, 0.995).as_deref().unwrap_or(line)),
            "tokens" => {
                let ids: Vec<String> = model.tokens(line).iter().map(u32::to_string).collect();
                println!("{}", ids.join(" "));
            }
            "time" => {
                // Warm up persistent buffers before measuring.
                black_box(model.marks(black_box(line)));
                let mut times: Vec<f64> = (0..20)
                    .map(|_| {
                        let start = Instant::now();
                        black_box(model.marks(black_box(line)));
                        start.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                let tokens = model.tokens(line).len() + 2;
                println!(
                    "{tokens} tokens min {:.2} ms | p50 {:.2} ms | p95 {:.2} ms",
                    times[0],
                    times[times.len() / 2],
                    times[(times.len() * 95) / 100]
                );
            }
            _ => return Err(format!("no such thing to show: {what}")),
        }
    }
    Ok(())
}

/// Brackets around each run of words with the same mark, and the result below.
fn print_marks(line: &str, model: &Corrector) {
    let marks = model.marks(line).0;
    let mut last = Mark::Keep;
    let mut text = String::new();
    for (word, &mark) in words(line).zip(&marks) {
        if mark != last {
            text.push_str(brackets(last).1);
        }
        if !text.is_empty() {
            text.push(' ');
        }
        if mark != last {
            text.push_str(brackets(mark).0);
        }
        text.push_str(word);
        last = mark;
    }
    println!(
        "{text}{}\n-> {}",
        brackets(last).1,
        model.correct(line, 0.0).as_deref().unwrap_or(line)
    );
}

fn brackets(mark: Mark) -> (&'static str, &'static str) {
    match mark {
        Mark::Keep => ("", ""),
        Mark::Old => ("[", "]"),
        Mark::Cut => ("{", "}"),
        Mark::New => ("<", ">"),
    }
}

fn print_result(line: &str) {
    let (marks, text) = line.split_once(' ').unwrap_or((line, ""));
    let marks: Vec<Mark> = marks
        .bytes()
        .map(|digit| Mark::ALL[usize::from(digit - b'0')])
        .collect();
    println!("{}", result(&words(text).collect::<Vec<_>>(), &marks));
}
