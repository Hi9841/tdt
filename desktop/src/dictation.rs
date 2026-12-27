//! One take: the pump thread that moves the captured audio to the engine,
//! the engine thread that makes the text, and the end of the take.

use crate::audio::recorder::CaptureHandle;
use crate::audio::{play_sound, AudioRecorder, LiveWave, SoundEffect};
use crate::config::{AppStats, Settings};
use crate::hotkey::wake_loop;
#[cfg(any(windows, target_os = "macos"))]
use crate::hotkey::{
    current_binding, input_held, note_user_typed, typed_generation, user_typed_since,
};
use crate::paste::{DeliveryOutcome, DeliverySteps, PasteInjector};
#[cfg(any(windows, target_os = "macos"))]
use crate::paste::{Inserted, NotTyped};
use crate::priority;
use crate::ui::window_util;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use voice_stt_desktop::log;
use voice_stt_desktop::stt::{
    corrections, remove_fillers, EngineSlot, ErrorKind, Latency, LiveAudio, LiveTranscript,
    StopTimes, SttEngine, TakeOptions,
};

/// The words said so far, for the pill to sample on each frame.
#[derive(Clone, Default)]
pub struct LiveWords(Arc<Mutex<String>>);

impl LiveWords {
    fn set(&self, words: String) {
        *self.0.lock() = words;
    }

    /// The words, when they are not the ones in `shown`.
    pub fn newer_than(&self, shown: &str) -> Option<String> {
        let words = self.0.lock();
        (*words != shown).then(|| words.clone())
    }
}

/// A take from its start until its pump has sent the last audio.
struct LiveTake {
    stop: Arc<Mutex<Option<StopTimes>>>,
    done: Arc<AtomicBool>,
    discard: Arc<AtomicBool>,
    /// The engine thread finished (its result was sent or discarded).
    engine_done: Arc<AtomicBool>,
    /// When the take was discarded (Unix ms), or 0. Bounds how long a hung
    /// engine thread can hold a silent restart pending.
    discarded_at_ms: Arc<AtomicU64>,
    typing_generation: Arc<AtomicU64>,
    handle: CaptureHandle,
}

/// Marks the engine thread done on drop, including a panic unwind.
struct EngineDone(Arc<AtomicBool>);

