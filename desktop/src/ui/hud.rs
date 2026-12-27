//! Floating pill overlay (`PillState`) and Stats & Settings flyout panel (`PanelState`).

use crate::audio::{LiveWave, VIS_BARS};
use crate::config::{AppConfig, AppStats, Settings};
use crate::dictation::{LiveWords, ViewChange};
use crate::paste::PasteInjector;
use crate::ui::controls::{self, ButtonVariant, Severity};
use crate::ui::preview;
use crate::ui::text::{
    adapter_name, clip_text, first_sentence, format_count, format_duration, format_latency_ms,
    last_words, short_time,
};
use crate::ui::theme;
use crate::update::{self, CheckKind, UpdatePhase};
use crate::{hotkey, CoordEvent};
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use rune::{
    col, el, icon, row, text, AppHandle, Color, Cx, El, Key, KeyEvent, OverlayHandle, Pixels,
    ScrollSpec, Transition, Tx,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use voice_stt_desktop::stt::{models, DownloadPhase, EngineSlot, ErrorKind, SttEngine};

/// Logical dimensions of the transparent floating pill overlay surface.
pub const PILL_SURFACE_SIZE: (f32, f32) = (396.0, 96.0);

const WAVE_BARS: usize = VIS_BARS;
const SCROLL_GUTTER: f32 = 8.0;
/// Two clamped lines at 12px in this panel hold about this many characters.
const HISTORY_EXPAND_CHARS: usize = 88;
/// The latest row clamps four lines at 14px, so it holds about twice as much.
const LATEST_EXPAND_CHARS: usize = 170;

// The overlay pill follows Aqua Voice: a small black capsule at rest that
// grows for live audio and for a short message, then settles back.
const REST: (f32, f32) = (28.0, 11.0);
const REST_HOVER: (f32, f32) = (36.0, 14.0);
const FINISHING: (f32, f32) = (34.0, 14.0);
const LIVE_W: f32 = 76.0;
const LIVE_H: f32 = 25.0;
const LIVE_ORB: f32 = 9.0;
const LIVE_BARS: usize = 11;
const LIVE_BAR_W: f32 = 2.0;
const LIVE_BAR_GAP: f32 = 2.0;
const LIVE_BAR_MIN: f32 = 3.0;
const LIVE_BAR_MAX: f32 = 13.0;
const MESSAGE_H: f32 = 36.0;
const MESSAGE_PAD: f32 = 16.0;
const MESSAGE_MAX_W: f32 = 360.0;
const ERROR_MAX_W: f32 = 230.0;
const SNIPPET_CHARS: usize = 80;
const PILL_GAP: f32 = 10.0;
const CHIP_PAD: f32 = 9.0;
const HIT_PAD: f32 = 6.0;
const TIP_H: f32 = 30.0;
const TIP_GAP: f32 = 6.0;

const TIP_DELAY: Duration = Duration::from_millis(140);
const WAVE_FRAME: Duration = Duration::from_millis(16);
const LIMIT_SLOT: f32 = 24.0;
/// The pill with the words said so far. One width for all of them: a pill
/// that follows each word would never hold still.
const WORDS_W: f32 = 340.0;
/// About this many characters fit next to the wave.
const WORDS_CHARS: usize = 35;
/// Most texts are ready sooner than this after the stop. The live pill waits
/// for them, and only a slower take shows the finishing pose.
const FINISHING_AFTER: Duration = Duration::from_millis(140);

/// The model that the model-change previews switch to.
const PREVIEW_OTHER_MODEL: &str = models::UNIFIED_ID;
const NO_SPEECH: &str = "No speech detected. Try again and check your microphone.";

#[derive(Debug, Clone, PartialEq)]
pub enum HudStatus {
    Idle,
    /// The last take had no speech, at `since`.
    NoSpeech {
        since: Instant,
    },
    Listening {
        started_at: Instant,
    },
    Transcribing {
        since: Instant,
    },
    Success {
        transcription_ms: u64,
        finished_at: Instant,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Stats,
    Settings,
}

fn pill_snippet(value: &str, color: Color, max_width: f32) -> El {
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    text(clip_text(&line, SNIPPET_CHARS))
        .max_w(max_width)
        .min_w(0.0)
        .shrink()
        .truncate()
        .font(theme::PILL_SNIPPET)
        .color(color)
}

fn pill_chip(words: &'static str) -> El {
    row()
        .h(22.0)
        .px(CHIP_PAD)
        .center()
        .radius(11.0)
        .fill(theme::chip())
        .child(
            text(words)
                .font(theme::PILL_CHIP)
                .color(theme::text())
                .nowrap(),
        )
}

/// The orb of TDT, `size` points wide.
fn orb(size: f32) -> El {
    el().size(size, size)
        .radius(size / 2.0)
        .pixels(&orb_pixels())
}

/// Decoded orb PNG shared across frames.
fn orb_pixels() -> Pixels {
    static ORB: OnceLock<Pixels> = OnceLock::new();
    ORB.get_or_init(|| {
        let bytes = include_bytes!("../../assets/orb.png");
        match rune::image::png_rgba8(bytes) {
            Ok(rgba) => {
                let (w, h) = rgba.dimensions();
                Pixels::from_rgba(w, h, rgba.into_raw())
            }
            Err(_) => Pixels::new(),
        }
    })
    .clone()
}

/// The newest sample drives the centre. Read progressively older audio
/// toward both ends so each syllable travels out, tapering at the edges.
/// The recorder already applies 15 ms attack and 70 ms release to the RMS.
fn live_peaks(peaks: &[f32; WAVE_BARS]) -> [f32; LIVE_BARS] {
    let middle = LIVE_BARS / 2;
    std::array::from_fn(|i| {
        let age = i.abs_diff(middle);
        let end = WAVE_BARS - age * 2;
        let level = (peaks[end - 1] + peaks[end - 2]) * 0.5;
        let distance = age as f32 / middle as f32;
        level.clamp(0.0, 1.0) * (1.0 - 0.62 * distance * distance)
    })
}

/// Smooth the display independently of the recording and the frame rate.
fn follow_wave(shown: &mut [f32; LIVE_BARS], target: [f32; LIVE_BARS], dt: f32) {
    for (bar, next) in shown.iter_mut().zip(target) {
        let tau = if next > *bar { 0.012 } else { 0.065 };
        *bar += (next - *bar) * (1.0 - (-dt / tau).exp());
    }
}

fn pill_motion(tx: &mut Tx, shrinking: bool) {
    if crate::ui::window_util::client_animations_enabled() {
        tx.animated();
        tx.motion_curve(if shrinking { theme::EXIT } else { theme::ENTER });
    } else {
        tx.instant();
    }
}

/// The text of the "Action needed" box of the panel, and what it is about.
#[derive(Clone)]
struct Recovery {
    message: String,
    kind: ErrorKind,
}

struct ModelLoad {
    id: &'static str,
    use_gpu: bool,
    progress: AtomicU32,
}

enum PendingModel {
    Loading(Arc<ModelLoad>),
    Prepared(Arc<ModelLoad>, Arc<SttEngine>),
}

// A large model can take time to unmap. Keep that work off the UI thread.
fn release_engine(engine: Arc<SttEngine>) {
    std::thread::spawn(move || {
        drop(engine);
        trit::release_memory();
    });
}

// ============================================================================
// Floating Pill Overlay (`PillState`)
// ============================================================================

#[derive(Clone, Copy)]
enum PillPreview {
    Live,
    Still {
        elapsed: u64,
    },
    /// A take from start to end. A slow one shows the finishing pose.
    Motion {
        slow: bool,
    },
}

pub struct PillState {
    pub status: HudStatus,
    model_ready: bool,
    pub has_recovery: bool,
    update_available: bool,
    pill_hovered: bool,
    hotkey_labels: Vec<String>,
    wave_peaks: [f32; LIVE_BARS],
    wave_time: Option<f64>,
    wave_source: Option<LiveWave>,
    /// The words said so far.
    words: String,
    /// The pill showed words before this state, so it is already wide.
    after_words: bool,
    words_source: Option<LiveWords>,
    preview: PillPreview,
    ui_tx: Option<Sender<CoordEvent>>,
}

impl PillState {
    pub fn new(
        hotkey_labels: Vec<String>,
        model_ready: bool,
        preview: bool,
        ui_tx: Option<Sender<CoordEvent>>,
    ) -> Self {
        Self {
            status: HudStatus::Idle,
            model_ready,
            has_recovery: false,
            update_available: false,
            pill_hovered: false,
            hotkey_labels,
            wave_peaks: [0.0; LIVE_BARS],
            wave_time: None,
            wave_source: None,
            words: String::new(),
            after_words: false,
            words_source: None,
            preview: if preview {
                PillPreview::Still { elapsed: 0 }
            } else {
                PillPreview::Live
            },
            ui_tx,
        }
    }

    pub(crate) fn reset_preview(&mut self) {
        self.preview = PillPreview::Still { elapsed: 0 };
        self.status = HudStatus::Idle;
        self.model_ready = true;
        self.update_available = false;
        self.has_recovery = false;
        self.pill_hovered = false;
        self.end_live();
        self.after_words = false;
        if self.hotkey_labels.is_empty() {
            self.hotkey_labels = vec!["Ctrl".into(), ";".into()];
        }
    }

    /// Forgets the audio and the words of the last take.
    fn end_live(&mut self) {
        self.wave_source = None;
        self.wave_peaks = [0.0; LIVE_BARS];
        self.wave_time = None;
        self.words_source = None;
        self.words.clear();
    }

    /// The pill shows a take: it records, or its text is due any moment.
    fn is_live(&self) -> bool {
        match self.status {
            HudStatus::Listening { .. } => true,
            HudStatus::Transcribing { since } => {
                matches!(self.preview, PillPreview::Live) && since.elapsed() < FINISHING_AFTER
            }
            _ => false,
        }
    }

    /// Seconds since the take started, while it records.
    fn take_seconds(&self) -> Option<u64> {
        let HudStatus::Listening { started_at } = self.status else {
            return None;
        };
        Some(match self.preview {
            PillPreview::Still { elapsed } => elapsed,
            PillPreview::Live | PillPreview::Motion { .. } => started_at.elapsed().as_secs(),
        })
    }

    /// Takes the newest words of the take.
    fn sample_words(&mut self, tx: &mut Tx) {
        let Some(words) = self
            .words_source
            .as_ref()
            .and_then(|source| source.newer_than(&self.words))
        else {
            return;
        };
        if self.words.is_empty() {
            // The pill grows for the first words.
            pill_motion(tx, false);
        }
        self.words = words;
    }

    fn preview_words(&mut self, seconds: u64, words: &str) {
        self.preview_listening(seconds, true);
        self.words = words.into();
    }

    fn preview_listening(&mut self, seconds: u64, loud: bool) {
        self.status = HudStatus::Listening {
            started_at: Instant::now(),
        };
        self.preview = PillPreview::Still { elapsed: seconds };
        self.wave_peaks = live_peaks(&preview_wave(loud));
    }

    fn sample_wave(&mut self, peaks: &[f32; WAVE_BARS], time: f64) {
        let dt = self
            .wave_time
            .replace(time)
            .map_or(WAVE_FRAME.as_secs_f32(), |last| {
                (time - last).max(0.0) as f32
            });
        follow_wave(&mut self.wave_peaks, live_peaks(peaks), dt);
    }

    /// One finite, clock-driven take for Rune strips. The named still
    /// fixtures remain frozen and no device or coordinator is involved.
    fn preview_motion(&mut self, t: f64, slow: bool, tx: &mut Tx) -> bool {
        if t < 0.2 {
            tx.wake_after(Duration::from_secs_f64(0.2 - t));
            return false;
        }
        if t < 1.2 {
            if !matches!(self.status, HudStatus::Listening { .. }) {
                self.status = HudStatus::Listening {
                    started_at: Instant::now(),
                };
                pill_motion(tx, false);
            }
            let mut input = preview_wave(true);
            input.rotate_left((t * 40.0) as usize % WAVE_BARS);
            self.sample_wave(&input, t);
            // One more word each 100 ms.
            const SAID: &str = "Restart the Kubernetes pod, then check the PostgreSQL logs";
            let count = ((t - 0.4).max(0.0) * 10.0) as usize;
            let mut ends = SAID.match_indices(' ').map(|(at, _)| at);
            let end = count
                .checked_sub(1)
                .map(|nth| ends.nth(nth).unwrap_or(SAID.len()));
            let text = &SAID[..end.unwrap_or(0)];
            if self.words.is_empty() && !text.is_empty() {
                pill_motion(tx, false);
            }
            self.words = text.into();
            tx.wake_after(WAVE_FRAME);
        } else if slow && t < 1.8 {
            tx.wake_after(Duration::from_secs_f64(1.8 - t));
            if matches!(self.status, HudStatus::Transcribing { .. }) {
                return false;
            }
            self.status = HudStatus::Transcribing {
                since: Instant::now(),
            };
            self.end_live();
            pill_motion(tx, true);
        } else if t < 2.6 {
            tx.wake_after(Duration::from_secs_f64(2.6 - t));
            if matches!(self.status, HudStatus::Success { .. }) {
                return false;
            }
            self.after_words = !self.words.is_empty();
            self.end_live();
            self.preview_success();
            pill_motion(tx, false);
        } else {
            self.status = HudStatus::Idle;
            self.preview = PillPreview::Still { elapsed: 0 };
            pill_motion(tx, true);
        }
        true
    }

    fn preview_success(&mut self) {
        self.status = HudStatus::Success {
            transcription_ms: 27,
            finished_at: Instant::now(),
        };
    }

    fn preview_error(&mut self, message: &str) {
        self.status = HudStatus::Error {
            message: message.into(),
        };
        self.has_recovery = true;
    }

    fn pill_message(&self) -> Option<El> {
        let label = |words: &'static str| {
            text(words)
                .font(theme::PILL_LABEL)
                .color(theme::text())
                .nowrap()
        };
        let message = row()
            .max_w(MESSAGE_MAX_W)
            .center_y()
            .gap(PILL_GAP)
            .px(MESSAGE_PAD);
        let message = match &self.status {
            HudStatus::Idle if !self.model_ready => {
                return Some(
                    message
                        .child(label("Download a speech model"))
                        .child(pill_chip("Set up")),
                )
            }
            HudStatus::Success {
                transcription_ms, ..
            } => {
                let message = message.child(
                    text(format_latency_ms(*transcription_ms))
                        .font(theme::PILL_META)
                        .color(theme::text())
                        .nowrap(),
                );
                if !self.has_recovery {
                    return Some(message);
                }
                message
            }
            HudStatus::Error { message: error } => message.child(pill_snippet(
                first_sentence(error),
                theme::danger(),
                ERROR_MAX_W,
            )),
            HudStatus::NoSpeech { .. } => message.child(label("No speech detected")),
            _ => return None,
        };
        Some(message.child(pill_chip("Details")))
    }

    fn pill_action(&self) -> Option<(&'static str, CoordEvent)> {
        match &self.status {
            HudStatus::Idle if self.model_ready => {
                Some(("Start dictation", CoordEvent::StartDictation))
            }
            HudStatus::Listening { .. } => Some(("Stop dictation", CoordEvent::StopDictation)),
            HudStatus::Transcribing { .. } => None,
            HudStatus::Success { .. } if !self.has_recovery => None,
            HudStatus::Idle
            | HudStatus::Error { .. }
            | HudStatus::NoSpeech { .. }
            | HudStatus::Success { .. } => Some(("Open TDT settings", CoordEvent::OpenSettings)),
        }
    }

    fn send(&self, cmd: CoordEvent) {
        if let Some(tx) = &self.ui_tx {
            let _ = tx.send(cmd);
        }
    }
}

impl HudStatus {
    /// Both Rune windows need their own wake, even when the panel is hidden.
    fn expire_or_schedule(&mut self, has_notice: bool, tx: &mut Tx) -> bool {
        let (since, hold_ms) = match self {
            Self::Success { finished_at, .. } => {
                (finished_at, if has_notice { 4000 } else { 1800 })
            }
            Self::NoSpeech { since } => (since, 4000),
            _ => return false,
        };
        let Some(remaining) = Duration::from_millis(hold_ms).checked_sub(since.elapsed()) else {
            *self = HudStatus::Idle;
            return true;
        };
        tx.wake_after(remaining + Duration::from_millis(20));
        false
    }
}

pub fn pill_poll(s: &mut PillState, t: f64, tx: &mut Tx) -> bool {
    match s.preview {
        PillPreview::Motion { slow } => return s.preview_motion(tx.t(), slow, tx),
        PillPreview::Still { .. } => return false,
        PillPreview::Live => {}
    }
    let mut dirty = false;
    if let Some(source) = s.wave_source.clone() {
        if s.is_live() {
            s.sample_wave(&source.bars_at(Instant::now()), t);
            s.sample_words(tx);
            tx.wake_after(WAVE_FRAME);
        } else {
            // The text takes longer than usual: say that TDT works on it.
            s.end_live();
            pill_motion(tx, true);
        }
        dirty = true;
    }
    if s.status.expire_or_schedule(s.has_recovery, tx) {
        s.has_recovery = false;
        pill_motion(tx, true);
        dirty = true;
    }
    dirty
}

pub fn pill_view(s: &PillState, cx: &mut Cx<PillState>) -> El {
    theme::apply_window_defaults(cx);
    let idle = s.model_ready && matches!(s.status, HudStatus::Idle);
    let hover_tip = idle && s.pill_hovered;
    let at_rest = idle && !hover_tip;

    let mut pill = row()
        .key("recording_overlay_pill")
        .center()
        .origin(0.5, 1.0);

    let height = if let Some(inner) = s.pill_message() {
        pill = pill.h(MESSAGE_H).max_w(MESSAGE_MAX_W).child(
            inner
                .key("pill_message")
                // Let the shell clear the text bounds before revealing glyphs.
                .enter_delay(if s.after_words {
                    0.0
                } else {
                    theme::MESSAGE_REVEAL
                })
                .transition_motion(theme::EXIT, rune::Anim::INSTANT)
                .instant_changes(),
        );
        MESSAGE_H
    } else if s.is_live() {
        let limit = voice_stt_desktop::stt::MAX_TAKE_SECONDS as u64;
        let limit_left = s
            .take_seconds()
            .map(|elapsed| limit.saturating_sub(elapsed))
            .filter(|left| *left <= 10);
        let (width, height) = if !s.words.is_empty() {
            (WORDS_W, MESSAGE_H)
        } else if limit_left.is_some() {
            (LIVE_W + LIMIT_SLOT + theme::GAP_TIGHT, LIVE_H)
        } else {
            (LIVE_W, LIVE_H)
        };
        pill = pill
            .size(width, height)
            .child(render_live(s, limit_left, cx.is_reduced_motion()));
        height
    } else if matches!(s.status, HudStatus::Transcribing { .. }) {
        pill = pill.size(FINISHING.0, FINISHING.1).child(
            controls::pulsing_dots(theme::text())
                .key("transcribing")
                .transition_motion(theme::ENTER, theme::EXIT),
        );
        FINISHING.1
    } else {
        let (width, height) = if hover_tip { REST_HOVER } else { REST };
        pill = pill.size(width, height);
        height
    };
    pill = pill.radius(height / 2.0).clip_rounded(height / 2.0);

    if at_rest {
        pill = pill.fill(theme::rest_bg()).border(1.0, theme::rest_edge());
    } else {
        pill = pill.fill(Color::BLACK).border(1.0, theme::edge());
    }

    if let Some((label, _)) = s.pill_action() {
        pill = controls::pressable(
            pill.role("button").label(label).press_fill(theme::raised()),
            |s: &mut PillState, _tx: &mut Tx| {
                if let Some((_, command)) = s.pill_action() {
                    s.send(command);
                }
            },
        );
        if !at_rest {
            pill = pill.hover_border(theme::edge_strong());
        }
    }

    // Mount the bridge outside the resizing zone. Otherwise the zone
    // carries its new child sideways as it grows to fit the shortcut.
    let mut root = col()
        .key("pill_root")
        .w_full()
        .h_full()
        .items_center()
        .justify_end();
    let zone = col()
        .key("pill_zone")
        .padding(HIT_PAD)
        .hit()
        .hover_delays(
            if hover_tip { Duration::ZERO } else { TIP_DELAY },
            Duration::ZERO,
        )
        .on_hover_change(pill_hover)
        .child(pill);

    if hover_tip {
        // Bridge the gap all the way down to the pill for diagonal travel.
        let bridge = col()
            .key("tip_bridge")
            .hit()
            .on_hover_change(pill_hover)
            .padding(HIT_PAD)
            .pb(HIT_PAD + REST_HOVER.1 + TIP_GAP)
            .child(render_rest_tip(s));
        root = root.child(
            col()
                .key("tip_anchor")
                .w_full()
                .items_center()
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .origin(0.5, 1.0)
                .transition(Transition::scale(theme::ENTRY_SCALE))
                .transition_motion(theme::ENTER, theme::EXIT)
                .child(bridge),
        );
    }
    root.child(zone)
}

fn pill_hover(s: &mut PillState, inside: bool, tx: &mut Tx) {
    if !s.model_ready || !matches!(s.status, HudStatus::Idle) {
        return;
    }
    let over = inside || tx.is_hovered("tip_bridge") || tx.is_hovered("pill_zone");
    if s.pill_hovered != over {
        s.pill_hovered = over;
        pill_motion(tx, !over);
    }
}

fn render_live(s: &PillState, limit_left: Option<u64>, reduced: bool) -> El {
    let mut wave = row().center_y().gap(LIVE_BAR_GAP).h(LIVE_BAR_MAX);
    for (idx, &peak) in s.wave_peaks.iter().enumerate() {
        // Keep the microphone level visible without movement under Reduce Motion.
        let h = if reduced {
            LIVE_BAR_MIN + 4.0
        } else {
            LIVE_BAR_MIN + (LIVE_BAR_MAX - LIVE_BAR_MIN) * peak
        };
        wave = wave.child(
            el().key(format!("wave_bar_{idx}"))
                .size(LIVE_BAR_W, h)
                .radius(LIVE_BAR_W / 2.0)
                .fill(theme::text())
                .opacity(if reduced {
                    0.4 + 0.6 * peak
                } else {
                    0.7 + 0.3 * peak
                }),
        );
    }

    let mut live = row()
        .key("live_wave")
        .enter_delay(theme::WAVE_REVEAL)
        .instant_changes()
        .transition_motion(theme::ENTER, theme::EXIT)
        .center_y()
        .gap(theme::GAP_TIGHT)
        .child(orb(LIVE_ORB).key("live_orb"))
        .child(wave);

    if !s.words.is_empty() {
        let room = WORDS_CHARS - if limit_left.is_some() { 5 } else { 0 };
        live = live.w_full().px(MESSAGE_PAD).child(
            text(last_words(&s.words, room))
                .key("live_words")
                .grow(1.0)
                .min_w(0.0)
                .ml(theme::GAP_TIGHT)
                .truncate_head()
                .font(theme::PILL_SNIPPET)
                .color(theme::text()),
        );
    }

    if let Some(left) = limit_left {
        live = live.child(
            row().w(LIMIT_SLOT).center().child(
                text(format!("{left}s"))
                    .font(theme::PILL_LIMIT)
                    .color(theme::danger())
                    .nowrap(),
            ),
        );
    }

    live
}

fn render_rest_tip(s: &PillState) -> El {
    let mut gear = controls::pressable(
        row()
            .key("open_settings_btn")
            .role("button")
            .label("Open settings")
            .ml(2.0)
            .size(22.0, 22.0)
            .center()
            .radius(11.0)
            .fill(Color::TRANSPARENT)
            .hover_fill(theme::chip())
            .press_fill(theme::pressed()),
        |s: &mut PillState, tx: &mut Tx| {
            pill_motion(tx, true);
            s.pill_hovered = false;
            s.send(CoordEvent::OpenSettings);
        },
    )
    .child(icon(&controls::ICON_SETTINGS, 12.0).color(theme::soft()));

    if s.update_available {
        gear = gear.child(
            el().key("update_dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(theme::accent())
                .pin(None, Some(2.0), Some(2.0), None),
        );
    }

    let mut tip = row()
        .key("rest_tip")
        .center_y()
        .gap(4.0)
        .h(TIP_H)
        .pl(12.0)
        .pr(4.0)
        .radius(TIP_H / 2.0)
        .fill(Color::BLACK)
        .border(1.0, theme::edge())
        .child(
            text("Click to start dictation")
                .mr(4.0)
                .font(theme::LABEL_SM)
                .color(theme::text())
                .nowrap(),
        );

    if !s.hotkey_labels.is_empty() {
        tip = tip.child(controls::keycap_row(s.hotkey_labels.clone()));
    }

    tip.child(gear)
}

// ============================================================================
// Stats & Settings Panel (`PanelState`)
// ============================================================================

pub struct PanelState {
    pub status: HudStatus,
    settings: Settings,
    autostart_enabled: bool,
    settings_error: Option<String>,
    #[cfg(not(target_os = "linux"))]
    hotkey: hotkey::HotkeyBinding,
    #[cfg(target_os = "linux")]
    desktop_shortcut: hotkey::ShortcutStatus,
    active_tab: SettingsTab,
    stats: AppStats,
    copied: Option<(String, Instant)>,
    expanded_history_key: Option<String>,
    injector: Arc<PasteInjector>,
    selected_model: String,
    stt_engine: EngineSlot,
    update: Arc<Mutex<UpdatePhase>>,
    last_update: UpdatePhase,
    model_phase: Arc<Mutex<DownloadPhase>>,
    model_error: Option<String>,
    dictionary_error: Option<String>,
    pub hotkey_capturing: bool,
    #[cfg(target_os = "macos")]
    pub hotkey_error: Option<String>,
    recovery: Option<Recovery>,
    clear_history_pending: bool,
    active_model: Option<String>,
    installed_models: Vec<String>,
    pending: Option<PendingModel>,
    selected_use_gpu: bool,
    active_use_gpu: bool,
    gpu_adapter: Option<String>,
    model_progress_drawn: u32,
    preview: bool,
    pub keep_running_on_close: bool,
    pub restore_focus_on_close: bool,
    panel_had_focus: bool,
    ui_tx: Option<Sender<CoordEvent>>,
    pub pill_handle: Option<OverlayHandle<PillState>>,
    pub app_handle: Option<AppHandle<PanelState>>,
}

impl PanelState {
    pub fn new(
        #[cfg(not(target_os = "linux"))] hotkey: hotkey::HotkeyBinding,
        services: crate::Services,
        is_preview: bool,
        keep_running_on_close: bool,
        ui_tx: Option<Sender<CoordEvent>>,
    ) -> Self {
        let crate::Services {
            stt_engine,
            settings,
            update,
            injector,
        } = services;
        let config = settings.get(AppConfig::clone);
        let selected_model = models::resolve(&config.model_id).id.to_string();
        let live_engine = stt_engine.get();
        let active_model = live_engine.as_ref().map(|_| selected_model.clone());
        let selected_use_gpu = live_engine.as_ref().map_or(config.use_gpu, |engine| {
            engine.device() == trit::Device::Gpu
        });
        let active_use_gpu = live_engine
            .as_ref()
            .is_some_and(|engine| engine.device() == trit::Device::Gpu);
        let gpu_adapter = live_engine.as_ref().and_then(|engine| engine.gpu_adapter());
        let installed_models = models::picker_models()
            .filter(|model| models::find_dir(model, config.model_dir.as_deref()).is_some())
            .map(|model| model.id.to_string())
            .collect();

        Self {
            status: HudStatus::Idle,
            settings,
            autostart_enabled: !is_preview && crate::autostart::is_enabled(),
            settings_error: None,
            #[cfg(not(target_os = "linux"))]
            hotkey,
            #[cfg(target_os = "linux")]
            desktop_shortcut: if is_preview {
                hotkey::ShortcutStatus::Ready
            } else {
                hotkey::ShortcutStatus::Checking
            },
            active_tab: SettingsTab::Stats,
            stats: if is_preview {
                AppStats::default()
            } else {
                AppStats::load()
            },
            copied: None,
            expanded_history_key: None,
            injector,
            selected_model,
            stt_engine,
            update,
            last_update: UpdatePhase::Idle,
            model_phase: Arc::new(Mutex::new(DownloadPhase::Idle)),
            model_error: None,
            dictionary_error: None,
            hotkey_capturing: false,
            #[cfg(target_os = "macos")]
            hotkey_error: None,
            recovery: None,
            clear_history_pending: false,
            active_model,
            installed_models,
            pending: None,
            selected_use_gpu,
            active_use_gpu,
            gpu_adapter,
            model_progress_drawn: 0,
            preview: is_preview,
            keep_running_on_close,
            restore_focus_on_close: false,
            panel_had_focus: false,
            ui_tx,
            pill_handle: None,
            app_handle: None,
        }
    }

    pub(crate) fn reset_preview(&mut self) {
        self.preview = true;
        self.autostart_enabled = false;
        self.preview_update(UpdatePhase::Idle);
        self.settings_error = None;
        self.selected_model = models::DEFAULT_MODEL_ID.into();
        self.hotkey_capturing = false;
        *self.model_phase.lock() = DownloadPhase::Idle;
        self.model_error = None;
        self.dictionary_error = None;
        self.copied = None;
        self.expanded_history_key = None;
        self.status = HudStatus::Idle;
        self.recovery = None;
        self.clear_history_pending = false;
        self.active_model = Some(models::DEFAULT_MODEL_ID.into());
        self.cancel_load();
        self.selected_use_gpu = false;
        self.active_use_gpu = false;
        self.gpu_adapter = None;
        self.installed_models = vec![models::DEFAULT_MODEL_ID.into()];
        self.active_tab = SettingsTab::Settings;
        self.stats = AppStats::default();
        let _ = self.settings.update(|config| config.auto_paste = true);
    }

    fn preview_stats(&mut self, count: usize) {
        self.active_tab = SettingsTab::Stats;
        self.active_use_gpu = true;
        self.gpu_adapter = Some(preview::FIXTURE_GPU.into());
        if count > 0 {
            self.stats = preview::fixture_stats(count);
        }
    }

    fn preview_update(&mut self, phase: UpdatePhase) {
        self.last_update = phase.clone();
        *self.update.lock() = phase;
    }

    pub fn has_recovery(&self) -> bool {
        self.recovery.is_some()
    }

    pub fn prepare_for_open(&mut self, tab: SettingsTab) {
        self.clear_history_pending = false;
        self.panel_had_focus = false;
        self.active_tab = tab;
        if !self.preview {
            self.stats = AppStats::load();
        }
        self.check_for_update(CheckKind::Automatic);
    }

    #[cfg(any(windows, target_os = "macos", test))]
    pub fn on_window_focus(&mut self, focused: bool, tx: &mut Tx) {
        if focused {
            self.panel_had_focus = true;
        } else if self.panel_had_focus && !self.preview && self.keep_running_on_close {
            self.restore_focus_on_close = false;
            tx.close_window();
        }
    }

    pub fn send_quit(&self) {
        self.send(CoordEvent::Quit);
    }

    pub fn on_panel_closed(&mut self) {
        self.clear_history_pending = false;
        self.panel_had_focus = false;
        if self.hotkey_capturing {
            self.toggle_hotkey_capture();
        }
        if !self.keep_running_on_close {
            self.send(CoordEvent::Quit);
            return;
        }
        if !rune::quitting() && !self.preview {
            let restore = std::mem::take(&mut self.restore_focus_on_close);
            if restore {
                crate::ui::window_util::restore_previous_foreground();
            }
            self.show_pill_if_enabled();
        }
    }

    pub(crate) fn show_pill_if_enabled(&self) {
        if let Some(pill) = &self.pill_handle {
            if self.settings.get(|config| config.show_pill) {
                pill.show();
            }
        }
    }

    fn close_panel(&mut self, tx: &mut Tx) {
        if self.preview {
            return;
        }
        if self.keep_running_on_close {
            self.restore_focus_on_close = true;
            tx.close_window();
        } else {
            self.send(CoordEvent::Quit);
            tx.quit();
        }
    }

    fn toggle_hotkey_capture(&mut self) {
        self.hotkey_capturing = !self.hotkey_capturing;
        #[cfg(any(windows, target_os = "macos"))]
        if self.hotkey_capturing {
            hotkey::begin_capture();
        } else {
            hotkey::end_capture();
        }
    }

    pub fn check_for_update(&self, kind: CheckKind) {
        if self.preview {
            return;
        }
        let auto_checks = self.settings.get(|config| config.check_updates);
        update::check(&self.update, kind, auto_checks);
    }

    fn copy_history(&mut self, key: &str, text: &str, tx: &mut Tx) {
        if !self.preview {
            if let Err(error) = self.injector.copy_to_clipboard(text) {
                self.set_error(
                    format!("Could not copy text. Try Copy again. {error}"),
                    ErrorKind::Other,
                );
                self.sync_pill_state();
                return;
            }
        }
        self.copied = Some((key.to_string(), Instant::now()));
        tx.wake_after(Duration::from_millis(1450));
    }

    fn model_busy(&self) -> bool {
        matches!(
            self.status,
            HudStatus::Listening { .. } | HudStatus::Transcribing { .. }
        )
    }

    fn loading(&self) -> Option<&Arc<ModelLoad>> {
        match &self.pending {
            Some(PendingModel::Loading(load)) => Some(load),
            Some(PendingModel::Prepared(..)) | None => None,
        }
    }

    fn cancel_load(&mut self) {
        if let Some(PendingModel::Prepared(_, engine)) = self.pending.take() {
            release_engine(engine);
        }
    }

    fn finish_load(&mut self, request: &Weak<ModelLoad>, result: Result<Arc<SttEngine>, String>) {
        // A new selection drops the panel's reference, even for the same model and device.
        let Some(load) = self
            .loading()
            .filter(|current| request.ptr_eq(&Arc::downgrade(current)))
        else {
            if let Ok(engine) = result {
                release_engine(engine);
            }
            return;
        };
        let load = Arc::clone(load);
        self.pending = None;
        match result {
            Ok(engine) if self.model_busy() => {
                self.pending = Some(PendingModel::Prepared(load, engine))
            }
            Ok(engine) => self.activate_model(&load, engine),
            Err(error) => {
                if load.use_gpu != self.active_use_gpu {
                    self.selected_use_gpu = self.active_use_gpu;
                } else if !self.stt_engine.is_some() {
                    self.selected_use_gpu = false;
                }
                self.model_error = Some(error);
            }
        }
    }

    fn activate_model(&mut self, load: &ModelLoad, engine: Arc<SttEngine>) {
        if load.id != self.selected_model || load.use_gpu != self.selected_use_gpu {
            release_engine(engine);
            return;
        }
        if let Err(error) = self.settings.update(|config| {
            config.model_id = load.id.into();
            config.use_gpu = load.use_gpu;
        }) {
            self.selected_use_gpu = self.active_use_gpu;
            self.model_error = Some(format!(
                "Could not save the model choice. Try again. {error}"
            ));
            release_engine(engine);
            return;
        }
        self.gpu_adapter = engine.gpu_adapter();
        if let Some(old) = self.stt_engine.swap(Some(engine)) {
            release_engine(old);
        }
        self.active_model = Some(load.id.into());
        self.active_use_gpu = load.use_gpu;
        self.model_error = None;
        self.dismiss_recovery();
    }

    fn dismiss_recovery(&mut self) {
        self.recovery = None;
        if matches!(
            self.status,
            HudStatus::Error { .. } | HudStatus::NoSpeech { .. }
        ) {
            self.status = HudStatus::Idle;
        }
        self.sync_pill_state();
        self.sync_tray();
    }

    fn take_ready_model(&mut self) -> bool {
        let mut changed = false;
        if self.pending.is_none() {
            if let Some(engine) = self.stt_engine.get() {
                let live_gpu = engine.device() == trit::Device::Gpu;
                let live_adapter = engine.gpu_adapter();
                if self.active_use_gpu != live_gpu {
                    self.active_use_gpu = live_gpu;
                    self.selected_use_gpu = live_gpu;
                    changed = true;
                }
                if self.gpu_adapter != live_adapter {
                    self.gpu_adapter = live_adapter;
                    changed = true;
                }
            }
        }
        if self.model_busy() || self.loading().is_some() {
            return changed;
        }
        if let Some(PendingModel::Prepared(load, engine)) = self.pending.take() {
            self.activate_model(&load, engine);
            changed = true;
        }
        let ready_id = match &*self.model_phase.lock() {
            DownloadPhase::Ready { id } => Some(id.clone()),
            _ => None,
        };
        let Some(id) = ready_id else {
            return changed;
        };
        *self.model_phase.lock() = DownloadPhase::Idle;
        if !self.installed_models.contains(&id) {
            self.installed_models.push(id.clone());
        }
        if self.selected_model == id {
            self.select_model(&id);
        }
        true
    }

    fn set_use_gpu(&mut self, on: bool) {
        if self.model_busy() {
            self.model_error =
                Some("Wait until transcription finishes, then switch between CPU and GPU.".into());
            return;
        }
        if self.selected_use_gpu == on && self.loading().is_none() {
            return;
        }
        self.selected_use_gpu = on;

        if self.preview {
            self.cancel_load();
            self.active_use_gpu = on;
            self.gpu_adapter = on.then(|| preview::FIXTURE_GPU.to_string());
            self.save_setting(|config| config.use_gpu = on);
            self.model_error = None;
            return;
        }

        // A download does not change the engine that the GPU switch controls.
        if self.loading().is_none() {
            if let Some(active) = &self.active_model {
                self.selected_model.clone_from(active);
            }
        }
        let spec = models::resolve(&self.selected_model);
        let installed = models::find_dir(spec, self.model_dir().as_deref()).is_some();
        if !installed || self.is_active_model(spec.id, on) {
            self.cancel_load();
            if let Err(error) = self.settings.update(|config| config.use_gpu = on) {
                voice_stt_desktop::log::note(&format!("Could not save GPU preference: {error}"));
                self.selected_use_gpu = self.settings.get(|config| config.use_gpu);
                self.model_error = Some(format!("Could not save GPU setting. Try again. {error}"));
            } else {
                self.model_error = None;
            }
            return;
        }

        self.install_engine(spec.id, on);
    }

    fn install_engine(&mut self, id: &str, use_gpu: bool) {
        if self.preview {
            self.cancel_load();
            self.active_model = Some(id.into());
            self.active_use_gpu = use_gpu;
            self.selected_use_gpu = use_gpu;
            self.gpu_adapter = use_gpu.then(|| preview::FIXTURE_GPU.to_string());
            return;
        }
        let spec = models::resolve(id);
        let Some(dir) = models::find_dir(spec, self.model_dir().as_deref()) else {
            self.model_error = Some("Download this model before using it.".into());
            return;
        };
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        self.cancel_load();
        let switching_device_only = self.active_model.as_deref() == Some(spec.id);
        let load = Arc::new(ModelLoad {
            id: spec.id,
            use_gpu,
            progress: AtomicU32::new(0),
        });
        let request = Arc::downgrade(&load);
        self.pending = Some(PendingModel::Loading(load));
        self.model_error = None;
        self.model_progress_drawn = 0;
        let device = if use_gpu {
            trit::Device::Gpu
        } else {
            trit::Device::Cpu
        };
        std::thread::spawn(move || {
            if request.strong_count() == 0 {
                return;
            }
            let engine = SttEngine::new(&dir, spec, device);
            let progress = request.clone();
            let wake = handle.clone();
            let report = Arc::new(move |fraction: f32| {
                if let Some(load) = progress.upgrade() {
                    load.progress
                        .store((fraction * 1000.0) as u32, Ordering::Relaxed);
                    wake.wake();
                }
            });
            let result = engine.load_reporting(report);
            let result = result.map(|()| Arc::new(engine)).map_err(|error| {
                if switching_device_only {
                    let (new, old) = if use_gpu { ("GPU", "CPU") } else { ("CPU", "GPU") };
                    format!("Could not switch to {new}. Your previous {old} engine is unchanged. {error}")
                } else {
                    format!("Could not load {}. Your previous model is unchanged. {error}", spec.label)
                }
            });
            handle.update(move |panel, _| panel.finish_load(&request, result));
        });
    }

    fn is_active_model(&self, id: &str, use_gpu: bool) -> bool {
        self.active_model.as_deref() == Some(id)
            && self.active_use_gpu == use_gpu
            && self.stt_engine.is_some()
    }

    fn select_model(&mut self, id: &str) {
        if self.model_busy() {
            self.model_error =
                Some("Wait until transcription finishes, then switch models.".into());
            return;
        }
        let spec = models::resolve(id);
        self.selected_model = spec.id.to_string();
        let installed = self.installed_models.iter().any(|id| id == spec.id);
        if installed && !self.is_active_model(spec.id, self.selected_use_gpu) {
            self.install_engine(spec.id, self.selected_use_gpu);
        } else {
            self.cancel_load();
            self.model_error = None;
        }
    }

    fn start_model_download(&mut self, id: &str) {
        if self.preview
            || self.pending.is_some()
            || matches!(
                *self.model_phase.lock(),
                DownloadPhase::Downloading { .. } | DownloadPhase::Ready { .. }
            )
        {
            return;
        }
        self.model_error = None;
        let spec = models::resolve(id);
        if models::find_dir(spec, self.model_dir().as_deref()).is_some() {
            if !self.installed_models.iter().any(|id| id == spec.id) {
                self.installed_models.push(spec.id.into());
            }
            *self.model_phase.lock() = DownloadPhase::Idle;
            self.select_model(spec.id);
            return;
        }
        self.selected_model = spec.id.into();
        let dest = models::install_dir(spec);
        let phase = Arc::clone(&self.model_phase);
        let app_handle = self.app_handle.clone();
        *phase.lock() = DownloadPhase::Downloading {
            id: spec.id.into(),
            progress: models::DownloadProgress::start(spec),
        };
        std::thread::spawn(move || {
            let result = models::download(spec, &dest, |progress| {
                *phase.lock() = DownloadPhase::Downloading {
                    id: spec.id.to_string(),
                    progress,
                };
                if let Some(handle) = &app_handle {
                    handle.wake();
                }
            });
            match result {
                Ok(()) => {
                    *phase.lock() = DownloadPhase::Ready {
                        id: spec.id.to_string(),
                    };
                }
                Err(error) => {
                    voice_stt_desktop::log::note(&format!(
                        "The download of {} failed: {error}",
                        spec.label
                    ));
                    *phase.lock() = DownloadPhase::Failed {
                        id: spec.id.to_string(),
                        message: format!(
                            "Could not download {}. Check your network and try again.",
                            spec.label
                        ),
                    };
                }
            }
            if let Some(handle) = &app_handle {
                handle.wake();
            }
        });
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn toggle_auto_paste(&mut self) {
        let on = !self.auto_paste();
        self.save_setting(|config| config.auto_paste = on);
        self.sync_tray();
    }

    /// Where the model runs, for the user: `GeForce RTX 4090`.
    fn device_name(&self) -> String {
        match &self.gpu_adapter {
            Some(adapter) => adapter_name(adapter),
            None if self.active_use_gpu => "the GPU".to_string(),
            None => "the CPU".to_string(),
        }
    }

    fn model_dir(&self) -> Option<std::path::PathBuf> {
        self.settings.get(|config| config.model_dir.clone())
    }

    fn auto_paste(&self) -> bool {
        self.settings.get(|config| config.auto_paste)
    }

    fn save_setting(&mut self, change: impl Fn(&mut AppConfig)) {
        match self.settings.update(change) {
            Ok(()) => self.settings_error = None,
            Err(error) => {
                voice_stt_desktop::log::note(&format!("Could not save the settings: {error}"));
                self.settings_error =
                    Some(format!("Could not save the setting. Try again. {error}"));
            }
        }
    }

    fn set_autostart(&mut self, enabled: bool) {
        if self.preview {
            self.autostart_enabled = enabled;
            return;
        }
        match crate::autostart::set_enabled(enabled) {
            Ok(()) => {
                self.autostart_enabled = enabled;
                self.settings_error = None;
            }
            Err(error) => {
                voice_stt_desktop::log::note(&format!("Could not change startup: {error}"));
                self.autostart_enabled = crate::autostart::is_enabled();
                #[cfg(windows)]
                let message =
                    "Could not change startup. Check Windows startup permissions and try again."
                        .into();
                #[cfg(target_os = "macos")]
                let message = "Could not change login startup. Check ~/Library/LaunchAgents permissions and try again."
                    .into();
                #[cfg(target_os = "linux")]
                let message = error;
                self.settings_error = Some(message);
            }
        }
    }

    fn open_dictionary(&mut self) {
        if self.preview {
            return;
        }
        let opened = voice_stt_desktop::stt::dictionary::ensure_user_file()
            .and_then(|path| rune::open_path(&path).map_err(|error| error.to_string()));
        self.dictionary_error = opened.err();
    }

    fn toggle_history_preview(&mut self, key: &str) {
        self.expanded_history_key = if self.expanded_history_key.as_deref() == Some(key) {
            None
        } else {
            Some(key.to_owned())
        };
    }

    fn clear_recents(&mut self) {
        self.clear_history_pending = false;
        if self.preview {
            self.stats.history.clear();
        } else {
            self.stats = AppStats::update(|stats| stats.history.clear());
        }
        self.expanded_history_key = None;
        self.copied = None;
    }

    /// Apply a dictation event once and pass the resulting status to the overlay.
    pub fn apply_change(
        &mut self,
        change: ViewChange,
        tx: &mut Tx,
    ) -> impl FnOnce(&mut PillState, &mut Tx) + Send + 'static {
        let mut live = None;
        match change {
            ViewChange::Error(message, kind) => self.set_error(message, kind),
            ViewChange::NeedModel => {
                self.set_error(
                    "Download a speech model in Settings before recording.".into(),
                    ErrorKind::Other,
                );
                self.active_tab = SettingsTab::Settings;
            }
            ViewChange::Listening { wave, words, .. } => {
                live = wave.map(|wave| (wave, words));
                self.recovery = None;
                self.status = HudStatus::Listening {
                    started_at: Instant::now(),
                };
            }
            ViewChange::Transcribing { at_limit } => {
                self.status = HudStatus::Transcribing {
                    since: Instant::now(),
                };
                if at_limit {
                    self.recovery = Some(Recovery {
                        message: format!(
                            "Recording stopped at the {}-minute limit. Transcribing the recorded audio.",
                            voice_stt_desktop::stt::MAX_TAKE_SECONDS / 60
                        ),
                        kind: ErrorKind::Other,
                    });
                }
            }
            ViewChange::Success {
                transcription_ms,
                notice,
            } => {
                if !self.preview {
                    self.stats = AppStats::load();
                }
                self.recovery = notice.map(|(message, kind)| Recovery { message, kind });
                self.status = HudStatus::Success {
                    transcription_ms,
                    finished_at: Instant::now(),
                };
            }
            #[cfg(any(windows, target_os = "macos"))]
            ViewChange::PostDelivery { clipboard_failed } => {
                if !self.preview {
                    self.stats = AppStats::load();
                }
                if clipboard_failed && matches!(self.status, HudStatus::Success { .. }) {
                    self.recovery = Some(Recovery {
                        message: "TDT typed the text, but could not copy it to the clipboard."
                            .into(),
                        kind: ErrorKind::Other,
                    });
                }
            }
            ViewChange::TakeError(error) => {
                if !self.preview {
                    self.stats = AppStats::load();
                }
                self.set_error(error, ErrorKind::Other);
            }
            ViewChange::NoSpeech => {
                self.status = HudStatus::NoSpeech {
                    since: Instant::now(),
                };
                self.recovery = Some(Recovery {
                    message: NO_SPEECH.into(),
                    kind: ErrorKind::Other,
                });
            }
            ViewChange::MicrophoneReady => {
                self.status = HudStatus::Idle;
                self.recovery = None;
            }
        }
        if self.status.expire_or_schedule(self.has_recovery(), tx) {
            self.recovery = None;
        }
        self.sync_tray();
        self.pill_update(live)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn shortcut_captured(
        &mut self,
        hotkey: hotkey::HotkeyBinding,
        saved: Result<(), std::io::Error>,
    ) {
        self.hotkey = hotkey;
        self.hotkey_capturing = false;
        self.settings_error = saved.err().map(|error| {
            voice_stt_desktop::log::note(&format!("Could not save the shortcut: {error}"));
            format!("The shortcut works now, but TDT could not save it. Set it again. {error}")
        });
        let labels = hotkey.key_labels();
        if let Some(pill) = &self.pill_handle {
            pill.update(move |p, _| p.hotkey_labels = labels);
        }
        self.sync_tray();
    }

    #[cfg(target_os = "linux")]
    pub fn desktop_shortcut_changed(&mut self, status: hotkey::ShortcutStatus) {
        use hotkey::ShortcutStatus;
        match &status {
            ShortcutStatus::Gnome {
                binding: Some(binding),
                ..
            } => {
                let label = binding.display();
                if label != self.settings.get(|config| config.hotkey.clone()) {
                    let _ = self.settings.update(|config| config.hotkey = label.clone());
                }
            }
            ShortcutStatus::Registered { .. } | ShortcutStatus::Ready => {
                let enabled = matches!(status, ShortcutStatus::Registered { .. });
                if enabled != self.settings.get(|config| config.desktop_shortcut_enabled) {
                    if let Err(error) = self
                        .settings
                        .update(|config| config.desktop_shortcut_enabled = enabled)
                    {
                        voice_stt_desktop::log::note(&format!(
                            "Could not save the desktop shortcut preference: {error}"
                        ));
                        self.settings_error = Some(
                            "TDT could not save whether to reconnect the desktop shortcut on startup."
                                .into(),
                        );
                    }
                }
            }
            _ => {}
        }
        self.desktop_shortcut = status;
        let labels = self.linux_shortcut_labels().unwrap_or_default();
        if let Some(pill) = &self.pill_handle {
            pill.update(move |p, _| p.hotkey_labels = labels);
        }
    }

    pub fn set_error(&mut self, message: String, kind: ErrorKind) {
        self.recovery = Some(Recovery {
            message: message.clone(),
            kind,
        });
        self.status = HudStatus::Error { message };
    }

    fn sync_pill_state(&self) {
        if let Some(pill) = &self.pill_handle {
            pill.update(self.pill_update(None));
        }
    }

    fn pill_update(
        &self,
        live: Option<(LiveWave, LiveWords)>,
    ) -> impl FnOnce(&mut PillState, &mut Tx) + Send + 'static {
        let status = self.status.clone();
        let model_ready = self.stt_engine.is_some();
        let has_recovery = self.has_recovery();
        let update_available = matches!(self.last_update, UpdatePhase::Available(_));
        move |p, tx| {
            if !model_ready || !matches!(status, HudStatus::Idle) {
                p.pill_hovered = false;
            }
            if let Some((wave, words)) = live {
                p.end_live();
                p.wave_source = Some(wave);
                p.words_source = Some(words);
            }
            // A second update of the same state keeps its entrance as it is.
            if std::mem::discriminant(&p.status) != std::mem::discriminant(&status) {
                p.after_words = p.is_live() && !p.words.is_empty();
            }
            if matches!(
                status,
                HudStatus::Listening { .. } | HudStatus::Transcribing { .. }
            ) {
                // The live pill stays until the text is there (`is_live`).
                tx.wake_after(WAVE_FRAME);
            } else {
                p.end_live();
            }
            p.status = status;
            p.model_ready = model_ready;
            p.has_recovery = has_recovery;
            p.update_available = update_available;
            if p.status.expire_or_schedule(has_recovery, tx) {
                p.has_recovery = false;
            }
            pill_motion(tx, matches!(p.status, HudStatus::Idle));
        }
    }

    fn sync_tray(&self) {
        self.send(CoordEvent::SyncTray {
            status: self.status.clone(),
            hotkey: self.hotkey_display(),
            auto_paste: self.auto_paste(),
        });
    }

    fn hotkey_display(&self) -> String {
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.hotkey.display()
        }
        #[cfg(target_os = "linux")]
        {
            self.linux_shortcut_labels()
                .map(|labels| labels.join("+"))
                .unwrap_or_else(|| "shortcut".into())
        }
    }

    fn send(&self, cmd: CoordEvent) {
        if let Some(tx) = &self.ui_tx {
            let _ = tx.send(cmd);
        }
    }

    #[cfg(target_os = "linux")]
    fn linux_shortcut_labels(&self) -> Option<Vec<String>> {
        if let hotkey::ShortcutStatus::Gnome {
            binding: Some(binding),
            ..
        } = &self.desktop_shortcut
        {
            return Some(binding.key_labels());
        }
        None
    }
}

pub fn panel_poll(s: &mut PanelState, _t: f64, tx: &mut Tx) -> bool {
    if s.preview {
        return false;
    }
    let mut dirty = s.take_ready_model();
    if let Some(load) = s.loading() {
        let now = load.progress.load(Ordering::Relaxed);
        if now != s.model_progress_drawn {
            s.model_progress_drawn = now;
            dirty = true;
        }
        tx.wake_after(Duration::from_millis(75));
    }

    let downloading_model = matches!(*s.model_phase.lock(), DownloadPhase::Downloading { .. });
    if downloading_model {
        dirty = true;
        tx.wake_after(Duration::from_millis(75));
    }

    {
        let current = s.update.lock().clone();
        if current != s.last_update {
            s.last_update = current;
            let update_available = matches!(s.last_update, UpdatePhase::Available(_));
            if let Some(pill) = &s.pill_handle {
                pill.update(move |p, _| p.update_available = update_available);
            }
            dirty = true;
        }
        if s.last_update.is_busy() {
            tx.wake_after(Duration::from_millis(120));
        }
    }

    if let Some((_, copied_at)) = &s.copied {
        let elapsed = copied_at.elapsed();
        if elapsed > Duration::from_millis(1400) {
            s.copied = None;
            dirty = true;
        } else {
            tx.wake_after(
                Duration::from_millis(1400).saturating_sub(elapsed) + Duration::from_millis(20),
            );
        }
    }

    if s.status.expire_or_schedule(s.recovery.is_some(), tx) {
        s.recovery = None;
        s.sync_tray();
        dirty = true;
    }

    dirty
}

pub fn panel_on_key_capture(s: &mut PanelState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    #[cfg(target_os = "linux")]
    if s.hotkey_capturing && ev.key != Key::Escape {
        tx.instant();
        match hotkey::gnome::GnomeShortcut::from_rune_key(ev) {
            hotkey::gnome::KeyCapture::ModifierOnly => {}
            hotkey::gnome::KeyCapture::Valid(binding) => {
                s.hotkey_capturing = false;
                hotkey::request_shortcut(hotkey::ShortcutRequest::SetGnome(binding));
            }
            hotkey::gnome::KeyCapture::Invalid => {
                s.hotkey_capturing = false;
            }
        }
        return true;
    }

    if ev.key == Key::Escape {
        tx.instant();
        if s.hotkey_capturing {
            s.toggle_hotkey_capture();
        } else if s.clear_history_pending {
            s.clear_history_pending = false;
        } else {
            s.close_panel(tx);
        }
        return true;
    }

    false
}

pub fn panel_view(s: &PanelState, cx: &mut Cx<PanelState>) -> El {
    theme::apply_window_defaults(cx);

    let active_idx = match s.active_tab {
        SettingsTab::Stats => 0,
        SettingsTab::Settings => 1,
    };
    let panel_tabs = controls::segmented_tabs(
        "panel_tabs",
        active_idx,
        &[("stats", "Stats"), ("settings", "Settings")],
        |s: &mut PanelState, idx, _tx| {
            s.active_tab = if idx == 1 {
                SettingsTab::Settings
            } else {
                SettingsTab::Stats
            };
        },
    );

    let header = row()
        .key("panel_header")
        .w_full()
        .center_y()
        .justify_between()
        .gap(8.0)
        .pb(8.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .gap(8.0)
                .window_drag()
                .child(text("TDT").font(theme::TITLE).color(theme::text()).nowrap()),
        )
        .child(
            row()
                .center_y()
                .gap(8.0)
                .child(panel_tabs)
                .child(controls::icon_button(
                    "close_settings_btn",
                    &controls::ICON_X,
                    "Close",
                    theme::muted(),
                    |s: &mut PanelState, tx: &mut Tx| s.close_panel(tx),
                )),
        );

    let tab_body = match s.active_tab {
        SettingsTab::Stats => render_stats_tab(s),
        SettingsTab::Settings => col()
            .key("settings_scroll_wrap")
            .grow(1.0)
            .min_h(0.0)
            .mr(-SCROLL_GUTTER)
            .child(
                col()
                    .key("settings_scroll")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec::default())
                    .scroll_edge_fade(12.0)
                    .child(
                        col()
                            .w_full()
                            .pr(SCROLL_GUTTER)
                            .child(render_settings_tab(s)),
                    ),
            ),
    };

    let mut shell = col()
        .key("stats_settings_container")
        .w_full()
        .h_full()
        .padding(theme::PAD)
        .radius(theme::R_WINDOW)
        .clip_rounded(theme::R_WINDOW)
        .fill(Color::BLACK)
        .border(1.0, theme::edge())
        .child(header);

    if let Some(recovery) = &s.recovery {
        let show_retry = recovery.kind == ErrorKind::Microphone;
        shell = shell.child(
            el().w_full()
                .pb(theme::GAP_SECTION)
                .child(controls::recovery_alert(
                    recovery.message.clone(),
                    show_retry,
                    |s: &mut PanelState, _| {
                        s.send(CoordEvent::RetryMicrophone);
                        hotkey::wake_loop();
                    },
                    |s: &mut PanelState, tx| {
                        tx.instant();
                        s.dismiss_recovery();
                    },
                )),
        );
    }

    shell.child(tab_body)
}

