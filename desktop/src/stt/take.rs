//! One take, from its first audio to its text.
//!
//! The text follows the audio alone, never the speed of the computer. The
//! model reads full windows while the user talks (`segment`), and the rest of
//! the take in one read. That read starts in the quiet after the speech, so
//! most takes have their text before the key comes up. A take that ends in
//! the middle of speech is read after the release, up to its last sample.

use super::engine::engine_call;
use super::runtime::Model as Trit;
use super::segment::{self, EndOfSpeech, OVERLAP_SAMPLES, WINDOW_SAMPLES};
use super::MAX_TAKE_SAMPLES;
use crossbeam_channel::{Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use trit::Cancel;

/// Audio captured while the user still talks.
pub enum LiveAudio {
    Chunk(Vec<f32>),
    Finish(StopTimes),
}

/// The end of a take's recording.
#[derive(Clone, Copy, Debug)]
pub struct StopTimes {
    /// The user asked the take to stop: a hold came up, a stopping tap went
    /// down, or TDT stopped the take itself. The latency starts here.
    pub asked: Instant,
    /// The UI loop gave the stop to the capture.
    pub dispatched: Instant,
    /// The capture accepts no more audio.
    pub closed: Instant,
    /// The age of the last audio packet when it came, in milliseconds.
    pub packet_age_ms: u64,
}

impl StopTimes {
    pub fn now() -> Self {
        let now = Instant::now();
        Self {
            asked: now,
            dispatched: now,
            closed: now,
            packet_age_ms: 0,
        }
    }
}

/// The text of a take, and what the model did for it.
#[derive(Clone, Debug, Default)]
pub struct Read {
    pub text: String,
    /// Audio covered by this text, counting overlaps only once.
    pub samples: usize,
    /// Total time in Trit for the reads that produced this text.
    pub took: Duration,
    /// Two windows did not join, so the model read the whole take again.
    pub whole_again: bool,
}

/// Trit, with the end that its model needs.
#[derive(Clone)]
pub struct Reader {
    pub(super) engine: Arc<Trit>,
    /// Digital quiet after audio that ends a take
    /// (`ModelSpec::end_quiet_samples`).
    pub end_quiet: usize,
}

impl Reader {
    /// The text of `samples`, empty when `cancel` stopped the read. TDT is
    /// English only: the decoder never writes another language.
    fn read(&self, samples: &[f32], cancel: &Cancel) -> Result<Read, String> {
        engine_call(|| {
            let started = Instant::now();
            let text = self.engine.transcribe(samples, cancel)?;
            Ok(Read {
                text,
                samples: samples.len(),
                took: started.elapsed(),
                whole_again: false,
            })
        })?
    }

    /// `read` for audio that ends a take.
    pub fn read_end(&self, samples: &[f32], cancel: &Cancel) -> Result<Read, String> {
        if self.end_quiet == 0 {
            return self.read(samples, cancel);
        }
        let mut padded = Vec::with_capacity(samples.len() + self.end_quiet);
        padded.extend_from_slice(samples);
        padded.resize(samples.len() + self.end_quiet, 0.0);
        let mut read = self.read(&padded, cancel)?;
        read.samples = samples.len();
        Ok(read)
    }

    /// The text of the whole `take`, from the windows so far and one read of
    /// the rest.
    fn finish(&self, windows: &Windows, take: &[f32], cancel: &Cancel) -> Result<Read, String> {
        if let Some(done) = &windows.done {
            let rest = self.read_end(&take[windows.next..], cancel)?;
            if let Some(read) = done.join(rest, windows.next) {
                return Ok(read);
            }
        }
        // A full retry replaces the discarded windows, including their timings.
        let mut whole = self.read_end(take, cancel)?;
        whole.whole_again = true;
        Ok(whole)
    }
}

/// The windows of a long take that the model has read.
#[derive(Clone)]
struct Windows {
    /// A failed merge requires a whole-take read at the end.
    done: Option<Read>,
    /// Where the next window starts.
    next: usize,
    /// Where the last window ended.
    end: usize,
}

impl Read {
    /// Combine the timings of the same windows that contributed the text.
    fn join(&self, part: Self, start: usize) -> Option<Self> {
        if start == 0 {
            return Some(part);
        }
        Some(Self {
            text: segment::merge(&self.text, &part.text)?,
            samples: start + part.samples,
            took: self.took + part.took,
            whole_again: false,
        })
    }
}

/// The end of the audio that gives the text while the user stays quiet after
/// the speech. It comes from the audio only, so a take has the same text on
/// each computer, under each load, and with each chunk length of the capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuietPoint {
    /// The start of the audio that no window has read.
    window: usize,
    /// The samples of the take that the read gets.
    heard: usize,
}