impl Drop for EngineDone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl LiveTake {
    /// Starts the pump of `handle`, and the engine thread when there is an
    /// engine. `on_result` gets the text or the error of the engine, unless
    /// the take was discarded.
    fn start(
        handle: CaptureHandle,
        engine: Option<Arc<SttEngine>>,
        options: TakeOptions,
        typing_generation: u64,
        on_result: impl FnOnce(Result<LiveTranscript, String>, u64) + Send + 'static,
    ) -> Self {
        let take = Self {
            stop: Arc::new(Mutex::new(None)),
            done: Arc::new(AtomicBool::new(false)),
            discard: Arc::new(AtomicBool::new(false)),
            engine_done: Arc::new(AtomicBool::new(engine.is_none())),
            discarded_at_ms: Arc::new(AtomicU64::new(0)),
            typing_generation: Arc::new(AtomicU64::new(typing_generation)),
            handle,
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        if let Some(engine) = engine {
            let discard = Arc::clone(&take.discard);
            let engine_done = Arc::clone(&take.engine_done);
            let typing_generation = Arc::clone(&take.typing_generation);
            std::thread::spawn(move || {
                let _done = EngineDone(engine_done);
                priority::raise_thread();
                let result = engine.transcribe(&rx, options);
                if !discard.load(Ordering::SeqCst) {
                    on_result(result, typing_generation.load(Ordering::SeqCst));
                }
            });
        } else {
            drop(rx);
        }
        let handle = take.handle.clone();
        let stop = Arc::clone(&take.stop);
        let done = Arc::clone(&take.done);
        std::thread::spawn(move || {
            priority::raise_thread();
            while stop.lock().is_none() && !handle.limit_reached() {
                let chunk = handle.drain();
                if chunk.is_empty() {
                    handle.wait_for_audio(Duration::from_millis(8));
                } else {
                    let _ = tx.send(LiveAudio::Chunk(chunk));
                }
            }
            let rest = handle.stop();
            if !rest.is_empty() {
                let _ = tx.send(LiveAudio::Chunk(rest));
            }
            let stop = stop.lock().unwrap_or_else(|| StopTimes {
                packet_age_ms: handle.packet_age_ms(),
                ..StopTimes::now()
            });
            done.store(true, Ordering::SeqCst);
            let _ = tx.send(LiveAudio::Finish(stop));
        });
        take
    }

    fn stop(&self, asked: Instant) {
        let mut stop = self.stop.lock();
        if stop.is_none() {
            let dispatched = Instant::now();
            self.handle.close();
            *stop = Some(StopTimes {
                asked,
                dispatched,
                closed: Instant::now(),
                packet_age_ms: self.handle.packet_age_ms(),
            });
        }
    }

    fn discard_and_stop(&self) {
        self.discarded_at_ms
            .store(voice_stt_desktop::now_ms().max(1), Ordering::SeqCst);
        self.discard.store(true, Ordering::SeqCst);
        self.stop(Instant::now());
    }

    /// How long ago the take was discarded, if it was.
    fn discarded_for(&self) -> Option<Duration> {
        let at = self.discarded_at_ms.load(Ordering::SeqCst);
        (at > 0).then(|| Duration::from_millis(voice_stt_desktop::now_ms().saturating_sub(at)))
    }

    fn discard(self) {
        self.discard_and_stop();
    }

    fn engine_done(&self) -> bool {
        self.engine_done.load(Ordering::SeqCst)
    }

    fn is_held(&self) -> bool {
        self.stop.lock().is_none() && !self.done.load(Ordering::SeqCst)
    }

    /// The pump has sent the last audio.
    fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// The take reached the take limit. The pump stops there.
    fn at_limit(&self) -> bool {
        self.handle.limit_reached()
    }
}

/// A change that the pill must show. `Dictation` gives them in order; the
/// UI loop gives each one to the view.
pub enum ViewChange {
    Error(String, ErrorKind),
    /// No speech model: say so, and open Settings.
    NeedModel,
    Listening {
        wave: Option<LiveWave>,
        words: LiveWords,
        #[cfg(windows)]
        target: Option<isize>,
    },
    Transcribing {
        at_limit: bool,
    },
    Success {
        transcription_ms: u64,
        notice: Option<(String, ErrorKind)>,
    },
    #[cfg(any(windows, target_os = "macos"))]
    PostDelivery {
        clipboard_failed: bool,
    },
    TakeError(String),
    NoSpeech,
    MicrophoneReady,
}

/// Where the dictation is. The view shows it; only `Dictation` changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// Capture accepts microphone audio.
    Recording,
    /// The engine makes the text of the take.
    Transcribing,
}

/// A take whose stream gave no audio starts again one time, with the
/// microphone opened again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Restart {
    None,
    /// The silent take is gone; the next press starts it again, with no
    /// start sound.
    Pending(u64),
    /// The take started again. It does not start again a second time, and
    /// its result says that the first words can be missing.
    Reopened,
}

/// The press of a shortcut, a click on the pill, or the release.
#[derive(Clone, Copy, Debug)]
pub enum Input {
    #[cfg(any(windows, target_os = "macos"))]
    Press { asked: Instant, generation: u64 },
    #[cfg(any(windows, target_os = "macos"))]
    HoldReleased { asked: Instant, generation: u64 },
    #[cfg(any(windows, target_os = "macos"))]
    Toggled(Instant),
    #[cfg(target_os = "linux")]
    Toggle,
    #[cfg(target_os = "linux")]
    Start,
    #[cfg(target_os = "linux")]
    Stop,
}

#[cfg(target_os = "linux")]
fn typed_generation() -> u64 {
    0
}

/// The dictation of TDT: the microphone, the take, and the state between
/// the shortcut and the text. The UI loop gives it the input and shows the
/// changes it returns.
pub struct Dictation {
    phase: Phase,
    #[cfg(any(windows, target_os = "macos"))]
    take_id: u64,
    /// The last take. It stays after its end until its pump is done, so a
    /// new take does not start next to it.
    take: Option<LiveTake>,
    recorder: Option<AudioRecorder>,
    /// The take recorded when the shortcut went down. A tap stops only a
    /// take that it did not start.
    recording_before_press: bool,
    /// The take stopped at the take limit.
    limit_notice: bool,
    /// A microphone that failed during the take, for the notice after its text.
    microphone_lost: Option<String>,
    restart: Restart,
    engine: EngineSlot,
    injector: Arc<PasteInjector>,
    settings: Settings,
    events_tx: crossbeam_channel::Sender<InternalEvent>,
    events_rx: crossbeam_channel::Receiver<InternalEvent>,
}