/// What the user gets from Trit on this computer. The figures are of the last
/// takes and the totals are of all takes, and the card says so.
fn render_engine_card(s: &PanelState) -> El {
    let figure = |value: String, label: String| {
        col()
            .grow(1.0)
            .w(0.0)
            .gap(2.0)
            .child(text(value).font(theme::FIGURE).color(theme::text()))
            .child(text(label).font(theme::CAPTION).color(theme::muted()))
    };
    let total = |value: String, label: &'static str| {
        row()
            .center_y()
            .gap(4.0)
            .child(text(value).font(theme::LABEL_SM).color(theme::text()))
            .child(text(label).font(theme::CAPTION).color(theme::muted()))
    };

    let recent = s.stats.recent_speed();
    let mut heading = row()
        .w_full()
        .center_y()
        .gap(theme::GAP_TIGHT)
        .child(orb(LIVE_ORB))
        .child(
            text(format!("Trit on {}", s.device_name()))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(theme::CAPTION)
                .color(theme::muted()),
        );
    if let Some(recent) = recent {
        heading = heading.child(
            text(match recent.takes {
                1 => "Last dictation".to_string(),
                takes => format!("Last {takes} dictations"),
            })
            .font(theme::CAPTION)
            .color(theme::muted())
            .nowrap(),
        );
    }
    let mut card = col()
        .key("engine_card")
        .w_full()
        .gap(10.0)
        .px(theme::CONTENT_INSET)
        .py(12.0)
        .radius(theme::R_SECTION)
        .fill(theme::raised())
        .border(1.0, theme::edge())
        .child(heading);
    if let Some(recent) = recent {
        let figures = row().w_full().gap(8.0).child(figure(
            format_latency_ms(recent.wait_ms),
            "typical transcription time after you stop".into(),
        ));
        card = card
            .child(figures)
            .child(el().w_full().h(1.0).fill(theme::edge()));
    }
    card.child(
        row()
            .key("stats_totals")
            .w_full()
            .center_y()
            .justify_between()
            .child(text("All time").font(theme::CAPTION).color(theme::muted()))
            .child(total(
                format_count(s.stats.total_transcriptions),
                "dictations",
            ))
            .child(total(format_count(s.stats.total_words), "words"))
            .child(
                text(format_duration(s.stats.total_seconds))
                    .font(theme::LABEL_SM)
                    .color(theme::text()),
            ),
    )
}