impl QuietPoint {
    /// `None` while the user talks, and when the last window ended after the
    /// point: that window made a read of the point old. Whether the window or
    /// the look at the point came first does not change the result.
    fn of(speech: &EndOfSpeech, windows: &Windows) -> Option<Self> {
        let heard = speech.read_samples(speech.quiet_after()?);
        (heard >= windows.end).then_some(Self {
            window: windows.next,
            heard,
        })
    }
}

/// A read on its own thread. A drop cancels it.
struct Background<T> {
    engine: Arc<Trit>,
    cancel: Cancel,
    thread: Option<JoinHandle<T>>,
}

impl<T: Send + 'static> Background<T> {
    /// `None` when the system gives no thread.
    fn start(engine: Arc<Trit>, read: impl FnOnce(&Cancel) -> T + Send + 'static) -> Option<Self> {
        let cancel = Cancel::new();
        let flag = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("tdt-read".to_string())
            .spawn(move || read(&flag))
            .ok()?;
        Some(Self {
            engine,
            cancel,
            thread: Some(thread),
        })
    }

    /// Waits for the result. `None` when the thread panicked.
    fn join(mut self) -> Option<T> {
        self.thread.take()?.join().ok()
    }

    /// Cancels the read, and waits for the few milliseconds until it ends.
    /// Trit gives two reads that meet half of the cores each, and the next
    /// read must have them all.
    fn stop(self) -> Option<T> {
        self.engine.cancel(&self.cancel);
        self.join()
    }
}

impl<T> Drop for Background<T> {
    fn drop(&mut self) {
        self.engine.cancel(&self.cancel);
    }
}

/// The take so far.
pub struct Take {
    reader: Reader,
    captured: Vec<f32>,
    windows: Windows,
    speech: EndOfSpeech,
    /// The read of the take that runs in the quiet, and its point.
    ahead: Option<(QuietPoint, Background<Result<Read, String>>)>,
}

impl Take {
    pub fn new(reader: Reader) -> Self {
        let speech = if reader.end_quiet > 0 {
            EndOfSpeech::for_padded_end()
        } else {
            EndOfSpeech::new()
        };
        Self {
            reader,
            captured: Vec::new(),
            windows: Windows {
                done: Some(Read::default()),
                next: 0,
                end: 0,
            },
            speech,
            ahead: None,
        }
    }

    /// Records from `audio` until its `Finish`. Reads run while it waits.
    pub fn record(&mut self, audio: &Receiver<LiveAudio>) -> Result<StopTimes, String> {
        loop {
            let (samples, stop) = receive(audio)?;
            self.push(&samples)?;
            if let Some(stop) = stop {
                return Ok(stop);
            }
            self.read_ahead();
        }
    }

    /// Adds audio, and reads the windows that it fills.
    fn push(&mut self, samples: &[f32]) -> Result<(), String> {
        let room = MAX_TAKE_SAMPLES - self.captured.len();
        self.captured
            .extend_from_slice(&samples[..samples.len().min(room)]);
        while self.windows.done.is_some()
            && self.captured.len() - self.windows.next >= WINDOW_SAMPLES
        {
            // The window supersedes the pending read.
            self.stop_read();
            let start = self.windows.next;
            let end = start + WINDOW_SAMPLES;
            let part = self
                .reader
                .read(&self.captured[start..end], &Cancel::new())?;
            let done = self.windows.done.take();
            self.windows = Windows {
                done: done.and_then(|done| done.join(part, start)),
                next: end - OVERLAP_SAMPLES,
                end,
            };
        }
        self.speech.update(&self.captured);
        Ok(())
    }