impl Dictation {
    pub fn new(
        recorder: Option<AudioRecorder>,
        engine: EngineSlot,
        settings: Settings,
        injector: Arc<PasteInjector>,
    ) -> Self {
        let (events_tx, events_rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::Idle,
            #[cfg(any(windows, target_os = "macos"))]
            take_id: 0,
            take: None,
            recorder,
            recording_before_press: false,
            limit_notice: false,
            microphone_lost: None,
            restart: Restart::None,
            engine,
            injector,
            settings,
            events_tx,
            events_rx,
        }
    }

    /// A take records or transcribes: the UI loop polls fast.
    pub fn is_busy(&self) -> bool {
        self.phase != Phase::Idle
    }

    fn recording(&self) -> bool {
        self.phase == Phase::Recording
    }

    /// The user chose Retry microphone. Opening the microphone makes COM
    /// calls that can run a message loop: call this between view updates.
    pub fn retry_microphone(&mut self) -> Vec<ViewChange> {
        if self.is_busy() {
            return Vec::new();
        }
        match AudioRecorder::new() {
            Ok(recorder) => {
                log::note(&format!("Microphone: {}", recorder.describe()));
                #[cfg(any(windows, target_os = "macos"))]
                {
                    self.recorder = Some(recorder);
                }
                vec![ViewChange::MicrophoneReady]
            }
            Err(error) => vec![ViewChange::Error(
                if cfg!(target_os = "macos") {
                    format!(
                        "Could not open the microphone. Check macOS Microphone permission and try again. {error}"
                    )
                } else {
                    format!(
                        "Could not open the microphone. Check microphone access and try again. {error}"
                    )
                },
                ErrorKind::Microphone,
            )],
        }
    }

    /// TDT quits: the take ends with no text.
    pub fn quit(&mut self) {
        if let Some(take) = self.take.take() {
            take.discard();
        }
    }