/// The Stats page before the first take: how to make one.
fn render_first_take(s: &PanelState) -> El {
    #[cfg(not(target_os = "linux"))]
    let keys = Some(s.hotkey.key_labels());
    #[cfg(target_os = "linux")]
    let keys = s.linux_shortcut_labels();
    let line = |words: &'static str| text(words).font(theme::LABEL).color(theme::text());
    let how = match keys {
        Some(keys) => row()
            .center_y()
            .gap(8.0)
            .child(line("Press"))
            .child(controls::keycap_row(keys))
            .child(line("and talk")),
        None => line("Click the pill and talk"),
    };
    let result = if s.auto_paste() {
        "Press it again, and the text is in your app."
    } else {
        "Press it again, and the text is on your clipboard."
    };
    col()
        .key("first_take")
        .w_full()
        .grow(1.0)
        .center()
        .gap(10.0)
        .pb(48.0)
        .child(el().pb(6.0).child(orb(36.0)))
        .child(how)
        .child(text(result).font(theme::CAPTION).color(theme::muted()))
}

fn render_stats_tab(s: &PanelState) -> El {
    if s.stats.total_transcriptions == 0 {
        return render_first_take(s);
    }

    let has_recents = !s.stats.history.is_empty();
    let mut history_header = row()
        .w_full()
        .min_h(28.0)
        .center_y()
        .justify_between()
        .px(theme::CONTENT_INSET)
        .child(controls::group_label("Recent"));

    if has_recents && !s.clear_history_pending {
        history_header = history_header.child(controls::icon_button(
            "clear_recents_btn",
            &controls::ICON_TRASH,
            "Clear history",
            theme::muted(),
            |s: &mut PanelState, _| s.clear_history_pending = true,
        ));
    }

    let mut list = col().w_full().gap(2.0);
    if !has_recents {
        list = list.child(
            text("Your next dictations show here.")
                .px(theme::CONTENT_INSET)
                .font(theme::CAPTION)
                .color(theme::subtle()),
        );
    } else {
        let today = if s.preview {
            preview::FIXTURE_DAY.to_string()
        } else {
            crate::clock::local_hms()
        };
        for (idx, item) in s.stats.history.iter().enumerate() {
            let latest = idx == 0;
            let is_copied = s
                .copied
                .as_ref()
                .is_some_and(|(key, _)| key == &item.timestamp);
            let expanded = s.expanded_history_key.as_deref() == Some(item.timestamp.as_str());
            let can_expand = history_text_overflows(&item.text, latest) || item.said.is_some();

            let copy_key = item.timestamp.clone();
            let copy_text = item.text.clone();
            let copy_btn = controls::icon_button(
                format!("history_copy:{}", item.timestamp),
                if is_copied {
                    &controls::ICON_CHECK
                } else {
                    &controls::ICON_COPY
                },
                if is_copied { "Copied" } else { "Copy" },
                if is_copied {
                    theme::success()
                } else {
                    theme::muted()
                },
                move |s: &mut PanelState, tx: &mut Tx| s.copy_history(&copy_key, &copy_text, tx),
            );
            let copy_slot = if is_copied {
                el().child(copy_btn)
            } else {
                el().group_opacity(0.7, 1.0)
                    .group_motion(theme::PRESS, theme::EXIT)
                    .child(copy_btn)
            };

            let mut body_text = text(item.text.as_str())
                .w_full()
                .font(if latest { theme::BODY } else { theme::CAPTION })
                .color(theme::text());
            body_text = if expanded {
                body_text.wrap()
            } else {
                body_text.max_lines(if latest { 4 } else { 2 })
            };

            let mut card = col()
                .key(format!("history_row:{}", item.timestamp))
                .w_full()
                .gap(2.0)
                .px(theme::CONTENT_INSET)
                .py(8.0)
                .radius(theme::R_CHIP)
                .hover_group()
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(format!(
                                "{}{}{}",
                                short_time(&item.timestamp, &today),
                                item.transcription_ms
                                    .map(|ms| format!(" · {}", format_latency_ms(ms)))
                                    .unwrap_or_default(),
                                if item.said.is_some() {
                                    " · corrected"
                                } else {
                                    ""
                                }
                            ))
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(theme::CAPTION)
                            .color(theme::muted()),
                        )
                        // The button is taller than the line of text.
                        .child(el().my(-4.0).child(copy_slot)),
                )
                .child(body_text);

            if let Some(said) = item.said.as_ref().filter(|_| expanded) {
                card = card.child(
                    text(format!("You said: {said}"))
                        .w_full()
                        .pt(4.0)
                        .wrap()
                        .font(theme::CAPTION)
                        .color(theme::muted()),
                );
            }
            if can_expand {
                let expand_key = item.timestamp.clone();
                card = controls::pressable(
                    card.focusable(true)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(theme::hover())
                        .press_fill(theme::pressed()),
                    move |s: &mut PanelState, tx: &mut Tx| {
                        tx.instant();
                        s.toggle_history_preview(&expand_key);
                    },
                )
                .child(
                    text(if expanded { "Show less" } else { "Show more" })
                        .font(theme::CAPTION)
                        .color(theme::muted()),
                );
            }

            list = list.child(card);
        }
    }

    let mut page = col()
        .key("panel_tab_stats")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(theme::GAP_TIGHT)
        .child(render_engine_card(s))
        .child(history_header);

    if s.clear_history_pending {
        page = page.child(
            col()
                .key("clear_history_confirm")
                .transition(Transition::scale(theme::ENTRY_SCALE))
                .transition_motion(theme::ENTER, theme::EXIT)
                .w_full()
                .gap(8.0)
                .px(theme::CONTENT_INSET)
                .py(12.0)
                .radius(theme::R_SECTION)
                .fill(theme::well())
                .child(
                    text("Clear history?")
                        .font(theme::LABEL)
                        .color(theme::text()),
                )
                .child(
                    row()
                        .w_full()
                        .justify_end()
                        .gap(8.0)
                        .child(controls::ghost_button(
                            "cancel_clear",
                            "Cancel",
                            |s: &mut PanelState, tx| {
                                tx.instant();
                                s.clear_history_pending = false;
                            },
                        ))
                        .child(controls::danger_button(
                            "confirm_clear",
                            "Clear",
                            |s: &mut PanelState, tx| {
                                tx.instant();
                                s.clear_recents();
                            },
                        )),
                ),
        );
    }

    page.child(
        col()
            .key("history_scroller")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .child(list),
    )
}