    fn stop_read(&mut self) {
        if let Some((_, read)) = self.ahead.take() {
            read.stop();
        }
    }

    /// Only the final transcript can use a read started during a pause.
    fn read_ahead(&mut self) {
        let point = QuietPoint::of(&self.speech, &self.windows);
        if self.ahead.is_some() && self.ahead.as_ref().map(|(at, _)| *at) == point {
            return;
        }
        let Some(point) = point else {
            // New speech makes the read of the quiet old.
            self.stop_read();
            return;
        };
        self.stop_read();
        let (reader, windows) = (self.reader.clone(), self.windows.clone());
        let take = self.captured[..point.heard].to_vec();
        self.ahead = Background::start(reader.engine.clone(), move |cancel| {
            reader.finish(&windows, &take, cancel)
        })
        .map(|read| (point, read));
    }

    /// The text of the take, and its audio.
    pub fn finish(mut self) -> Result<(Read, Vec<f32>), String> {
        if self.captured.is_empty() {
            return Ok((Read::default(), self.captured));
        }
        let point = QuietPoint::of(&self.speech, &self.windows);
        let ahead = self.ahead.take_if(|(at, _)| Some(*at) == point);
        self.stop_read();
        let read = match ahead.and_then(|(_, read)| read.join()) {
            Some(read) => read?,
            None => {
                let end = point.map_or(self.captured.len(), |point| point.heard);
                self.reader
                    .finish(&self.windows, &self.captured[..end], &Cancel::new())?
            }
        };
        Ok((read, self.captured))
    }
}

/// Waits for audio, and takes all that came with it, so that no read starts
/// on audio that is already old. The pump always ends a take with `Finish`:
/// without one, audio can be missing, and part of a text must not look whole.
fn receive(audio: &Receiver<LiveAudio>) -> Result<(Vec<f32>, Option<StopTimes>), String> {
    let cut = || "The recording stopped too early. Try again.".to_string();
    let mut samples = Vec::new();
    let mut next = audio.recv().map_err(|_| cut())?;
    loop {
        match next {
            LiveAudio::Chunk(chunk) => samples.extend(chunk),
            LiveAudio::Finish(stop) => return Ok((samples, Some(stop))),
        }
        next = match audio.try_recv() {
            Ok(next) => next,
            Err(TryRecvError::Empty) => return Ok((samples, None)),
            Err(TryRecvError::Disconnected) => return Err(cut()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SAMPLE_RATE;

    #[test]
    fn trit_time_sums_all_windows_without_counting_recording_time() {
        let window = |text: &str, ms| Read {
            text: text.into(),
            took: Duration::from_millis(ms),
            samples: WINDOW_SAMPLES,
            whole_again: false,
        };
        let first = Read::default()
            .join(
                window("first one two three four five six seven eight", 120),
                0,
            )
            .unwrap();
        let middle = window(
            "one two three four five six seven eight middle nine ten eleven twelve thirteen fourteen fifteen sixteen",
            110,
        );
        let next = first
            .join(middle, WINDOW_SAMPLES - OVERLAP_SAMPLES)
            .unwrap();
        let last = Read {
            samples: 16 * SAMPLE_RATE,
            ..window(
                "nine ten eleven twelve thirteen fourteen fifteen sixteen last",
                70,
            )
        };
        let all = next
            .join(last, 2 * (WINDOW_SAMPLES - OVERLAP_SAMPLES))
            .unwrap();
        assert_eq!(all.samples, 60 * SAMPLE_RATE);
        assert_eq!(all.took, Duration::from_millis(300));
        assert!(all.text.starts_with("first") && all.text.ends_with("last"));
        assert!(first
            .join(window("unrelated", 500), WINDOW_SAMPLES - OVERLAP_SAMPLES)
            .is_none());
    }
}