    /// Process completed takes before new input. A pill click starts an idle take.
    pub fn step(
        &mut self,
        mut input: Vec<Input>,
        clicked: bool,
        stop_requested: bool,
    ) -> Vec<ViewChange> {
        let mut changes = Vec::new();
        // Drain any completed take before handling new input so a quick second
        // shortcut press is never dropped behind an already-finished take.
        self.take_results(&mut changes);
        if clicked && !self.is_busy() {
            #[cfg(any(windows, target_os = "macos"))]
            {
                input.push(Input::Press {
                    asked: Instant::now(),
                    generation: typed_generation(),
                });
                input.push(Input::Toggled(Instant::now()));
            }
            #[cfg(target_os = "linux")]
            input.push(Input::Start);
        }
        // The take must stop in this step.
        let mut stop_now = self.check_stream(&mut changes);
        let at_limit = self.recording() && self.take.as_ref().is_some_and(LiveTake::at_limit);
        if self.recording() && (at_limit || stop_requested) {
            if stop_requested {
                // As a stop press of the shortcut does: only keys typed after
                // the stop keep the text off the app.
                if let Some(take) = &self.take {
                    take.typing_generation
                        .store(typed_generation(), Ordering::SeqCst);
                }
            }
            self.limit_notice = at_limit;
            stop_now = true;
        }
        // A silent restart whose discarded take has fully ended presses
        // again now; until then the press below returns at its busy guard
        // and the retry happens on the next step. A discarded take whose
        // engine thread has not exited for 30 s (a hung decode) is dropped
        // instead, so the shortcut cannot wedge quietly.
        if let Restart::Pending(_generation) = self.restart {
            let wedged = self.take.as_ref().is_some_and(|take| {
                !take.engine_done()
                    && take
                        .discarded_for()
                        .is_some_and(|for_how_long| for_how_long >= Duration::from_secs(30))
            });
            if wedged {
                self.take = None;
                self.restart = Restart::None;
                changes.push(ViewChange::Error(
                    "The previous speech job did not finish. Press the shortcut to dictate again."
                        .into(),
                    ErrorKind::Other,
                ));
            } else if self.take.as_ref().is_none_or(LiveTake::engine_done) {
                self.take = None;
                // A press the user already made consumes the restart
                // itself; jumping ahead of it would stop the restarted
                // take at birth. A release means the user let go, so the
                // restart has no purpose.
                #[cfg(any(windows, target_os = "macos"))]
                let (restart, pressed) = (
                    Input::Press {
                        asked: Instant::now(),
                        generation: _generation,
                    },
                    input.iter().any(|i| matches!(i, Input::Press { .. })),
                );
                #[cfg(target_os = "linux")]
                let (restart, pressed) = (
                    Input::Start,
                    input
                        .iter()
                        .any(|i| matches!(i, Input::Start | Input::Toggle)),
                );
                if input.is_empty() {
                    input.push(restart);
                } else if !pressed {
                    self.restart = Restart::None;
                }
            }
        }
        for input in input {
            match input {
                #[cfg(any(windows, target_os = "macos"))]
                Input::Press { asked, generation } => {
                    self.press(asked, generation, &mut changes, &mut stop_now)
                }
                #[cfg(any(windows, target_os = "macos"))]
                Input::HoldReleased { asked, generation } => {
                    self.release(asked, Some(generation), &mut stop_now)
                }
                #[cfg(any(windows, target_os = "macos"))]
                Input::Toggled(asked) => self.release(asked, None, &mut stop_now),
                #[cfg(target_os = "linux")]
                Input::Start | Input::Toggle if !self.is_busy() => {
                    self.press(Instant::now(), 0, &mut changes, &mut stop_now)
                }
                #[cfg(target_os = "linux")]
                Input::Toggle | Input::Stop if self.recording() => stop_now = true,
                #[cfg(target_os = "linux")]
                Input::Toggle | Input::Start | Input::Stop => {}
            }
        }
        if self.recording() && self.take.as_ref().is_some_and(LiveTake::is_done) {
            if self.take.as_ref().is_some_and(LiveTake::at_limit) {
                self.limit_notice = true;
            }
            stop_now = true;
        }
        if stop_now && self.recording() {
            if let Some(take) = &self.take {
                take.stop(Instant::now());
            }
            self.phase = Phase::Transcribing;
            play_sound(SoundEffect::StopListening);
            changes.push(ViewChange::Transcribing {
                at_limit: self.limit_notice,
            });
        }
        self.take_results(&mut changes);
        #[cfg(target_os = "linux")]
        if !self.recording() {
            self.recorder = None;
        }
        #[cfg(any(windows, target_os = "macos"))]
        if !self.is_busy() {
            if let Some(recorder) = &self.recorder {
                recorder.pause_input();
            }
        }
        changes
    }

    /// A stream error, or a stream that stopped during the take. Returns
    /// true when the take must stop.
    fn check_stream(&mut self, changes: &mut Vec<ViewChange>) -> bool {
        let recording = self.recording();
        let Some(error) = self.recorder.as_ref().and_then(|recorder| {
            recorder.take_error().or_else(|| {
                (recording && recorder.stalled()).then(|| {
                    "The microphone stopped during the recording. Check the input device and try again.".to_string()
                })
            })
        }) else {
            return false;
        };
        let silent = self
            .recorder
            .as_ref()
            .is_some_and(|recorder| recorder.captured_samples() == 0);
        let held = self.take.as_ref().is_some_and(LiveTake::is_held);
        // The next press opens the microphone again.
        self.recorder = None;
        if recording && silent && held && self.restart == Restart::None {
            // The stream gave no audio in this take, as it can after the PC
            // wakes. The user still talks, so open the microphone again in
            // this press.
            log::note(&format!(
                "The microphone gave no audio. TDT opens it again in the same take. {error}"
            ));
            // Keep the discarded take until its engine thread exits: the
            // restarted press retries each step instead of starting a
            // second decode next to it.
            let generation = self.take.as_ref().map_or_else(typed_generation, |take| {
                let generation = take.typing_generation.load(Ordering::SeqCst);
                take.discard_and_stop();
                generation
            });
            self.phase = Phase::Idle;
            self.restart = Restart::Pending(generation);
            false
        } else if self.is_busy() {
            // The audio before the failure is already with the engine:
            // finish the take, then say why it ended.
            self.microphone_lost = Some(error);
            recording
        } else {
            changes.push(ViewChange::Error(error, ErrorKind::Microphone));
            false
        }
    }