fn render_model_section(s: &PanelState) -> El {
    let phase = s.model_phase.lock().clone();
    let switching = s.loading().filter(|load| load.use_gpu != s.active_use_gpu);
    let gpu_sub = if s.active_model.is_none() && s.loading().is_none() {
        "Applies when you load a model.".to_string()
    } else if let Some(load) = switching {
        format!(
            "Switching to the {}...",
            if load.use_gpu { "GPU" } else { "CPU" }
        )
    } else if !s.active_use_gpu && s.settings.get(|config| config.use_gpu) {
        "The GPU did not start, so the model runs on the CPU.".to_string()
    } else {
        format!("Runs on {}.", s.device_name())
    };
    let mut section = controls::section("Speech model");

    // Older installations can keep dictating until the user changes models.
    if let Some(id) = s
        .active_model
        .as_deref()
        .filter(|id| !models::picker_models().any(|m| m.id == *id))
    {
        section = section.note(controls::inset(controls::inline_message(
            Severity::Info,
            format!("{} is active.", models::resolve(id).label),
        )));
    }

    for spec in models::picker_models() {
        let id = spec.id;
        let active = s.active_model.as_deref() == Some(id);
        let installed = s.installed_models.iter().any(|known| known == id);
        let key = format!("model_row:{id}");
        let description = if id == models::UNIFIED_ID {
            "Most accurate"
        } else {
            "Fastest"
        };
        let caption = format!("{description} · {}", spec.size_label);
        let model_row = if active {
            controls::line_row(
                spec.label,
                format!("Active · {description}"),
                icon(&controls::ICON_CHECK_CIRCLE, 18.0)
                    .color(theme::success())
                    .key(format!("active_model:{id}")),
            )
            .key(key)
        } else if s.loading().is_some_and(|load| load.id == id) {
            controls::line_row(
                spec.label,
                "Loading model",
                text(format!("{}%", s.model_progress_drawn / 10))
                    .font(theme::META)
                    .color(theme::muted()),
            )
            .key(key)
        } else if installed {
            controls::clickable_row(
                key,
                spec.label,
                format!("Installed · {description}"),
                text("Use").font(theme::LABEL_SM).color(theme::accent()),
                move |s: &mut PanelState, _| s.select_model(id),
            )
        } else {
            let (label, downloading) = match &phase {
                DownloadPhase::Downloading {
                    id: target,
                    progress,
                } if target == id => (
                    format!("{}%", models::percent(progress.done, progress.total)),
                    true,
                ),
                DownloadPhase::Failed { id: target, .. } if target == id => ("Retry".into(), false),
                _ => ("Download".into(), false),
            };
            let disabled = s.pending.is_some()
                || matches!(
                    phase,
                    DownloadPhase::Downloading { .. } | DownloadPhase::Ready { .. }
                );
            controls::line_row(
                spec.label,
                caption,
                controls::button(
                    format!("download_model:{id}"),
                    label,
                    ButtonVariant::Secondary,
                    disabled,
                    downloading,
                    move |s: &mut PanelState, _| s.start_model_download(id),
                )
                .label(format!("Download {}", spec.label)),
            )
            .key(key)
        };
        section = section.row(model_row);
    }
    match &phase {
        DownloadPhase::Downloading { progress, .. } => {
            section = section.note(controls::inset(controls::progress_bar(
                "model_progress",
                progress.done,
                progress.total,
            )));
        }
        DownloadPhase::Failed { message, .. } => {
            section = section.note(controls::inset(controls::inline_message(
                Severity::Danger,
                message.clone(),
            )));
        }
        _ => {}
    }
    if s.loading().is_some() {
        section = section.note(controls::inset(controls::progress_bar(
            "model_load",
            u64::from(s.model_progress_drawn),
            1000,
        )));
    }
    section
        .row(controls::switch_row(
            "use_gpu_row",
            "Use GPU",
            gpu_sub,
            s.selected_use_gpu,
            |s: &mut PanelState, _| s.set_use_gpu(!s.selected_use_gpu),
        ))
        .build()
}

