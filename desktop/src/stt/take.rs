//! One take, from its first audio to its text.
//!
//! The text follows the audio alone, never the speed of the computer. The
//! model reads full windows while the user talks (`segment`), and the rest of
//! the take in one read. That read starts in the quiet after the speech, so
//! most takes have their text before the key comes up. A take that ends in
//! the middle of speech is read after the release, up to its last sample.
//!
//! While the user talks, the model also reads what was said so far, for the
//! words on the pill. Those reads are only shown: their audio has no fixed
//! end, so they never become the text of a take.

use super::engine::engine_call;
use super::segment::{self, EndOfSpeech, OVERLAP_SAMPLES, WINDOW_SAMPLES};
use super::MAX_TAKE_SAMPLES;
use crate::SAMPLE_RATE;
use crossbeam_channel::{Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use trit::{Cancel, Options, Trit};

/// Shows the words said so far. It runs on the thread of the read.
pub type ShowWords = Arc<dyn Fn(String) + Send + Sync>;

/// New speech between two reads for the pill: 80 ms, about half a syllable.
const PREVIEW_STEP: usize = SAMPLE_RATE * 2 / 25;
/// The pill has room for the last words only, so its reads start 4 to 8 s
/// before the end: they take the same time in a long take as in a short one.
/// The start moves in whole blocks, because each new start can change words.
const PREVIEW_BLOCK: usize = 4 * SAMPLE_RATE;
/// A read for the pill starts at most once in this many times the length of
/// the last one, so a slow computer spends a quarter of its time on them.
const PREVIEW_PERIOD: f32 = 4.0;
/// A read for the pill that took longer than this met a busy computer, for
/// example a GPU with no free memory. The last read of the take would wait
/// for the next one, so they become rare.
const PREVIEW_SLOW: Duration = Duration::from_millis(120);
const PREVIEW_SLOW_PERIOD: f32 = 12.0;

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
    /// The samples of the last read, the one that ended the text.
    pub samples: usize,
    /// How long that read took.
    pub took: Duration,
    /// Two windows did not join, so the model read the whole take again.
    pub whole_again: bool,
}

/// Trit, with the end that its model needs.
#[derive(Clone)]
pub struct Reader {
    pub engine: Arc<Trit>,
    /// Digital quiet after audio that ends a take
    /// (`ModelSpec::end_quiet_samples`).
    pub end_quiet: usize,
}

impl Reader {
    /// The text of `samples`, empty when `cancel` stopped the read. TDT is
    /// English only: the decoder never writes another language.
    fn read(&self, samples: &[f32], cancel: &Cancel) -> Result<String, String> {
        let options = Options {
            cancel: Some(cancel.clone()),
            ..Options::language("en")
        };
        engine_call(|| self.engine.transcribe_with(samples, &options))
    }

    /// `read` for audio that ends a take.
    pub fn read_end(&self, samples: &[f32], cancel: &Cancel) -> Result<String, String> {
        if self.end_quiet == 0 {
            return self.read(samples, cancel);
        }
        let mut padded = Vec::with_capacity(samples.len() + self.end_quiet);
        padded.extend_from_slice(samples);
        padded.resize(samples.len() + self.end_quiet, 0.0);
        self.read(&padded, cancel)
    }

    /// The text of the whole `take`, from the windows so far and one read of
    /// the rest.
    fn finish(&self, windows: &Windows, take: &[f32], cancel: &Cancel) -> Result<Read, String> {
        let read = |from: usize, whole_again: bool| {
            let started = Instant::now();
            Ok::<_, String>(Read {
                text: self.read_end(&take[from..], cancel)?,
                samples: take.len() - from,
                took: started.elapsed(),
                whole_again,
            })
        };
        if let Some(done) = &windows.text {
            let mut rest = read(windows.next, false)?;
            if let Some(text) = join(done, std::mem::take(&mut rest.text), windows.next) {
                return Ok(Read { text, ..rest });
            }
        }
        read(0, true)
    }
}

/// The windows of a long take that the model has read.
#[derive(Clone)]
struct Windows {
    /// Their text, or `None` once two did not join. The whole take is then
    /// read at its end.
    text: Option<String>,
    /// Where the next window starts.
    next: usize,
    /// Where the last window ended.
    end: usize,
}