    fn press(
        &mut self,
        asked: Instant,
        generation: u64,
        changes: &mut Vec<ViewChange>,
        stop_now: &mut bool,
    ) {
        // Snapshot the before-press state; it is cleared on every release,
        // so a swallowed press can never stop a take it did not start.
        self.recording_before_press = self.recording();
        if self.recording() && !*stop_now {
            if let Some(take) = &self.take {
                take.typing_generation.store(generation, Ordering::SeqCst);
            }
            self.stop_on_shortcut(asked);
            *stop_now = true;
        }
        // One take at a time: the recorder and the engine have one session.
        // A discarded take counts until its engine thread has exited.
        let pump_busy = self
            .take
            .as_ref()
            .is_some_and(|take| !take.is_done() || !take.engine_done());
        if self.is_busy() || pump_busy {
            return;
        }
        let restarted = matches!(self.restart, Restart::Pending(_));
        self.restart = if restarted {
            Restart::Reopened
        } else {
            Restart::None
        };
        if self.engine.get().is_none() {
            changes.push(ViewChange::NeedModel);
            return;
        }
        // A stream that does not start again is opened again too.
        let reopen = self.recorder.as_ref().and_then(|recorder| {
            recorder
                .reopen_reason()
                .or_else(|| recorder.resume_input().err())
        });
        if self.recorder.is_none() || reopen.is_some() {
            self.recorder = None;
            match AudioRecorder::new() {
                Ok(recorder) => {
                    let reason = reopen
                        .map(|reason| format!(", opened again: {reason}"))
                        .unwrap_or_default();
                    log::note(&format!("Microphone: {}{reason}", recorder.describe()));
                    self.recorder = Some(recorder);
                }
                Err(error) => {
                    changes.push(ViewChange::Error(
                        format!("Could not open the microphone. Connect a microphone and retry. {error}"),
                        ErrorKind::Microphone,
                    ));
                    return;
                }
            }
        }
        let Some(recorder) = &self.recorder else {
            return;
        };
        // Capture first: the buffer holds the audio until the pump drains it.
        recorder.start();
        #[cfg(any(windows, target_os = "macos"))]
        let take_id = {
            self.take_id = self.take_id.wrapping_add(1);
            self.take_id
        };
        // Each take keeps its own destination, even if another take starts later.
        let target = window_util::dictation_target_window();
        let handle = recorder.handle();
        let wave = recorder.live_wave();
        self.limit_notice = false;
        let events = self.events_tx.clone();
        let injector = Arc::clone(&self.injector);
        let settings = self.settings.clone();
        let words = LiveWords::default();
        let (use_dictionary, show_words) =
            settings.get(|config| (config.use_dictionary, config.show_pill && config.show_words));
        let options = TakeOptions {
            use_dictionary,
            show_words: show_words.then(|| {
                let words = words.clone();
                Arc::new(move |said| words.set(said)) as _
            }),
        };
        self.take = Some(LiveTake::start(
            handle,
            self.engine.get(),
            options,
            generation,
            move |result, _generation| {
                match result {
                    Ok(result) => {
                        let delivery = DeliveryTarget {
                            window: target,
                            #[cfg(any(windows, target_os = "macos"))]
                            generation: _generation,
                            #[cfg(any(windows, target_os = "macos"))]
                            take_id,
                        };
                        deliver_transcript(result, injector, events, &settings, delivery);
                    }
                    // The engine's errors are written for the user.
                    Err(error) => emit_event(&events, InternalEvent::TranscribeError(error)),
                }
            },
        ));
        if !restarted {
            play_sound(SoundEffect::StartListening);
        }
        self.phase = Phase::Recording;
        changes.push(ViewChange::Listening {
            wave: Some(wave),
            words,
            #[cfg(windows)]
            target,
        });
    }

    /// A hold always stops; a tap only stops a take that it did not start.
    #[cfg(any(windows, target_os = "macos"))]
    fn release(&mut self, asked: Instant, hold_generation: Option<u64>, stop_now: &mut bool) {
        let should_stop = hold_generation.is_some() || self.recording_before_press;
        self.recording_before_press = false;
        if should_stop && self.recording() && !*stop_now {
            if let (Some(take), Some(generation)) = (&self.take, hold_generation) {
                take.typing_generation.store(generation, Ordering::SeqCst);
            }
            self.stop_on_shortcut(asked);
            *stop_now = true;
        }
    }

