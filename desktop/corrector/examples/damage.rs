//! Checks that a damaged model file gives an error, with no panic and no huge allocation.
//!
//! usage: cargo run --release --example damage MODEL
//!
//! First it cuts the file and changes single bits: the checksum must find each of these.
//! Then it changes the file and makes the checksum right again. Such a file can be a valid
//! model with other weights, so here an error is not needed, but the model must run.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, process};

use corrector::Corrector;

/// Remembers the largest allocation.
struct Largest;

static LARGEST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: all calls go to the system allocator with the same arguments.
unsafe impl GlobalAlloc for Largest {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller keeps the rules of `dealloc`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Largest = Largest;

/// A small random number generator (xorshift), so that each run is the same.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

fn main() {
    let Some(name) = env::args().nth(1) else {
        eprintln!("usage: damage MODEL");
        process::exit(1);
    };
    let good = fs::read(&name).unwrap_or_else(|error| panic!("{name}: {error}"));
    let model = Corrector::from_bytes(&good).expect("the file is good before the damage");
    println!("good file: {} bytes", good.len());
    drop(model);
    let mut random = Random(1);

    let cuts = (0..120).chain((0..200).map(|_| random.below(good.len())));
    for end in cuts.collect::<Vec<_>>() {
        assert!(Corrector::from_bytes(&good[..end]).is_err(), "cut at {end}");
    }
    let mut file = good.clone();
    for _ in 0..200 {
        let (at, bit) = (random.below(file.len()), random.below(8));
        file[at] ^= 1 << bit;
        assert!(Corrector::from_bytes(&file).is_err(), "bit {bit} of {at}");
        file[at] ^= 1 << bit;
    }
    println!("cuts and changed bits: all found");

    let (mut errors, mut worked) = (0, 0);
    LARGEST.store(0, Ordering::Relaxed);
    for round in 0..600 {
        let mut file = good.clone();
        for _ in 0..=random.below(3) {
            match round % 3 {
                // One number of the header, mostly to a small or a very large value.
                0 => {
                    let at = 8 + 4 * random.below(14);
                    let small = random.below(600) as u32;
                    let value = [small, u32::MAX - small, 1 << random.below(32), 0x7fc0_0000];
                    file[at..at + 4].copy_from_slice(&value[random.below(4)].to_le_bytes());
                }
                // Some bytes at the start: the vocabulary and the characters.
                1 => {
                    let at = random.below(300_000.min(file.len()));
                    file[at] = random.below(256) as u8;
                }
                // Anywhere, with a cut.
                _ => {
                    let at = random.below(file.len());
                    file[at] = random.below(256) as u8;
                    file.truncate(at.max(16));
                }
            }
        }
        let end = file.len() - 8;
        let sum = checksum(&file[..end]).to_le_bytes();
        file[end..].copy_from_slice(&sum);
        match Corrector::from_bytes(&file) {
            Ok(model) => {
                worked += 1;
                let _ = model.correct("I want pizza, no wait, tacos. \u{e9}\u{ac01} 5 pm", 0.0);
            }
            Err(_) => errors += 1,
        }
    }
    let largest = LARGEST.load(Ordering::Relaxed);
    println!("changed with a right checksum: {errors} errors, {worked} still work");
    println!("largest allocation: {largest} bytes");
    assert!(largest <= 5 * good.len(), "an allocation is too large");
}

/// The checksum of src/file.rs.
fn checksum(data: &[u8]) -> u64 {
    data.chunks(8).fold(0xcbf2_9ce4_8422_2325, |sum, chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        (sum ^ u64::from_le_bytes(word)).wrapping_mul(0x0100_0000_01b3)
    })
}