/// `text` with `part` added, the text of the window that starts at `start`,
/// or `None` when the two do not join. The first window has nothing to join.
fn join(text: &str, part: String, start: usize) -> Option<String> {
    if start == 0 {
        Some(part)
    } else {
        segment::merge(text, &part)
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
    cancel: Cancel,
    thread: Option<JoinHandle<T>>,
}

impl<T: Send + 'static> Background<T> {
    /// `None` when the system gives no thread.
    fn start(read: impl FnOnce(&Cancel) -> T + Send + 'static) -> Option<Self> {
        let cancel = Cancel::new();
        let flag = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("tdt-read".to_string())
            .spawn(move || read(&flag))
            .ok()?;
        Some(Self {
            cancel,
            thread: Some(thread),
        })
    }

    fn is_done(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the result. `None` when the thread panicked.
    fn join(mut self) -> Option<T> {
        self.thread.take()?.join().ok()
    }

    /// Cancels the read, and waits for the few milliseconds until it ends.
    /// Trit gives two reads that meet half of the cores each, and the next
    /// read must have them all.
    fn stop(self) -> Option<T> {
        self.cancel.cancel();
        self.join()
    }
}

impl<T> Drop for Background<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// The reads for the words on the pill, one at a time.
struct Preview {
    show: ShowWords,
    read: Option<Background<Duration>>,
    /// The length of the take at the start of the last read.
    heard: usize,
    /// The new speech that the next read waits for.
    step: usize,
}

impl Preview {
    fn new(show: ShowWords) -> Self {
        Self {
            show,
            read: None,
            heard: 0,
            step: PREVIEW_STEP,
        }
    }

    /// Ends the read that runs, and sets the pace from its length.
    fn stop(&mut self) {
        if let Some(took) = self.read.take().and_then(Background::stop) {
            let rest = if took > PREVIEW_SLOW {
                PREVIEW_SLOW_PERIOD
            } else {
                PREVIEW_PERIOD
            };
            let period = took.as_secs_f32() * rest * SAMPLE_RATE as f32;
            self.step = PREVIEW_STEP.max(period as usize);
        }
    }

    /// Starts a read of the last words of `take`, when the last read ended
    /// and there is enough new speech.
    fn update(&mut self, reader: &Reader, take: &[f32]) {
        if self.read.as_ref().is_some_and(|read| !read.is_done()) {
            return;
        }
        self.stop();
        if take.len() < self.heard + self.step {
            return;
        }
        self.heard = take.len();
        let start = (take.len() / PREVIEW_BLOCK).saturating_sub(1) * PREVIEW_BLOCK;
        let (reader, speech) = (reader.clone(), take[start..].to_vec());
        let show = Arc::clone(&self.show);
        self.read = Background::start(move |cancel| {
            let started = Instant::now();
            if let Ok(words) = reader.read_end(&speech, cancel) {
                if !cancel.is_cancelled() {
                    show(words);
                }
            }
            started.elapsed()
        });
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
    preview: Option<Preview>,
}

impl Take {
    pub fn new(reader: Reader, show: Option<ShowWords>) -> Self {
        let speech = if reader.end_quiet > 0 {
            EndOfSpeech::for_padded_end()
        } else {
            EndOfSpeech::new()
        };
        Self {
            reader,
            captured: Vec::new(),
            windows: Windows {
                text: Some(String::new()),
                next: 0,
                end: 0,
            },
            speech,
            ahead: None,
            preview: show.map(Preview::new),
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
        while self.windows.text.is_some()
            && self.captured.len() - self.windows.next >= WINDOW_SAMPLES
        {
            // The window makes these reads old.
            self.stop_reads();
            let start = self.windows.next;
            let end = start + WINDOW_SAMPLES;
            let part = self
                .reader
                .read(&self.captured[start..end], &Cancel::new())?;
            let done = self.windows.text.take();
            self.windows = Windows {
                text: done.and_then(|done| join(&done, part, start)),
                next: end - OVERLAP_SAMPLES,
                end,
            };
        }
        self.speech.update(&self.captured);
        Ok(())
    }

    fn stop_reads(&mut self) {
        if let Some((_, read)) = self.ahead.take() {
            read.stop();
        }
        if let Some(preview) = &mut self.preview {
            preview.stop();
        }
    }

    /// In the quiet, reads the take before the user ends it. While the user
    /// talks, reads the words for the pill.
    fn read_ahead(&mut self) {
        let point = QuietPoint::of(&self.speech, &self.windows);
        if self.ahead.is_some() && self.ahead.as_ref().map(|(at, _)| *at) == point {
            return;
        }
        let Some(point) = point else {
            // New speech makes the read of the quiet old.
            if let Some((_, read)) = self.ahead.take() {
                read.stop();
            }
            if let Some(preview) = self.preview.as_mut().filter(|_| self.speech.started()) {
                preview.update(&self.reader, &self.captured);
            }
            return;
        };
        self.stop_reads();
        let show = self
            .preview
            .as_ref()
            .map(|preview| Arc::clone(&preview.show));
        let (reader, windows) = (self.reader.clone(), self.windows.clone());
        let take = self.captured[..point.heard].to_vec();
        self.ahead = Background::start(move |cancel| {
            let read = reader.finish(&windows, &take, cancel);
            if let (Some(show), Ok(read)) = (show, &read) {
                if !cancel.is_cancelled() {
                    show(read.text.clone());
                }
            }
            read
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
        self.stop_reads();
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