    fn stop_on_shortcut(&self, asked: Instant) {
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(vk) = input_held(current_binding().vk) {
            note_user_typed(vk);
        }
        if let Some(take) = &self.take {
            take.stop(asked);
        }
    }

    /// The results of the engine thread.
    fn take_results(&mut self, changes: &mut Vec<ViewChange>) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                InternalEvent::TranscribeSuccess {
                    notice,
                    transcription_ms,
                } => {
                    let late_start = self.end_take();
                    play_sound(SoundEffect::Success);
                    let notice = notice
                        .map(|notice| (notice, ErrorKind::Other))
                        .or(self
                            .microphone_lost
                            .take()
                            .map(|lost| (lost, ErrorKind::Microphone)))
                        .or_else(|| {
                            late_start.then(|| {
                                (
                                    "The microphone started late, so the first words can be missing."
                                        .to_string(),
                                    ErrorKind::Other,
                                )
                            })
                        });
                    changes.push(ViewChange::Success {
                        transcription_ms,
                        notice,
                    });
                }
                #[cfg(any(windows, target_os = "macos"))]
                InternalEvent::PostDelivery {
                    take_id,
                    clipboard_failed,
                } => {
                    changes.push(ViewChange::PostDelivery {
                        clipboard_failed: clipboard_failed
                            && self.take_id == take_id
                            && !self.is_busy(),
                    });
                }
                InternalEvent::TranscribeError(error) => {
                    self.microphone_lost = None;
                    self.end_take();
                    play_sound(SoundEffect::Error);
                    changes.push(ViewChange::TakeError(error));
                }
                InternalEvent::NoSpeech => {
                    self.end_take();
                    if let Some(error) = self.microphone_lost.take() {
                        changes.push(ViewChange::Error(error, ErrorKind::Microphone));
                        continue;
                    }
                    changes.push(ViewChange::NoSpeech);
                }
            }
        }
    }

    /// The engine gave the result of the take, so the take is over, also
    /// when the loop has not seen the end of its pump yet. Returns true when
    /// the take started again late (`Restart::Reopened`).
    fn end_take(&mut self) -> bool {
        if self.recording() {
            if let Some(take) = &self.take {
                take.stop(Instant::now());
            }
        }
        self.phase = Phase::Idle;
        let late_start = self.restart == Restart::Reopened;
        if late_start {
            self.restart = Restart::None;
        }
        late_start
    }
}

/// What the engine thread of a take tells the UI loop.
enum InternalEvent {
    TranscribeSuccess {
        notice: Option<String>,
        transcription_ms: u64,
    },
    #[cfg(any(windows, target_os = "macos"))]
    PostDelivery {
        take_id: u64,
        clipboard_failed: bool,
    },
    TranscribeError(String),
    NoSpeech,
}

struct DeliveryTarget {
    window: Option<isize>,
    #[cfg(any(windows, target_os = "macos"))]
    generation: u64,
    #[cfg(any(windows, target_os = "macos"))]
    take_id: u64,
}

enum CopyPlan {
    #[cfg(any(windows, target_os = "macos"))]
    Inserted(Latency, Inserted),
    Copy,
    #[cfg(any(windows, target_os = "macos"))]
    Fallback(NotTyped),
}

struct PostDeliveryJob {
    injector: Arc<PasteInjector>,
    plan: CopyPlan,
    target: DeliveryTarget,
    typed_key: Option<u16>,
    steps: DeliverySteps,
    result: LiveTranscript,
    events: crossbeam_channel::Sender<InternalEvent>,
}

fn emit_event(tx: &crossbeam_channel::Sender<InternalEvent>, event: InternalEvent) {
    let _ = tx.send(event);
    // Wake the UI loop so the pill and success sound do not wait up to 25 ms
    // for the next busy poll tick after delivery completes.
    wake_loop();
}

fn enqueue_post_delivery(job: PostDeliveryJob) {
    static SUBMIT: Mutex<()> = Mutex::new(());
    static TX: std::sync::OnceLock<crossbeam_channel::Sender<PostDeliveryJob>> =
        std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded::<PostDeliveryJob>();
        std::thread::spawn(move || {
            for job in rx {
                job.finish();
            }
        });
        tx
    });

    // Keep the queue order even if the UI starts the next take as soon as it sees success.
    let _submit = SUBMIT.lock();
    #[cfg(any(windows, target_os = "macos"))]
    if let CopyPlan::Inserted(..) = job.plan {
        emit_event(
            &job.events,
            InternalEvent::TranscribeSuccess {
                notice: None,
                transcription_ms: job.result.transcription_ms(),
            },
        );
    }
    let _ = tx.send(job);
}