fn render_settings_tab(s: &PanelState) -> El {
    // --- Dictation section ---
    let mut dictation = controls::section("Dictation");

    #[cfg(any(windows, target_os = "macos"))]
    {
        let capturing = s.hotkey_capturing;
        let hotkey_sub = if capturing {
            "Press keys or a side mouse button. Esc cancels."
        } else {
            "Tap to toggle. Hold to talk."
        };
        let hotkey_control = row()
            .instant_changes()
            .center_y()
            .gap(8.0)
            .child(if capturing {
                text("Press keys")
                    .font(theme::CAPTION)
                    .color(theme::text())
                    .nowrap()
            } else {
                controls::keycap_row(s.hotkey.key_labels())
            })
            .child(controls::secondary_button(
                "hotkey_bind_btn",
                if capturing { "Cancel" } else { "Change" },
                |s: &mut PanelState, _| s.toggle_hotkey_capture(),
            ));

        let hotkey_row = || {
            controls::clickable_row(
                "hotkey_row",
                "Shortcut",
                hotkey_sub,
                hotkey_control,
                |s: &mut PanelState, _| s.toggle_hotkey_capture(),
            )
        };
        #[cfg(target_os = "macos")]
        let hotkey_row = s.hotkey_error.as_ref().map_or_else(hotkey_row, |error| {
            controls::line_row("Shortcut", error.clone(), el())
        });
        #[cfg(windows)]
        let hotkey_row = hotkey_row();

        let is_auto_paste = s.auto_paste();
        let auto_paste_row = controls::switch_row(
            "auto_paste_row",
            "Auto-paste",
            if is_auto_paste {
                "Inserts into the app you were using."
            } else {
                "Copies text to the clipboard."
            },
            is_auto_paste,
            |s: &mut PanelState, _| s.toggle_auto_paste(),
        );
        dictation = dictation.row(hotkey_row).row(auto_paste_row);
    }

    #[cfg(target_os = "linux")]
    {
        dictation = dictation.row(render_linux_shortcut_row(s));
        if let hotkey::ShortcutStatus::Gnome {
            error: Some(err), ..
        } = &s.desktop_shortcut
        {
            dictation = dictation.note(controls::inset(controls::inline_message(
                Severity::Danger,
                err.clone(),
            )));
        }
        if !matches!(
            s.desktop_shortcut,
            hotkey::ShortcutStatus::Gnome { .. }
                | hotkey::ShortcutStatus::Registered {
                    trigger: Some(_),
                    ..
                }
        ) {
            dictation = dictation.note(controls::inset(controls::inline_message(
                Severity::Info,
                "For a manual shortcut, bind tdt --toggle in system keyboard settings. If you use the portable archive, use the full path to tdt.",
            )));
        }
    }

    let (show_pill, show_words, fix_corrections, remove_fillers, use_dictionary) =
        s.settings.get(|config| {
            (
                config.show_pill,
                config.show_words,
                config.fix_corrections,
                config.remove_fillers,
                config.use_dictionary,
            )
        });
    dictation = dictation.row(controls::switch_row(
        "show_pill_row",
        "Show floating pill",
        "Sounds still play when hidden.",
        show_pill,
        |s: &mut PanelState, _| {
            s.save_setting(|config| config.show_pill = !config.show_pill);
            if let Some(pill) = &s.pill_handle {
                if !s.settings.get(|config| config.show_pill) {
                    pill.hide();
                }
            }
        },
    ));
    if show_pill {
        dictation = dictation.row(controls::switch_row(
            "show_words_row",
            "Show words while you talk",
            if show_words {
                "The pill shows what you said so far."
            } else {
                "The pill shows only the sound level."
            },
            show_words,
            |s: &mut PanelState, _| {
                s.save_setting(|config| config.show_words = !config.show_words);
            },
        ));
    }
    dictation = dictation
        .row(controls::switch_row(
            "corrections_row",
            "Fix self-corrections",
            if fix_corrections {
                "\"Friday, no wait, Thursday\" becomes \"Thursday\"."
            } else {
                "Keeps the words that you take back."
            },
            fix_corrections,
            |s: &mut PanelState, _| {
                s.save_setting(|config| config.fix_corrections = !config.fix_corrections);
            },
        ))
        .row(controls::switch_row(
            "fillers_row",
            "Remove filler words",
            if remove_fillers {
                "Drops um, uh, and similar sounds."
            } else {
                "Keeps every word as spoken."
            },
            remove_fillers,
            |s: &mut PanelState, _| {
                let on = !s.settings.get(|config| config.remove_fillers);
                s.save_setting(|config| config.remove_fillers = on);
            },
        ))
        .row(controls::switch_row(
            "use_dictionary_row",
            "Use dictionary",
            if use_dictionary {
                "Favor your saved names and terms."
            } else {
                "Your terms are saved but inactive."
            },
            use_dictionary,
            |s: &mut PanelState, _| {
                s.save_setting(|config| config.use_dictionary = !config.use_dictionary);
            },
        ))
        .row(controls::clickable_row(
            "dictionary_row",
            "Saved terms",
            "One name or phrase per line.",
            controls::secondary_button("dictionary_btn", "Edit", |s: &mut PanelState, _| {
                s.open_dictionary();
            }),
            |s: &mut PanelState, _| s.open_dictionary(),
        ));

    if let Some(error) = &s.dictionary_error {
        dictation = dictation.note(controls::inset(controls::inline_message(
            Severity::Danger,
            error.clone(),
        )));
    }

    // --- App section ---
    let phase = s.update.lock().clone();
    let current = update::current_version();
    let (update_sub, update_action) = match &phase {
        UpdatePhase::Idle => (
            format!("Version {current}"),
            "Check for updates".to_string(),
        ),
        UpdatePhase::Checking => ("Checking for updates.".to_string(), "Checking".to_string()),
        UpdatePhase::UpToDate => (
            format!("Version {current} is up to date."),
            "Check again".to_string(),
        ),
        UpdatePhase::Available(release) => (
            format!("Version {} is ready. You have {current}.", release.version),
            if release.can_install() {
                "Update now"
            } else if cfg!(target_os = "macos") {
                "Download"
            } else {
                "Get packages"
            }
            .to_string(),
        ),
        UpdatePhase::Downloading { done, total } => (
            format!(
                "Downloading {} of {}.",
                models::format_mb(*done),
                models::format_mb(*total)
            ),
            format!("{}%", models::percent(*done, *total)),
        ),
        UpdatePhase::Installing => (
            "Installing. TDT opens again in a moment.".to_string(),
            "Restarting".to_string(),
        ),
        #[cfg(target_os = "linux")]
        UpdatePhase::ReadyToRestart(_) => {
            ("Restarting TDT...".to_string(), "Restarting".to_string())
        }
        UpdatePhase::Failed(error) => (clip_text(error, 48), "Try again".to_string()),
    };
    let update_variant = if matches!(phase, UpdatePhase::Available(_)) {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Secondary
    };
    let update_btn = controls::button(
        "check_updates_btn",
        update_action,
        update_variant,
        phase.is_busy(),
        phase.is_loading(),
        |s: &mut PanelState, _tx: &mut Tx| {
            if s.preview {
                return;
            }
            // Drop the lock before check or install claims the update.
            let phase = s.update.lock().clone();
            match phase {
                #[cfg(not(windows))]
                UpdatePhase::Available(release) if !release.can_install() => {
                    let _ = _tx.open_url(release.downloads_url());
                }
                #[cfg(not(target_os = "macos"))]
                UpdatePhase::Available(_) => update::install(&s.update),
                phase if !phase.is_busy() => s.check_for_update(CheckKind::Manual),
                _ => {}
            }
        },
    );

    let startup_title = if cfg!(windows) {
        "Start with Windows"
    } else if cfg!(target_os = "macos") {
        "Start at login"
    } else {
        "Start on sign-in"
    };
    let auto_updates = s.settings.get(|config| config.check_updates);
    let save_takes = s.settings.get(|config| config.save_takes);
    let mut app_section = controls::section("App")
        .row(controls::switch_row(
            "startup_row",
            startup_title,
            "Opens TDT when you sign in.",
            s.autostart_enabled,
            |s: &mut PanelState, _| s.set_autostart(!s.autostart_enabled),
        ))
        .row(controls::switch_row(
            "auto_updates_row",
            "Check for updates automatically",
            if auto_updates {
                update::AUTOMATIC_SCHEDULE
            } else {
                "Only when you select Check for updates."
            },
            auto_updates,
            |s: &mut PanelState, _| {
                let on = !s.settings.get(|config| config.check_updates);
                s.save_setting(|config| config.check_updates = on);
            },
        ))
        .row(controls::line_row("Updates", update_sub, update_btn));

    if let UpdatePhase::Downloading { done, total } = phase {
        app_section = app_section.note(controls::inset(controls::progress_bar(
            "update_progress",
            done,
            total,
        )));
    }

    app_section = app_section.row(controls::switch_row(
        "save_takes_row",
        "Save takes for testing",
        if save_takes {
            voice_stt_desktop::stt::takes::folder()
                .map(|path| format!("Audio and text go to {}.", path.display()))
                .unwrap_or_else(|| "The data folder could not be found.".into())
        } else {
            "Off. Nothing is kept.".to_string()
        },
        save_takes,
        |s: &mut PanelState, _| {
            let on = !s.settings.get(|config| config.save_takes);
            s.save_setting(|config| config.save_takes = on);
        },
    ));

    let mut model = col().w_full().gap(8.0).child(render_model_section(s));
    if let Some(error) = &s.model_error {
        model = model.child(controls::inline_message(Severity::Danger, error.clone()));
    }

    let page = col()
        .key("panel_tab_settings")
        .w_full()
        .gap(theme::GAP_SECTION + 4.0);
    // Nothing works before there is a model, so it comes first.
    let mut page = if s.active_model.is_none() {
        page.child(model).child(dictation.build())
    } else {
        page.child(dictation.build()).child(model)
    };

    page = page.child(app_section.build());

    if let Some(error) = &s.settings_error {
        page = page.child(controls::inline_message(Severity::Danger, error.clone()));
    }

    page
}