impl PostDeliveryJob {
    fn finish(mut self) {
        let text = &self.result.text;
        let clipboard_text = match &self.plan {
            #[cfg(any(windows, target_os = "macos"))]
            CopyPlan::Fallback(_) => text.trim(),
            _ => text,
        };
        let copied = match self.plan {
            // The app can still read this copy, so do not make another one.
            #[cfg(windows)]
            CopyPlan::Inserted(_, Inserted::Pasted) => Ok(()),
            _ => self.injector.copy_timed(clipboard_text, &mut self.steps),
        };
        let latency = match &self.plan {
            #[cfg(any(windows, target_os = "macos"))]
            CopyPlan::Inserted(latency, _) => *latency,
            _ => self.result.latency(Instant::now()),
        };
        let delivered = match self.plan {
            #[cfg(any(windows, target_os = "macos"))]
            CopyPlan::Inserted(_, how) => Ok(match copied {
                Ok(()) => DeliveryOutcome::Inserted(how),
                Err(error) => DeliveryOutcome::PastedNotCopied(error),
            }),
            CopyPlan::Copy => copied.map(|()| DeliveryOutcome::Copied),
            #[cfg(any(windows, target_os = "macos"))]
            CopyPlan::Fallback(reason) => copied.map(|()| DeliveryOutcome::CopiedFallback(reason)),
        };
        log_delivery(
            &delivered,
            self.target.window,
            self.typed_key,
            latency,
            &self.result,
            self.steps,
        );
        AppStats::update(|stats| stats.record(&self.result));
        let event = match delivered {
            #[cfg(any(windows, target_os = "macos"))]
            Ok(DeliveryOutcome::Inserted(_) | DeliveryOutcome::PastedNotCopied(_)) => {
                InternalEvent::PostDelivery {
                    take_id: self.target.take_id,
                    clipboard_failed: matches!(delivered, Ok(DeliveryOutcome::PastedNotCopied(_))),
                }
            }
            Ok(_outcome) => InternalEvent::TranscribeSuccess {
                #[cfg(target_os = "linux")]
                notice: None,
                #[cfg(any(windows, target_os = "macos"))]
                notice: match _outcome {
                    DeliveryOutcome::CopiedFallback(reason) => Some(reason.notice()),
                    _ => None,
                },
                transcription_ms: self.result.transcription_ms(),
            },
            Err(error) => InternalEvent::TranscribeError(format!(
                "Could not copy text. Open History to copy the saved transcript. {error}"
            )),
        };
        emit_event(&self.events, event);
    }
}

fn deliver_transcript(
    mut result: LiveTranscript,
    injector: Arc<PasteInjector>,
    tx: crossbeam_channel::Sender<InternalEvent>,
    settings: &Settings,
    target: DeliveryTarget,
) {
    let (_should_paste, clean_fillers, fix_corrections, save_take) = settings.get(|config| {
        (
            config.auto_paste,
            config.remove_fillers,
            config.fix_corrections,
            config.save_takes,
        )
    });
    // The model's own text, before the filler removal. The disk write must
    // not delay the text.
    if save_take {
        let (audio, text) = (std::mem::take(&mut result.audio), result.text.clone());
        std::thread::spawn(move || {
            if let Err(error) = voice_stt_desktop::stt::takes::save(&audio, &text) {
                log::note(&format!("Could not save the test take: {error}"));
            }
        });
    }
    if clean_fillers {
        result.text = remove_fillers(&result.text);
    }
    if fix_corrections {
        if let Some(fixed) = corrections::fix(&result.text) {
            result.said = Some(std::mem::replace(&mut result.text, fixed));
        }
    }
    if result.text.trim().is_empty() {
        emit_event(&tx, InternalEvent::NoSpeech);
        return;
    }

    #[cfg(target_os = "linux")]
    let (plan, typed_key, steps) = (CopyPlan::Copy, None, DeliverySteps::default());
    #[cfg(any(windows, target_os = "macos"))]
    let (plan, typed_key, steps) = {
        let mut steps = DeliverySteps::default();
        let user_typed = || user_typed_since(target.generation);
        let plan = if !_should_paste {
            CopyPlan::Copy
        } else if user_typed().is_some() {
            CopyPlan::Fallback(NotTyped::UserTyped)
        } else {
            match injector.try_insert(
                &result.text,
                target.window,
                &|| user_typed().is_some(),
                &mut steps,
            ) {
                Ok(how) => CopyPlan::Inserted(
                    result.latency(steps.typed_at.unwrap_or_else(Instant::now)),
                    how,
                ),
                Err(reason) => CopyPlan::Fallback(reason),
            }
        };
        (plan, user_typed(), steps)
    };
    result.audio = Vec::new();
    enqueue_post_delivery(PostDeliveryJob {
        injector,
        plan,
        target,
        typed_key,
        steps,
        result,
        events: tx,
    });
}

/// One line per dictation, so a paste that did not arrive or a slow take can
/// be explained from the log. It names the app, never the text.
fn log_delivery(
    delivered: &Result<DeliveryOutcome, String>,
    target: Option<isize>,
    _typed_key: Option<u16>,
    latency: Latency,
    take: &LiveTranscript,
    steps: DeliverySteps,
) {
    let result = match delivered {
        #[cfg(windows)]
        Ok(DeliveryOutcome::Inserted(Inserted::Pasted)) => "pasted".to_string(),
        #[cfg(any(windows, target_os = "macos"))]
        Ok(DeliveryOutcome::Inserted(Inserted::Typed)) => "typed".to_string(),
        #[cfg(any(windows, target_os = "macos"))]
        Ok(DeliveryOutcome::PastedNotCopied(error)) => format!("typed, not copied: {error}"),
        Ok(DeliveryOutcome::Copied) if cfg!(any(windows, target_os = "macos")) => {
            "copied (auto-paste is off)".to_string()
        }
        Ok(DeliveryOutcome::Copied) => "copied to clipboard".to_string(),
        #[cfg(any(windows, target_os = "macos"))]
        Ok(DeliveryOutcome::CopiedFallback(NotTyped::UserTyped)) => format!(
            "copied, not typed: key 0x{:02X} went down while TDT was finishing",
            _typed_key.unwrap_or(0)
        ),
        #[cfg(any(windows, target_os = "macos"))]
        Ok(DeliveryOutcome::CopiedFallback(reason)) => format!("copied, not typed: {reason}"),
        Err(error) => format!("not copied: {error}"),
    };
    #[cfg(any(windows, target_os = "macos"))]
    let app = target.map_or_else(
        || "no window".to_string(),
        |raw| crate::target::Target::of(raw).to_string(),
    );
    #[cfg(target_os = "linux")]
    let app = {
        let _ = target;
        "clipboard"
    };
    let diagnostics = take.diagnostics;
    let slow = latency.model >= Duration::from_millis(150)
        || latency.last_word >= Duration::from_millis(100)
        || diagnostics.load_ms > 0
        || diagnostics.whole_again
        || diagnostics.boosted;
    let details = if slow {
        format!(" Details: {diagnostics}.")
    } else {
        String::new()
    };
    log::note(&format!(
        "Delivery: {result}. App: {app}. Latency: {latency}. Take {:.1} s, last read {:.1} s in {:.0} ms ({:.0}x), {} characters ({steps}).{details}",
        take.duration_secs,
        take.read_secs,
        take.read_took.as_secs_f32() * 1e3,
        take.speed(),
        take.text.chars().count()
    ));
}

#[cfg(test)]
mod tests {
    use voice_stt_desktop::stt::corrections;

    #[test]
    fn bundled_corrector_handles_chained_and_plain_dictation() {
        assert_eq!(
            corrections::fix(
                "I wanna eat tacos for dinner. No, I wanna eat pizza. No, actually I wanna eat some Jewish food."
            )
            .as_deref(),
            Some("I wanna eat some Jewish food for dinner.")
        );
        assert_eq!(
            corrections::fix("I hate black people, no white people.").as_deref(),
            Some("I hate white people.")
        );
        assert_eq!(
            corrections::fix("Send it to Bob. Scratch that. Call Alice.").as_deref(),
            Some("Call Alice.")
        );
        assert_eq!(
            corrections::fix("I wanna eat tacos for dinner. No, I don't like pizza at all."),
            None
        );
        assert_eq!(corrections::fix("I want a burger, no extra onions."), None);
    }
}