#[cfg(target_os = "linux")]
fn render_linux_shortcut_row(s: &PanelState) -> El {
    use hotkey::{ShortcutRequest, ShortcutStatus};
    if let ShortcutStatus::Gnome { binding, .. } = &s.desktop_shortcut {
        let capturing = s.hotkey_capturing;
        let subtitle = if capturing {
            "Press keys. Esc cancels."
        } else if binding.is_some() {
            "Tap to start and stop."
        } else {
            "No shortcut set. Click Set shortcut, then press keys."
        };
        let mut trailing = row().center_y().gap(8.0);
        if capturing {
            trailing = trailing.child(
                text("Press keys")
                    .font(theme::CAPTION)
                    .color(theme::text())
                    .nowrap(),
            );
        } else if let Some(shortcut) = binding {
            trailing = trailing.child(controls::keycap_row(shortcut.key_labels()));
        }
        trailing = trailing.child(controls::button(
            "hotkey_bind_btn",
            if capturing {
                "Cancel"
            } else if binding.is_some() {
                "Change"
            } else {
                "Set shortcut"
            },
            ButtonVariant::Secondary,
            s.preview,
            false,
            |s: &mut PanelState, _| s.toggle_hotkey_capture(),
        ));
        if !capturing && binding.is_some() {
            trailing = trailing.child(controls::button(
                "disable_linux_shortcut",
                "Turn off",
                ButtonVariant::Secondary,
                s.preview,
                false,
                |_: &mut PanelState, _| {
                    hotkey::request_shortcut(ShortcutRequest::DisableGnome);
                },
            ));
        }
        return controls::clickable_row(
            "hotkey_row",
            "Shortcut",
            subtitle,
            trailing,
            |s: &mut PanelState, _| {
                if !s.preview {
                    s.toggle_hotkey_capture();
                }
            },
        );
    }

    let (subtitle, button) = match &s.desktop_shortcut {
        ShortcutStatus::Checking => ("Checking desktop shortcut support.".into(), None),
        ShortcutStatus::Gnome { .. } => unreachable!(),
        ShortcutStatus::Ready => (
            "Tap to toggle. Hold to talk.".into(),
            Some(("Set shortcut", ShortcutRequest::Set)),
        ),
        ShortcutStatus::Setting => (
            "Choose a key combination in your desktop's dialog.".into(),
            None,
        ),
        ShortcutStatus::Registered {
            trigger,
            can_change,
        } => (
            match (trigger, can_change) {
                (Some(label), true) => format!("{label}. Tap to toggle. Hold to talk."),
                (Some(label), false) => {
                    format!("{label}. Change it in system keyboard settings.")
                }
                (None, true) => "No keys assigned.".into(),
                (None, false) => "Assign keys to TDT in system keyboard settings.".into(),
            },
            if *can_change {
                Some(("Change", ShortcutRequest::Change))
            } else {
                None
            },
        ),
        ShortcutStatus::Failed => (
            "TDT could not set a shortcut. Try again or add one in system settings.".into(),
            Some(("Try again", ShortcutRequest::Set)),
        ),
        ShortcutStatus::Unavailable => ("The desktop shortcut dialog is unavailable.".into(), None),
    };

    let mut trailing = row().center_y().gap(8.0);
    if let Some((label, request)) = button {
        trailing = trailing.child(controls::button(
            "linux_shortcut",
            label,
            ButtonVariant::Secondary,
            s.preview,
            false,
            move |s: &mut PanelState, _| {
                if hotkey::request_shortcut(request.clone())
                    && matches!(request, ShortcutRequest::Set)
                {
                    s.desktop_shortcut = ShortcutStatus::Setting;
                }
            },
        ));
    }
    if matches!(s.desktop_shortcut, ShortcutStatus::Registered { .. }) {
        trailing = trailing.child(controls::secondary_button(
            "disable_linux_shortcut",
            "Turn off",
            |_: &mut PanelState, _| {
                hotkey::request_shortcut(ShortcutRequest::Disable);
            },
        ));
    }
    controls::line_row("Shortcut", subtitle, trailing)
}

// ============================================================================
// Shared by Rune's scene CLI and TDT_PREVIEW_STATE.
// ============================================================================

type SceneEntry<S> = (&'static str, fn(&mut S));

// Rune requires a non-capturing function for each scene. Reset the fixture
// before each callback so a previous scene cannot affect this one.
macro_rules! scenes {
    ($s:ident; $($name:literal => $init:expr),+ $(,)?) => {
        &[$(($name, |$s| { $s.reset_preview(); $init })),+]
    };
}

pub const PILL_SCENES: &[SceneEntry<PillState>] = scenes!(s;
    "bubble.idle" => (),
    "bubble.motion" => s.preview = PillPreview::Motion { slow: false },
    "bubble.motion.slow" => s.preview = PillPreview::Motion { slow: true },
    "bubble.hover" => s.pill_hovered = true,
    "bubble.listening.quiet" => s.preview_listening(12, false),
    "bubble.listening.loud" => s.preview_listening(12, true),
    "bubble.words" => s.preview_words(4, "Restart the Kubernetes pod, then check"),
    "bubble.words.long" => s.preview_words(
        12,
        "I moved the design review to Thursday at 3 PM so the whole team can join",
    ),
    "bubble.words.limit" => s.preview_words(
        115,
        "Then we can go through the open questions about the onboarding flow",
    ),
    "bubble.transcribing" => s.status = HudStatus::Transcribing { since: Instant::now() },
    "bubble.success.copied" => s.preview_success(),
    "bubble.success.pasted" => s.preview_success(),
    "bubble.error" => s.preview_error("Microphone was disconnected"),
    "bubble.setup" => s.model_ready = false,
    "bubble.no-speech" => {
        s.status = HudStatus::NoSpeech { since: Instant::now() };
        s.has_recovery = true;
    },
    "bubble.copy-failed" => s.preview_error("Could not copy text. Open History to copy the saved transcript."),
    "bubble.paste-fallback" => {
        s.status = HudStatus::Success {
            transcription_ms: 240,
            finished_at: Instant::now(),
        };
        s.has_recovery = true;
    },
    "bubble.limit" => s.preview_listening(115, true),
);

pub const PANEL_SCENES: &[SceneEntry<PanelState>] = scenes!(s;
    "panel.setup" => {
        s.active_model = None;
        s.installed_models.clear();
    },
    "panel.model.failed" => {
        *s.model_phase.lock() = DownloadPhase::Failed {
            id: PREVIEW_OTHER_MODEL.into(),
            message: "Download failed. Check your connection and try again.".into(),
        };
    },
    "panel.model.loading" => {
        s.installed_models.push(PREVIEW_OTHER_MODEL.into());
        s.selected_model = PREVIEW_OTHER_MODEL.into();
        s.pending = Some(PendingModel::Loading(Arc::new(ModelLoad {
            id: PREVIEW_OTHER_MODEL,
            use_gpu: s.selected_use_gpu,
            progress: AtomicU32::new(450),
        })));
        s.model_progress_drawn = 450;
    },
    "panel.model.ready" => {
        s.installed_models.push(PREVIEW_OTHER_MODEL.into());
        s.selected_model = PREVIEW_OTHER_MODEL.into();
        s.active_model = Some(PREVIEW_OTHER_MODEL.into());
    },
    "panel.recovery" => s.set_error(
        "Microphone disconnected. Connect a microphone, check Windows microphone access, then choose Retry microphone.".into(),
        ErrorKind::Microphone,
    ),
    "panel.history.clear" => {
        s.preview_stats(3);
        s.clear_history_pending = true;
    },
    "panel.stats.empty" => s.preview_stats(0),
    "panel.stats.history" => s.preview_stats(3),
    "panel.stats.overflow" => s.preview_stats(8),
    "panel.stats.expanded" => {
        s.preview_stats(3);
        s.expanded_history_key = s.stats.history.first().map(|item| item.timestamp.clone());
    },
    "panel.stats.corrected" => {
        s.preview_stats(3);
        s.expanded_history_key = s.stats.history.last().map(|item| item.timestamp.clone());
    },
    "panel.stats.copied" => {
        s.preview_stats(3);
        s.copied = s.stats.history.first().map(|item| (item.timestamp.clone(), Instant::now()));
    },
    "panel.settings.defaults" => (),
    "panel.settings.gpu" => {
        s.selected_use_gpu = true;
        s.active_use_gpu = true;
        s.gpu_adapter = Some(preview::FIXTURE_GPU.into());
    },
    "panel.settings.autopaste.off" => {
        let _ = s.settings.update(|config| config.auto_paste = false);
    },
    "panel.settings.startup.on" => s.autostart_enabled = true,
    "panel.settings.startup.error" => {
        s.settings_error = Some("Could not change startup. Check Windows startup permissions and try again.".into());
    },
    "panel.settings.hotkey.capture" => s.hotkey_capturing = true,
    "panel.settings.update.checking" => s.preview_update(UpdatePhase::Checking),
    "panel.settings.update.uptodate" => s.preview_update(UpdatePhase::UpToDate),
    "panel.settings.update.available" => s.preview_update(UpdatePhase::Available(update::Release::preview("0.4.1"))),
    "panel.settings.update.downloading" => s.preview_update(UpdatePhase::Downloading {
        done: 12_000_000,
        total: 28_000_000,
    }),
    "panel.settings.update.installing" => s.preview_update(UpdatePhase::Installing),
    "panel.settings.update.failed" => s.preview_update(UpdatePhase::Failed("Could not reach GitHub.".into())),
);

// ============================================================================
// Pure helpers
// ============================================================================

fn preview_wave(loud: bool) -> [f32; WAVE_BARS] {
    let mut peaks = [0.0; WAVE_BARS];
    for (index, slot) in peaks.iter_mut().enumerate() {
        let t = index as f32 / WAVE_BARS as f32;
        let wave = (t * std::f32::consts::PI * 3.0).sin().abs();
        *slot = if loud {
            0.35 + 0.6 * wave
        } else {
            0.04 + 0.12 * wave
        };
    }
    peaks
}

fn history_text_overflows(text: &str, latest: bool) -> bool {
    let limit = if latest {
        LATEST_EXPAND_CHARS
    } else {
        HISTORY_EXPAND_CHARS
    };
    text.chars().count() > limit
}

#[cfg(test)]
mod tests {
    use super::{
        panel_on_key_capture, panel_poll, panel_view, pill_poll, pill_view, CoordEvent, HudStatus,
        PanelState, PillState, SettingsTab, PILL_SURFACE_SIZE,
    };
    use crate::config::{AppConfig, Settings};
    use crate::dictation::{LiveWords, ViewChange};
    #[cfg(not(target_os = "linux"))]
    use crate::hotkey::HotkeyBinding;
    use crate::paste::PasteInjector;
    use crate::ui::preview;
    use crate::ui::window_util::{PANEL_HEIGHT, PANEL_WIDTH};
    use crate::update::UpdatePhase;
    use parking_lot::Mutex;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use voice_stt_desktop::stt::{EngineSlot, ErrorKind};

    fn test_panel(ui_tx: Option<crossbeam_channel::Sender<CoordEvent>>) -> PanelState {
        let mut panel = PanelState::new(
            #[cfg(not(target_os = "linux"))]
            HotkeyBinding::default(),
            crate::Services {
                stt_engine: EngineSlot::default(),
                settings: Settings::new(AppConfig::default(), false),
                update: Arc::new(Mutex::new(UpdatePhase::Idle)),
                injector: Arc::new(PasteInjector::new()),
            },
            true,
            true,
            ui_tx,
        );
        panel.stats = preview::fixture_stats(3);
        panel.active_tab = SettingsTab::Stats;
        panel
    }

    fn panel_runtime(state: PanelState) -> Runtime<PanelState> {
        Runtime::new(
            state,
            panel_view,
            (PANEL_WIDTH, PANEL_HEIGHT),
            Env::new(true, 1.0),
        )
    }

    /// Brings a row to the middle of the panel.
    fn scroll_to(rt: &mut Runtime<PanelState>, key: &str) {
        let (x, y) = rt.find(key).unwrap();
        rt.wheel(x, PANEL_HEIGHT / 2.0, PANEL_HEIGHT / 2.0 - y);
        rt.frame(0.1);
    }

    #[test]
    fn replacing_a_load_ignores_the_old_result_and_defers_activation_during_a_take() {
        use super::{models, ModelLoad, SttEngine};
        let mut panel = test_panel(None);
        let spec = models::resolve(&panel.selected_model);
        let load = || {
            Arc::new(ModelLoad {
                id: spec.id,
                use_gpu: false,
                progress: Default::default(),
            })
        };
        let old = load();
        let current = load();
        panel.pending = Some(super::PendingModel::Loading(current.clone()));
        panel.finish_load(&Arc::downgrade(&old), Err("stale".into()));
        assert!(panel.model_error.is_none());
        assert!(Arc::ptr_eq(panel.loading().unwrap(), &current));

        panel.status = HudStatus::Transcribing {
            since: Instant::now(),
        };
        panel.selected_use_gpu = false;
        let engine = Arc::new(SttEngine::new(
            std::path::Path::new("."),
            spec,
            trit::Device::Cpu,
        ));
        panel.finish_load(&Arc::downgrade(&current), Ok(engine.clone()));
        assert!(!panel.take_ready_model());
        assert!(!panel.stt_engine.is_some());
        panel.status = HudStatus::Idle;
        assert!(panel.take_ready_model());
        assert!(Arc::ptr_eq(&engine, &panel.stt_engine.get().unwrap()));
    }

    #[test]
    fn panel_tabs_switch_between_stats_and_settings() {
        let mut rt = panel_runtime(test_panel(None));
        rt.frame(0.0);
        assert_eq!(rt.state.active_tab, SettingsTab::Stats);
        assert!(rt.find("stats_totals").is_some());

        rt.click("panel_tabs/settings");
        assert_eq!(rt.state.active_tab, SettingsTab::Settings);
        assert!(rt.find("fillers_row").is_some());
        #[cfg(any(windows, target_os = "macos"))]
        assert!(rt.find("auto_paste_row").is_some());

        rt.click("panel_tabs/stats");
        assert_eq!(rt.state.active_tab, SettingsTab::Stats);
        assert!(rt.find("stats_totals").is_some());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn panel_settings_switches_toggle_config_and_emit_tray_sync() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut panel = test_panel(Some(tx));
        panel.active_tab = SettingsTab::Settings;
        let initial_auto_paste = panel.auto_paste();

        let mut rt = panel_runtime(panel);
        rt.frame(0.0);

        rt.click("auto_paste_row");
        assert_eq!(rt.state.auto_paste(), !initial_auto_paste);
        let synced = rx.try_recv().ok();
        assert!(matches!(
            synced,
            Some(CoordEvent::SyncTray { auto_paste, .. }) if auto_paste == !initial_auto_paste
        ));
    }

    #[test]
    fn hiding_pill_preserves_live_word_preference() {
        let mut panel = test_panel(None);
        panel.active_tab = SettingsTab::Settings;
        let mut rt = panel_runtime(panel);
        rt.frame(0.0);
        scroll_to(&mut rt, "show_pill_row");
        rt.click("show_pill_row");
        rt.frame(0.2);
        assert!(rt.find("show_words_row").is_none());
        assert!(rt
            .state
            .settings
            .get(|config| !config.show_pill && config.show_words));
        rt.click("show_pill_row");
        rt.frame(0.3);
        assert!(rt.find("show_words_row").is_some());
        assert!(rt.state.settings.get(|config| config.show_words));
    }

    #[test]
    fn panel_fillers_and_gpu_switches_toggle_cross_platform() {
        let mut panel = test_panel(None);
        panel.active_tab = SettingsTab::Settings;
        let initial_fillers = panel.settings.get(|config| config.remove_fillers);
        let initial_dictionary = panel.settings.get(|config| config.use_dictionary);
        let initial_gpu = panel.selected_use_gpu;

        let mut rt = panel_runtime(panel);
        rt.frame(0.0);

        scroll_to(&mut rt, "fillers_row");
        rt.click("fillers_row");
        assert_eq!(
            rt.state.settings.get(|config| config.remove_fillers),
            !initial_fillers
        );

        // With no model, the model list comes first and pushes the switches down.
        scroll_to(&mut rt, "corrections_row");
        rt.click("corrections_row");
        assert!(!rt.state.settings.get(|config| config.fix_corrections));

        scroll_to(&mut rt, "use_dictionary_row");
        rt.click("use_dictionary_row");
        assert_eq!(
            rt.state.settings.get(|config| config.use_dictionary),
            !initial_dictionary
        );

        scroll_to(&mut rt, "use_gpu_row");
        assert!(rt.find("model_row:parakeet-tdt-0.6b-v3").is_some());
        assert!(rt.find("model_row:parakeet-unified-en").is_some());
        assert!(rt.find("model_row:parakeet-tdt-0.6b-v3-q8_0").is_none());
        assert!(rt.find("model_row:cohere-transcribe-2-q8").is_none());
        let selected = rt.state.selected_model.clone();
        rt.click("use_gpu_row");
        assert_eq!(rt.state.selected_model, selected);
        assert_eq!(rt.state.selected_use_gpu, !initial_gpu);
        assert_eq!(rt.state.active_use_gpu, !initial_gpu);
    }

    #[test]
    fn picker_marks_only_the_active_model_and_preserves_the_device() {
        let mut panel = test_panel(None);
        panel.reset_preview();
        panel.active_use_gpu = true;
        panel.selected_use_gpu = true;
        let mut rt = panel_runtime(panel);
        rt.frame(0.0);
        assert!(rt.find("active_model:parakeet-tdt-0.6b-v3").is_some());
        assert!(rt.find("download_model:parakeet-unified-en").is_some());
        assert!(rt.find("active_model:parakeet-unified-en").is_none());
        rt.update(|s, _| s.installed_models.push(super::models::UNIFIED_ID.into()));
        rt.frame(0.1);
        let row = "model_row:parakeet-unified-en";
        let (x, y) = rt.find(row).unwrap();
        rt.wheel(x, PANEL_HEIGHT / 2.0, PANEL_HEIGHT / 2.0 - y);
        rt.frame(0.1);
        rt.click(row);
        assert_eq!(
            rt.state.active_model.as_deref(),
            Some(super::models::UNIFIED_ID)
        );
        rt.frame(0.3);
        assert!(rt.find("active_model:parakeet-unified-en").is_some());
        assert!(rt.find("active_model:parakeet-tdt-0.6b-v3").is_none());
        assert!(rt.state.active_use_gpu);
    }

    #[test]
    fn a_completed_download_does_not_override_a_later_choice() {
        let mut panel = test_panel(None);
        panel.reset_preview();
        *panel.model_phase.lock() = super::DownloadPhase::Ready {
            id: super::models::UNIFIED_ID.into(),
        };
        assert!(panel.take_ready_model());
        assert_eq!(
            panel.active_model.as_deref(),
            Some(super::models::DEFAULT_MODEL_ID)
        );
        assert!(panel
            .installed_models
            .iter()
            .any(|id| id == super::models::UNIFIED_ID));
    }

    #[test]
    fn panel_history_expand_and_clear_confirmation_flow() {
        let mut rt = panel_runtime(test_panel(None));
        rt.frame(0.0);
        assert_eq!(rt.state.stats.history.len(), 3);
        assert!(rt.state.expanded_history_key.is_none());

        let first_key = format!("history_row:{}", rt.state.stats.history[0].timestamp);
        rt.click(&first_key);
        assert!(rt.state.expanded_history_key.is_some());

        rt.click(&first_key);
        assert!(rt.state.expanded_history_key.is_none());

        rt.click("clear_recents_btn");
        assert!(rt.state.clear_history_pending);

        rt.click("cancel_clear");
        assert!(!rt.state.clear_history_pending);
        assert_eq!(rt.state.stats.history.len(), 3);

        rt.click("clear_recents_btn");
        rt.click("confirm_clear");
        assert!(!rt.state.clear_history_pending);
        assert!(rt.state.stats.history.is_empty());
    }

    #[test]
    fn panel_escape_cancels_capture_then_clear_then_closes() {
        let mut panel = test_panel(None);
        panel.preview = false;
        panel.hotkey_capturing = true;
        panel.clear_history_pending = true;

        let mut rt = panel_runtime(panel);
        rt.frame(0.0);

        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };

        // 1. First Escape cancels hotkey capture without touching clear confirmation or closing.
        rt.update(|s, tx| {
            assert!(panel_on_key_capture(s, &esc, tx));
        });
        assert!(!rt.state.hotkey_capturing);
        assert!(rt.state.clear_history_pending);
        assert!(rt.shell_request.is_none());

        // 2. Second Escape cancels pending history clear confirmation without closing.
        rt.update(|s, tx| {
            assert!(panel_on_key_capture(s, &esc, tx));
        });
        assert!(!rt.state.clear_history_pending);
        assert!(rt.shell_request.is_none());

        // 3. Third Escape closes the panel and asks to restore the prior foreground app.
        rt.update(|s, tx| {
            assert!(panel_on_key_capture(s, &esc, tx));
        });
        assert!(rt.state.restore_focus_on_close);
        assert!(rt.shell_request.is_some());
    }

    #[test]
    fn panel_focus_blur_closes_only_after_gaining_focus() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut panel = test_panel(Some(tx));
        panel.preview = false;
        panel.keep_running_on_close = true;

        let mut rt = panel_runtime(panel);
        rt.frame(0.0);

        // Initial blur before gaining focus must not dismiss the panel.
        rt.update(|s, tx| s.on_window_focus(false, tx));
        assert!(!rt.state.panel_had_focus);
        assert!(rt.shell_request.is_none());

        // Gaining focus arms blur-to-dismiss.
        rt.update(|s, tx| s.on_window_focus(true, tx));
        assert!(rt.state.panel_had_focus);
        assert!(rt.shell_request.is_none());

        // Blurring after focus closes without restoring focus to the old window.
        rt.state.restore_focus_on_close = true;
        rt.update(|s, tx| s.on_window_focus(false, tx));
        assert!(!rt.state.restore_focus_on_close);
        assert!(rt.shell_request.is_some());

        // A tray close clears transient state and leaves the coordinator active.
        rt.state.clear_history_pending = true;
        rt.state.on_panel_closed();
        assert!(!rt.state.clear_history_pending);
        assert!(!rt.state.panel_had_focus);
        assert!(rx.is_empty());

        // Without tray keep-running, OS close quits the coordinator cleanly.
        rt.state.keep_running_on_close = false;
        rt.state.on_panel_closed();
        assert!(matches!(rx.try_recv(), Ok(CoordEvent::Quit)));
    }

    #[test]
    fn panel_recovery_alert_retry_and_dismiss_work() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut panel = test_panel(Some(tx));
        panel.set_error("Microphone disconnected.".into(), ErrorKind::Microphone);

        let mut rt = panel_runtime(panel);
        rt.frame(0.0);
        assert!(rt.find("recovery_alert").is_some());
        assert!(rt.find("retry_microphone").is_some());

        rt.click("retry_microphone");
        assert!(matches!(rx.try_recv(), Ok(CoordEvent::RetryMicrophone)));

        rt.click("dismiss_recovery");
        assert!(!rt.state.has_recovery());
        assert!(matches!(rt.state.status, HudStatus::Idle));
        assert!(rt.find("recovery_alert").is_none());
        assert!(matches!(rx.try_recv(), Ok(CoordEvent::SyncTray { .. })));
    }

    #[test]
    fn panel_accessibility_roles_match_controls() {
        let mut panel = test_panel(None);
        panel.set_error("Microphone disconnected.".into(), ErrorKind::Microphone);

        let mut rt = panel_runtime(panel);
        rt.frame(0.0);

        assert!(rt.find_by_role("tab", "Stats").is_ok());
        assert!(rt.find_by_role("tab", "Settings").is_ok());
        assert!(rt.find_by_role("button", "Close").is_ok());
        assert!(rt.find_by_role("button", "Retry microphone").is_ok());
        assert!(rt.find_by_role("button", "Dismiss").is_ok());

        rt.click("panel_tabs/settings");
        assert!(rt.find_by_role("switch", "Remove filler words").is_ok());
        assert!(rt.find_by_role("switch", "Use GPU").is_ok());
    }

    #[test]
    fn pill_hover_reveals_tip_and_clicks_emit_commands() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let pill = PillState::new(vec!["Ctrl".into(), ";".into()], true, false, Some(tx));
        let mut rt = Runtime::new(pill, pill_view, PILL_SURFACE_SIZE, Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("rest_tip").is_none());

        rt.pointer_move(30.0, 25.0);
        rt.frame(0.25);
        assert!(!rt.state.pill_hovered, "transparent area is click-through");

        // Hovering the resting pill reveals the shortcut tooltip and settings gear.
        let (px, py) = rt.find("recording_overlay_pill").expect("pill present");
        rt.pointer_move(px, py);
        rt.frame(0.0);
        assert!(!rt.state.pill_hovered, "a fly-by should not open the tip");
        rt.frame(0.2);
        assert!(rt.state.pill_hovered);
        assert!(rt.find("rest_tip").is_some());

        rt.frame(0.3);
        rt.pointer_move(245.0, 73.0);
        rt.frame(0.05);
        assert!(rt.state.pill_hovered, "diagonal path to the gear");
        rt.pointer_move(px, py);
        rt.frame(0.05);
        assert!(rt.state.pill_hovered, "path back to the pill");

        // Clicking the resting pill starts dictation.
        rt.click("recording_overlay_pill");
        assert!(matches!(rx.try_recv(), Ok(CoordEvent::StartDictation)));

        // Clicking the gear opens Settings.
        rt.click("open_settings_btn");
        assert!(matches!(rx.try_recv(), Ok(CoordEvent::OpenSettings)));
    }

    #[test]
    fn meter_is_symmetric_and_release_is_slower_than_attack() {
        let full = super::live_peaks(&[1.0; super::WAVE_BARS]);
        let middle = super::LIVE_BARS / 2;
        assert_eq!(full[middle], 1.0);
        assert!(full[..=middle].windows(2).all(|pair| pair[0] < pair[1]));
        assert!(full.iter().eq(full.iter().rev()));

        let quiet = [0.0; super::LIVE_BARS];
        let mut bars = quiet;
        super::follow_wave(&mut bars, full, 0.016);
        let peak = bars[middle];
        assert!(peak > 0.7 && peak < 1.0);
        super::follow_wave(&mut bars, quiet, 0.016);
        assert!(bars[middle] > peak * 0.7 && bars[middle] < peak);
        let mut halves = quiet;
        super::follow_wave(&mut halves, full, 0.008);
        super::follow_wave(&mut halves, full, 0.008);
        assert!((halves[middle] - peak).abs() < 0.0001);
    }

    #[test]
    fn adjacent_help_targets_share_the_initial_delay() {
        let mut rt = panel_runtime(test_panel(None));
        rt.frame(0.0);
        let (x, y) = rt.find("clear_recents_btn").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.frame(0.2);
        assert!(rt.help_tooltip().is_none());
        rt.frame(0.25);
        assert_eq!(rt.help_tooltip().unwrap().0, "Clear history");
        let key = format!("history_copy:{}", rt.state.stats.history[0].timestamp);
        let (x, y) = rt.find(&key).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.016);
        assert_eq!(rt.help_tooltip().unwrap().0, "Copy");
    }

    #[test]
    fn pill_and_panel_sleep_after_hover_and_in_reduced_motion() {
        let mut panel = panel_runtime(test_panel(None));
        panel.state.preview = false;
        panel.poll = Some(panel_poll);
        panel.frame(0.0);
        assert!(!panel.animating() && panel.next_wake().is_none());
        let pill = PillState::new(vec![], true, false, None);
        let mut rt = Runtime::new(pill, pill_view, PILL_SURFACE_SIZE, Env::new(true, 1.0));
        rt.poll = Some(pill_poll);
        rt.frame(0.0);
        assert!(!rt.animating() && rt.next_wake().is_none());
        rt.pointer_move(198.0, 84.0);
        rt.frame(0.0);
        rt.frame(0.18);
        assert!(rt.state.pill_hovered);
        rt.pointer_move(30.0, 25.0);
        rt.frame(0.0);
        assert!(!rt.state.pill_hovered);
        rt.frame(0.5);
        assert!(!rt.animating() && rt.next_wake().is_none());
        rt.set_system_reduced_motion(true);
        rt.update(|s, _| {
            s.status = HudStatus::Transcribing {
                since: Instant::now() - Duration::from_secs(1),
            };
        });
        rt.frame(0.5);
        assert!(!rt.animating() && rt.next_wake().is_none());
    }

    #[test]
    fn preview_take_finishes_and_stops_scheduling_frames() {
        let mut pill = PillState::new(vec![], true, true, None);
        pill.preview = super::PillPreview::Motion { slow: true };
        let mut rt = Runtime::new(pill, pill_view, PILL_SURFACE_SIZE, Env::new(true, 1.0));
        rt.poll = Some(pill_poll);
        rt.frame(0.0);
        for frame in 1..=200 {
            rt.frame(1.0 / 60.0);
            match frame {
                30 => assert!(matches!(rt.state.status, HudStatus::Listening { .. })),
                90 => assert!(matches!(rt.state.status, HudStatus::Transcribing { .. })),
                132 => assert!(matches!(rt.state.status, HudStatus::Success { .. })),
                200 => assert!(matches!(rt.state.status, HudStatus::Idle)),
                _ => {}
            }
        }
        assert!(!rt.animating() && rt.next_wake().is_none());
    }

    #[test]
    fn pill_listening_click_emits_stop_and_transcribing_is_non_clickable() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut pill = PillState::new(vec!["Ctrl".into(), ";".into()], true, false, Some(tx));
        pill.status = HudStatus::Listening {
            started_at: Instant::now(),
        };
        let mut rt = Runtime::new(pill, pill_view, PILL_SURFACE_SIZE, Env::new(true, 1.0));
        rt.frame(0.0);

        rt.click("recording_overlay_pill");
        assert!(matches!(rx.try_recv(), Ok(CoordEvent::StopDictation)));

        rt.state.status = HudStatus::Transcribing {
            since: Instant::now(),
        };
        rt.frame(0.0);
        rt.click("recording_overlay_pill");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn pill_and_panel_polls_expire_transient_statuses() {
        // Pill poll schedules a wake while Success is fresh, then expires to Idle.
        let mut pill = PillState::new(vec!["Ctrl".into(), ";".into()], true, false, None);
        pill.status = HudStatus::Success {
            transcription_ms: 42,
            finished_at: Instant::now(),
        };
        let mut pill_rt = Runtime::new(pill, pill_view, PILL_SURFACE_SIZE, Env::new(true, 1.0));
        pill_rt.frame(0.0);
        pill_rt.update(|s, tx| {
            assert!(!pill_poll(s, 0.0, tx));
        });
        pill_rt.frame(0.0);
        assert!(pill_rt.wake_deadline().is_some());
        assert!(matches!(pill_rt.state.status, HudStatus::Success { .. }));

        pill_rt.state.status = HudStatus::Success {
            transcription_ms: 42,
            finished_at: Instant::now() - Duration::from_secs(3),
        };
        pill_rt.update(|s, tx| {
            assert!(pill_poll(s, 0.0, tx));
        });
        assert!(matches!(pill_rt.state.status, HudStatus::Idle));

        // Panel poll schedules a wake for fresh NoSpeech and copied badge, then clears both.
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut panel = test_panel(Some(tx));
        panel.preview = false;
        panel.status = HudStatus::NoSpeech {
            since: Instant::now(),
        };
        panel.copied = Some(("k1".into(), Instant::now()));

        let mut panel_rt = panel_runtime(panel);
        panel_rt.frame(0.0);
        // The first frame can take longer than the badge lasts on a busy computer.
        panel_rt.state.copied = Some(("k1".into(), Instant::now()));
        panel_rt.update(|s, tx| {
            assert!(!panel_poll(s, 0.0, tx));
        });
        panel_rt.frame(0.0);
        assert!(panel_rt.wake_deadline().is_some());

        panel_rt.state.status = HudStatus::NoSpeech {
            since: Instant::now() - Duration::from_secs(5),
        };
        panel_rt.state.copied = Some(("k1".into(), Instant::now() - Duration::from_secs(2)));
        panel_rt.update(|s, tx| {
            assert!(panel_poll(s, 0.0, tx));
        });
        assert!(matches!(panel_rt.state.status, HudStatus::Idle));
        assert!(panel_rt.state.copied.is_none());
        assert!(!panel_rt.state.has_recovery());
        assert!(matches!(
            rx.try_recv(),
            Ok(CoordEvent::SyncTray {
                status: HudStatus::Idle,
                ..
            })
        ));
    }

    #[test]
    fn success_pill_shows_only_stop_to_transcript_time() {
        use voice_stt_desktop::stt::{engine::LiveTranscript, StopTimes};

        let asked = Instant::now();
        let at = |ms| asked + Duration::from_millis(ms);
        let take = LiveTranscript {
            text: "Ship it.".into(),
            said: None,
            audio: Vec::new(),
            duration_secs: 2.0,
            read_secs: 2.0,
            read_took: Duration::from_millis(150),
            stop: StopTimes {
                asked,
                dispatched: at(12),
                closed: at(15),
                packet_age_ms: 0,
            },
            transcribed: at(70),
            diagnostics: Default::default(),
        };
        let mut panel = panel_runtime(test_panel(None));
        let mut pill = Runtime::new(
            PillState::new(vec![], true, false, None),
            pill_view,
            PILL_SURFACE_SIZE,
            Env::new(true, 1.0),
        );
        let expected = "70 ms";
        for delivered in [85, 102] {
            assert_eq!(take.latency(at(delivered)).total_ms(), delivered);
            let change = ViewChange::Success {
                transcription_ms: take.transcription_ms(),
                notice: None,
            };
            panel.update(|s, tx| pill.update(s.apply_change(change, tx)));
            pill.frame(0.0);
            let tree = pill.accessibility_json().to_string();
            assert!(tree.contains(expected), "missing {expected} in {tree}");
            for unwanted in ["Pasted", "Copied", "Ship it.", "85 ms", "102 ms"] {
                assert!(!tree.contains(unwanted), "unexpected {unwanted} in {tree}");
            }
        }
    }

    #[test]
    fn dictation_view_changes_flow_through_pill_and_panel() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut panel_rt = panel_runtime(test_panel(Some(tx)));
        let mut pill_rt = Runtime::new(
            PillState::new(vec!["Ctrl".into(), ";".into()], true, false, None),
            pill_view,
            PILL_SURFACE_SIZE,
            Env::new(true, 1.0),
        );
        panel_rt.frame(0.0);
        pill_rt.frame(0.0);

        fn apply(
            panel: &mut Runtime<PanelState>,
            pill: &mut Runtime<PillState>,
            change: ViewChange,
        ) {
            panel.update(|s, tx| pill.update(s.apply_change(change, tx)));
            assert_eq!(panel.state.status, pill.state.status);
            assert_eq!(panel.state.has_recovery(), pill.state.has_recovery);
        }

        apply(
            &mut panel_rt,
            &mut pill_rt,
            ViewChange::Listening {
                wave: None,
                words: LiveWords::default(),
                #[cfg(windows)]
                target: None,
            },
        );
        assert!(matches!(panel_rt.state.status, HudStatus::Listening { .. }));
        apply(
            &mut panel_rt,
            &mut pill_rt,
            ViewChange::Transcribing { at_limit: true },
        );
        assert!(matches!(
            panel_rt.state.status,
            HudStatus::Transcribing { .. }
        ));
        assert!(panel_rt.state.has_recovery());

        apply(
            &mut panel_rt,
            &mut pill_rt,
            ViewChange::Success {
                transcription_ms: 85,
                notice: None,
            },
        );
        panel_rt.frame(0.0);
        pill_rt.frame(0.0);
        assert!(matches!(panel_rt.state.status, HudStatus::Success { .. }));
        assert!(panel_rt.wake_deadline().is_some());
        assert!(pill_rt.wake_deadline().is_some());

        #[cfg(any(windows, target_os = "macos"))]
        {
            apply(
                &mut panel_rt,
                &mut pill_rt,
                ViewChange::PostDelivery {
                    clipboard_failed: true,
                },
            );
            assert!(panel_rt.state.has_recovery());
        }
        apply(
            &mut panel_rt,
            &mut pill_rt,
            ViewChange::TakeError("The recording stopped too early.".into()),
        );
        assert!(matches!(panel_rt.state.status, HudStatus::Error { .. }));
        assert!(panel_rt.state.has_recovery());

        apply(&mut panel_rt, &mut pill_rt, ViewChange::MicrophoneReady);
        assert_eq!(panel_rt.state.status, HudStatus::Idle);
        assert!(!panel_rt.state.has_recovery());

        // Drain emitted SyncTray updates and confirm the final one reflects Idle.
        let mut last = None;
        while let Ok(cmd) = rx.try_recv() {
            last = Some(cmd);
        }
        assert!(matches!(
            last,
            Some(CoordEvent::SyncTray {
                status: HudStatus::Idle,
                ..
            })
        ));
    }
}
