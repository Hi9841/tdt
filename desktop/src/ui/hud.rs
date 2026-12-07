use crate::audio::{LiveWave, VIS_BARS};
use crate::config::{AppConfig, AppStats, Settings};
use crate::dictation::ViewChange;
use crate::hotkey;
use crate::paste::PasteInjector;
use crate::ui::controls;
use crate::ui::preview::{self, Spec as PreviewSpec};
use crate::ui::text::{clip_text, first_sentence, format_latency_ms, format_time_saved};
use crate::ui::theme::{
    self, bg, chip, danger, edge, muted, pad, r_chip, r_section, r_window, rest_bg, rest_edge,
    soft, text, well, GAP_SECTION, GAP_TIGHT, MUTED, TAB_FADE_MS, TEXT, TYPE_DESC, TYPE_LABEL,
    TYPE_META, TYPE_TITLE,
};
use crate::ui::window_util::{client_animations_enabled, set_pill_hit_rect, set_window_mode};
use crate::update::{self, CheckKind, UpdatePhase};
use ely_gpui_component::buttons::{ButtonVariant, IconButton, SegmentedControl};
use ely_gpui_component::feedback::{Alert, InlineMessage};
use ely_gpui_component::forms::Switch;
use ely_gpui_component::layout::ScrollArea;
use ely_gpui_component::primitives::{FocusScope, Icon, IconName, Severity};
use ely_gpui_component::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::prelude::FluentBuilder;
use gpui::*;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use voice_stt_desktop::stt::{
    models, DownloadPhase, EngineSlot, ErrorKind, SttEngine, TakeError, CATALOG,
};

/// Compact actions leave seven pixels above and below inside the overlay.
const SETTINGS_SURFACE_HEIGHT: f32 = 28.0;
const WAVE_BARS: usize = VIS_BARS;
/// Width of the Settings scrollbar lane, taken from the panel padding.
const SCROLL_GUTTER: f32 = 8.0;
const HISTORY_ROW_PADDING: f32 = 10.0;
const HISTORY_ROW_BORDER: f32 = 1.0;
const HISTORY_INSET: f32 = HISTORY_ROW_PADDING + HISTORY_ROW_BORDER;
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
const MESSAGE_H: f32 = 41.0;
const MESSAGE_PAD: f32 = 18.0;
const MESSAGE_TEXT: f32 = 13.5;
const MESSAGE_MAX_W: f32 = 360.0;
const SNIPPET_MAX_W: f32 = 170.0;
const ERROR_MAX_W: f32 = 230.0;
const SNIPPET_CHARS: usize = 80;
const PILL_GAP: f32 = 10.0;
const CHIP_PAD: f32 = 9.0;
const HIT_PAD: f32 = 6.0;
const TIP_H: f32 = 30.0;
const TIP_GAP: f32 = 6.0;
const PILL_MOTION_MS: u64 = 240;
/// The pill grows into the panel, and shrinks back faster than it grew.
const PANEL_IN_MS: u64 = 260;
const PANEL_OUT_MS: u64 = 180;

/// The pill's size moves from `from` to `to` with a small overshoot.
#[derive(Debug, Clone, Copy)]
struct PillMotion {
    from: (f32, f32),
    to: (f32, f32),
    started: Instant,
}

impl PillMotion {
    fn new() -> Self {
        Self {
            from: REST,
            to: REST,
            started: Instant::now(),
        }
    }

    fn progress(&self) -> f32 {
        if !client_animations_enabled() {
            return 1.0;
        }
        (self.started.elapsed().as_secs_f32() * 1000.0 / PILL_MOTION_MS as f32).min(1.0)
    }

    fn current(&self) -> (f32, f32) {
        let eased = ease_pop(self.progress());
        (
            self.from.0 + (self.to.0 - self.from.0) * eased,
            self.from.1 + (self.to.1 - self.from.1) * eased,
        )
    }

    /// Size for this frame, and whether the motion still runs.
    fn sample(&mut self, target: (f32, f32)) -> ((f32, f32), bool) {
        if target != self.to {
            self.from = self.current();
            self.to = target;
            self.started = Instant::now();
        }
        (self.current(), self.progress() < 1.0)
    }

    /// Room the pill can take while it moves, overshoot included.
    fn span(&self) -> (f32, f32) {
        if self.progress() >= 1.0 {
            return self.to;
        }
        (
            self.from.0.max(self.to.0) * 1.08 + 2.0,
            self.from.1.max(self.to.1) * 1.08 + 2.0,
        )
    }
}

/// Ease out with a small overshoot, so the pill pops open.
fn ease_pop(t: f32) -> f32 {
    let c1 = 1.1;
    let c3 = c1 + 1.0;
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + c3 * u * u * u + c1 * u * u
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PillAction {
    Start,
    Stop,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PillKind {
    Label,
    Snippet(f32),
    Meta,
    Chip,
}

/// One run of words in the message pill.
struct PillPart {
    text: SharedString,
    color: Hsla,
    kind: PillKind,
}

impl PillPart {
    fn label(text: impl Into<SharedString>, color: Hsla) -> Self {
        Self {
            text: text.into(),
            color,
            kind: PillKind::Label,
        }
    }

    fn snippet(text: &str, color: Hsla, max_width: f32) -> Self {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            text: clip_text(&line, SNIPPET_CHARS).into(),
            color,
            kind: PillKind::Snippet(max_width),
        }
    }

    fn meta(text: String) -> Self {
        Self {
            text: text.into(),
            color: soft(),
            kind: PillKind::Meta,
        }
    }

    fn chip(words: &'static str) -> Self {
        Self {
            text: words.into(),
            color: text(),
            kind: PillKind::Chip,
        }
    }

    fn font(&self, family: &SharedString) -> (Font, f32) {
        match self.kind {
            PillKind::Meta => (font("Consolas"), 12.0),
            PillKind::Chip => (
                Font {
                    weight: FontWeight::MEDIUM,
                    ..font(family.clone())
                },
                12.0,
            ),
            PillKind::Label => (
                Font {
                    weight: FontWeight::MEDIUM,
                    ..font(family.clone())
                },
                MESSAGE_TEXT,
            ),
            PillKind::Snippet(_) => (font(family.clone()), MESSAGE_TEXT),
        }
    }

    fn width(&self, window: &Window, family: &SharedString) -> f32 {
        let (font, size) = self.font(family);
        let run = TextRun {
            len: self.text.len(),
            font,
            color: self.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(self.text.clone(), px(size), &[run], None);
        let width = (shaped.width / px(1.0)).ceil();
        match self.kind {
            PillKind::Snippet(max) => width.min(max),
            PillKind::Chip => width + 2.0 * CHIP_PAD,
            _ => width,
        }
    }

    fn render(self, window: &Window, family: &SharedString) -> AnyElement {
        let width = self.width(window, family);
        let (font, size) = self.font(family);
        let part = div()
            .flex_none()
            .w(px(width))
            .text_size(px(size))
            .line_height(px(20.0))
            .font_family(font.family)
            .font_weight(font.weight)
            .text_color(self.color)
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis();
        match self.kind {
            PillKind::Chip => part
                .flex()
                .items_center()
                .justify_center()
                .h(px(22.0))
                .rounded_full()
                .bg(chip())
                .child(self.text)
                .into_any_element(),
            _ => part.child(self.text).into_any_element(),
        }
    }
}

/// The app's orb logo, shown in the live pill. Decoded once and shared, so
/// GPUI keeps one texture for it.
fn orb_image() -> Arc<Image> {
    static ORB: std::sync::OnceLock<Arc<Image>> = std::sync::OnceLock::new();
    ORB.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../assets/orb.png").to_vec(),
        ))
    })
    .clone()
}

/// Fold the recorder's bars into the few the live pill shows.
fn live_peaks(peaks: &[f32; WAVE_BARS]) -> [f32; LIVE_BARS] {
    let mut out = [0.0; LIVE_BARS];
    for (index, slot) in out.iter_mut().enumerate() {
        let start = index * WAVE_BARS / LIVE_BARS;
        let end = ((index + 1) * WAVE_BARS / LIVE_BARS).max(start + 1);
        *slot = peaks[start..end]
            .iter()
            .copied()
            .fold(0.0, f32::max)
            .clamp(0.0, 1.0);
    }
    out
}

/// The pill grows into the panel. A black shell widens first and then rises
/// (height trails width), staying a pill until it is tall, and the content
/// fades in at the end. Closing runs the same path back: the content goes
/// first, then the shell flattens into the pill.
fn morph(panel: AnyElement, open: f32, viewport: Size<Pixels>) -> AnyElement {
    let lerp = |from: f32, to: f32, at: f32| from + (to - from) * at;
    let (width, height) = (viewport.width / px(1.0), viewport.height / px(1.0));
    let shell_h = lerp(REST.1, height, open * open);
    let content = ((open - 0.8) / 0.2).clamp(0.0, 1.0);
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_end()
        .pb(px(lerp(HIT_PAD, 0.0, open)))
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .w(px(lerp(REST.0, width, open)))
                .h(px(shell_h))
                .rounded(px((shell_h / 2.0).min(theme::R_WINDOW)))
                .bg(bg())
                .border_1()
                .border_color(edge())
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .w(px(width))
                        .h(px(height))
                        .opacity(content)
                        .child(panel),
                ),
        )
        .into_any_element()
}

/// Three dots that pulse in turn while the words are worked out.
fn finishing_dots() -> AnyElement {
    let dots = (0..3usize).map(|index| {
        let dot = div().flex_none().size(px(3.0)).rounded_full().bg(text());
        if client_animations_enabled() {
            dot.with_animation(
                ("finishing_dot", index),
                Animation::new(Duration::from_millis(900)).repeat(),
                move |dot, progress| {
                    let phase = (progress - index as f32 * 0.18).rem_euclid(1.0);
                    dot.opacity(0.3 + 0.7 * (phase * std::f32::consts::PI).sin())
                },
            )
            .into_any_element()
        } else {
            dot.opacity(0.7).into_any_element()
        }
    });
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .children(dots)
        .into_any_element()
}

/// The text of the "Action needed" box of the panel, and what it is about.
#[derive(Clone)]
struct Recovery {
    message: String,
    kind: ErrorKind,
}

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
        recorded_for: Duration,
    },
    Success {
        text: String,
        auto_pasted: bool,
        latency_ms: u64,
        finished_at: Instant,
    },
    Error {
        message: String,
        occurred_at: Instant,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowViewMode {
    Bubble,
    StatsAndSettings,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingsTab {
    Stats,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PanelMotion {
    Opening { started_at: Instant },
    Closing { started_at: Instant },
}

impl PanelMotion {
    /// How open the panel is now (0 is the resting pill, 1 the full panel),
    /// and whether it still moves.
    fn openness(&self) -> (f32, bool) {
        let (started_at, ms, opening) = match *self {
            Self::Opening { started_at } => (started_at, PANEL_IN_MS, true),
            Self::Closing { started_at } => (started_at, PANEL_OUT_MS, false),
        };
        let t = (started_at.elapsed().as_secs_f32() * 1000.0 / ms as f32).min(1.0);
        // Cubic, not quint: a gentler start spreads the motion over more
        // frames, so a 143 Hz display shows small even steps, not jumps.
        let eased = 1.0 - (1.0 - t).powi(3);
        (if opening { eased } else { 1.0 - eased }, t < 1.0)
    }
}

/// The model that the model-change previews switch to.
const PREVIEW_OTHER_MODEL: &str = models::UNIFIED_ID;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModelLoad {
    seq: u64,
    id: String,
    use_gpu: bool,
}

struct PreparedModel {
    seq: u64,
    id: String,
    use_gpu: bool,
    gpu_adapter: Option<String>,
    engine: Arc<SttEngine>,
}

struct ModelLoadError {
    seq: u64,
    use_gpu: bool,
    message: String,
}

pub struct HudView {
    status: HudStatus,
    settings: Settings,
    autostart_enabled: bool,
    /// A failed startup change or settings save, shown under the settings.
    settings_error: Option<String>,
    hotkey: hotkey::HotkeyBinding,
    #[cfg(target_os = "linux")]
    desktop_shortcut: hotkey::ShortcutStatus,
    wave_peaks: [f32; WAVE_BARS],
    /// The open microphone while listening. The wave reads it on each frame.
    wave_source: Option<LiveWave>,
    mode: WindowViewMode,
    active_tab: SettingsTab,
    stats: AppStats,
    /// Timestamp of the history row showing "Copied" feedback. Keyed by the
    /// row's timestamp, not its index, so a new transcript landing mid-view
    /// cannot move the checkmark to the wrong row.
    copied_key: Option<String>,
    expanded_history_key: Option<String>,
    copied_at: Option<Instant>,
    injector: Arc<PasteInjector>,
    selected_model: String,
    stt_engine: EngineSlot,
    panel_motion: Option<PanelMotion>,
    update: Arc<Mutex<UpdatePhase>>,
    last_update: UpdatePhase,
    model_phase: Arc<Mutex<DownloadPhase>>,
    model_error: Option<String>,
    /// Why the dictionary file could not be opened, shown under the Dictionary row.
    dictionary_error: Option<String>,
    hotkey_capturing: bool,
    #[cfg(target_os = "macos")]
    hotkey_error: Option<String>,
    pill_hovered: bool,
    pill_motion: PillMotion,
    /// A click on the resting pill asks the main loop to start a take.
    click_dictation: bool,
    stop_requested: bool,
    retry_microphone: bool,
    /// The "Action needed" box of the panel.
    recovery: Option<Recovery>,
    clear_history_pending: bool,
    active_model: Option<String>,
    installed_models: Vec<String>,
    model_loading: Option<ModelLoad>,
    model_load_seq: u64,
    live_load_seq: Arc<AtomicU64>,
    selected_use_gpu: bool,
    active_use_gpu: bool,
    gpu_adapter: Option<String>,
    /// Thousandths of the model load in progress, written by the load thread.
    model_progress: Arc<AtomicU32>,
    /// The value of `model_progress` that the last frame drew.
    model_progress_drawn: u32,
    /// The model that the last load made active, for the "ready" note.
    model_ready_note: Option<&'static str>,
    prepared_model: Option<PreparedModel>,
    model_ready_tx: crossbeam_channel::Sender<Result<PreparedModel, ModelLoadError>>,
    model_ready_rx: crossbeam_channel::Receiver<Result<PreparedModel, ModelLoadError>>,
    preview_ready: Option<bool>,
    /// The preview captures (`ui::preview`): a frozen clock (`age`), and
    /// no side effects outside the view.
    preview: bool,
    root_focus: FocusHandle,
    panel_focus: FocusHandle,
    panel_needs_focus: bool,
}

impl HudView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hotkey: hotkey::HotkeyBinding,
        stt_engine: EngineSlot,
        settings: Settings,
        update: Arc<Mutex<UpdatePhase>>,
        open_panel: bool,
        is_preview: bool,
        injector: Arc<PasteInjector>,
        cx: &mut Context<Self>,
    ) -> Self {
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
        let installed_models = CATALOG
            .iter()
            .filter(|model| models::find_dir(model, config.model_dir.as_deref()).is_some())
            .map(|model| model.id.to_string())
            .collect();
        let (model_ready_tx, model_ready_rx) = crossbeam_channel::unbounded();
        let mut view = Self {
            status: HudStatus::Idle,
            settings,
            autostart_enabled: crate::autostart::is_enabled(),
            settings_error: None,
            hotkey,
            #[cfg(target_os = "linux")]
            desktop_shortcut: if is_preview {
                hotkey::ShortcutStatus::Ready
            } else {
                hotkey::ShortcutStatus::Checking
            },
            wave_peaks: [0.0; WAVE_BARS],
            wave_source: None,
            mode: if open_panel {
                WindowViewMode::StatsAndSettings
            } else {
                WindowViewMode::Bubble
            },
            active_tab: SettingsTab::Stats,
            stats: if is_preview {
                AppStats::default()
            } else {
                AppStats::load()
            },
            copied_key: None,
            expanded_history_key: None,
            copied_at: None,
            pill_hovered: false,
            pill_motion: PillMotion::new(),
            click_dictation: false,
            injector,
            selected_model,
            stt_engine,
            panel_motion: None,
            update,
            last_update: UpdatePhase::Idle,
            model_phase: Arc::new(Mutex::new(DownloadPhase::Idle)),
            model_error: None,
            dictionary_error: None,
            hotkey_capturing: false,
            #[cfg(target_os = "macos")]
            hotkey_error: None,
            stop_requested: false,
            retry_microphone: false,
            recovery: None,
            clear_history_pending: false,
            active_model,
            installed_models,
            model_loading: None,
            model_load_seq: 0,
            live_load_seq: Arc::new(AtomicU64::new(0)),
            selected_use_gpu,
            active_use_gpu,
            gpu_adapter,
            model_progress: Arc::new(AtomicU32::new(0)),
            model_progress_drawn: 0,
            model_ready_note: None,
            prepared_model: None,
            model_ready_tx,
            model_ready_rx,
            preview_ready: None,
            preview: is_preview,
            root_focus: cx.focus_handle(),
            panel_focus: cx.focus_handle().tab_stop(false),
            panel_needs_focus: open_panel,
        };
        view.apply_preview_state();
        view
    }

    fn apply_preview_state(&mut self) {
        let Some(spec) = preview::parse() else {
            return;
        };
        let is_panel = preview::wants_panel();
        if is_panel {
            self.mode = WindowViewMode::StatsAndSettings;
        } else {
            self.mode = WindowViewMode::Bubble;
        }

        self.autostart_enabled = false;
        self.settings_error = None;

        self.selected_model = models::DEFAULT_MODEL_ID.into();
        self.hotkey_capturing = false;
        *self.model_phase.lock() = DownloadPhase::Idle;
        self.model_error = None;
        self.copied_key = None;
        self.expanded_history_key = None;
        self.copied_at = None;
        self.wave_peaks = [0.0; WAVE_BARS];
        self.status = HudStatus::Idle;
        self.preview_ready = Some(true);
        self.active_model = Some(models::DEFAULT_MODEL_ID.into());
        self.model_loading = None;
        self.prepared_model = None;
        self.selected_use_gpu = false;
        self.active_use_gpu = false;
        self.gpu_adapter = None;
        self.installed_models = vec![models::DEFAULT_MODEL_ID.into()];
        self.active_tab = if is_panel {
            SettingsTab::Settings
        } else {
            SettingsTab::Stats
        };
        self.stats = AppStats::default();

        match spec {
            PreviewSpec::BubbleIdle => {}
            PreviewSpec::BubbleHover => self.pill_hovered = true,
            PreviewSpec::BubbleListening { loud } => {
                self.status = HudStatus::Listening {
                    started_at: Instant::now() - Duration::from_secs(12),
                };
                self.wave_peaks = preview_wave(loud);
            }
            PreviewSpec::BubbleTranscribing => {
                self.status = HudStatus::Transcribing {
                    recorded_for: Duration::from_secs(8),
                };
                self.wave_peaks = [0.08; WAVE_BARS];
            }
            PreviewSpec::BubbleSuccess { pasted } => {
                self.status = HudStatus::Success {
                    text: "Restart the Kubernetes pod, then check the PostgreSQL logs.".into(),
                    auto_pasted: pasted,
                    // Measured: Parakeet Redux takes 27 ms for this sentence (5 s of speech).
                    latency_ms: 27,
                    finished_at: Instant::now(),
                };
            }
            PreviewSpec::BubbleError => {
                self.status = HudStatus::Error {
                    message: "Microphone was disconnected".into(),
                    occurred_at: Instant::now(),
                };
            }
            PreviewSpec::BubbleSetup | PreviewSpec::PanelSetup => {
                self.preview_ready = Some(false);
                self.active_model = None;
                self.installed_models.clear();
            }
            PreviewSpec::BubbleNoSpeech => {
                self.show_no_speech();
                self.recovery = Some(Recovery {
                    message: NO_SPEECH.into(),
                    kind: ErrorKind::Microphone,
                });
            }
            PreviewSpec::BubbleCopyFailed => self.set_error("Could not copy text. Open History to copy the saved transcript.".into(), ErrorKind::Other),
            PreviewSpec::BubblePasteFallback => {
                self.status = HudStatus::Success {
                    text: "This transcript is ready to paste.".into(),
                    auto_pasted: false,
                    latency_ms: 240,
                    finished_at: Instant::now(),
                };
                self.recovery = Some(Recovery { message: "Copied. Could not insert all text. Check the destination before pasting with Ctrl+V.".into(), kind: ErrorKind::Other });
            }
            PreviewSpec::BubbleLimit => {
                self.status = HudStatus::Listening {
                    started_at: Instant::now() - Duration::from_secs(115),
                };
                self.wave_peaks = preview_wave(true);
            }
            PreviewSpec::PanelModelFailed => {
                self.selected_model = models::DEFAULT.id.to_string();
                *self.model_phase.lock() = DownloadPhase::Failed { id: self.selected_model.clone(), message: format!("Download failed. Check your connection and try again. {} is still active.", models::DEFAULT.label) };
            }
            PreviewSpec::PanelModelLoading => {
                self.installed_models.push(PREVIEW_OTHER_MODEL.into());
                self.selected_model = PREVIEW_OTHER_MODEL.into();
                self.model_loading = Some(ModelLoad {
                    seq: self.model_load_seq,
                    id: PREVIEW_OTHER_MODEL.into(),
                    use_gpu: self.selected_use_gpu,
                });
                self.model_progress.store(450, Ordering::Relaxed);
            }
            PreviewSpec::PanelModelReady => {
                self.installed_models.push(PREVIEW_OTHER_MODEL.into());
                self.selected_model = PREVIEW_OTHER_MODEL.into();
                self.active_model = Some(PREVIEW_OTHER_MODEL.into());
                self.model_ready_note = Some(models::resolve(PREVIEW_OTHER_MODEL).label);
            }
            PreviewSpec::PanelRecovery => self.set_error("Microphone disconnected. Connect a microphone, check Windows microphone access, then choose Retry microphone.".into(), ErrorKind::Microphone),
            PreviewSpec::PanelClearHistory => {
                self.active_tab = SettingsTab::Stats;
                self.stats = preview::fixture_stats(3);
                self.clear_history_pending = true;
            }
            PreviewSpec::PanelStatsEmpty => {
                self.active_tab = SettingsTab::Stats;
            }
            PreviewSpec::PanelStatsHistory => {
                self.active_tab = SettingsTab::Stats;
                self.stats = preview::fixture_stats(3);
            }
            PreviewSpec::PanelStatsOverflow => {
                self.active_tab = SettingsTab::Stats;
                self.stats = preview::fixture_stats(8);
            }
            PreviewSpec::PanelStatsExpanded => {
                self.active_tab = SettingsTab::Stats;
                self.stats = preview::fixture_stats(3);
                self.expanded_history_key = self
                    .stats
                    .history
                    .first()
                    .map(|item| item.timestamp.clone());
            }
            PreviewSpec::PanelStatsCopied => {
                self.active_tab = SettingsTab::Stats;
                self.stats = preview::fixture_stats(3);
                self.copied_key = self
                    .stats
                    .history
                    .first()
                    .map(|item| item.timestamp.clone());
                self.copied_at = Some(Instant::now());
            }
            PreviewSpec::PanelSettingsDefaults => {}
            PreviewSpec::PanelSettingsAutoPasteOff => {
                let _ = self.settings.update(|config| config.auto_paste = false);
            }
            PreviewSpec::PanelSettingsStartupOn => {
                self.autostart_enabled = true;
            }
            PreviewSpec::PanelSettingsStartupError => {
                self.settings_error = Some(
                    "Could not change startup. Check Windows startup permissions and try again."
                        .into(),
                );
            }
            PreviewSpec::PanelSettingsHotkeyCapture => {
                self.hotkey_capturing = true;
            }
            PreviewSpec::PanelSettingsUpdateChecking
            | PreviewSpec::PanelSettingsUpdateUpToDate
            | PreviewSpec::PanelSettingsUpdateAvailable
            | PreviewSpec::PanelSettingsUpdateDownloading
            | PreviewSpec::PanelSettingsUpdateInstalling
            | PreviewSpec::PanelSettingsUpdateFailed => {}
        }

        if let Some(phase) = preview::update_phase(&spec) {
            *self.update.lock() = phase;
        }
    }

    #[cfg(target_os = "macos")]
    pub fn set_hotkey_error(&mut self, error: Option<String>) {
        self.hotkey_error = error;
    }

    pub fn toggle_hotkey_capture(&mut self) {
        // With no hook (the preview captures), a capture changes nothing.
        if self.hotkey_capturing {
            self.hotkey_capturing = false;
            hotkey::end_capture();
        } else {
            self.hotkey_capturing = true;
            hotkey::begin_capture();
        }
    }

    /// Opening the panel also asks for an automatic check, so a new
    /// version shows up where the user looks for it.
    pub fn check_for_update(&self, kind: CheckKind) {
        if self.preview {
            return;
        }
        let auto_checks = self.settings.get(|config| config.check_updates);
        update::check(&self.update, kind, auto_checks);
    }

    #[cfg(not(target_os = "macos"))]
    fn install_update(&self) {
        if self.preview {
            return;
        }
        update::install(&self.update);
    }

    pub fn close_stats_settings(&mut self, cx: &mut Context<Self>) {
        // Already closing: the focus loss that follows a close must not
        // restart the morph.
        if matches!(self.panel_motion, Some(PanelMotion::Closing { .. }))
            || (self.mode != WindowViewMode::StatsAndSettings
                && !matches!(self.panel_motion, Some(PanelMotion::Opening { .. })))
        {
            return;
        }
        let started_at = Instant::now();
        self.clear_history_pending = false;
        self.panel_motion = Some(PanelMotion::Closing { started_at });
        if self.hotkey_capturing {
            self.hotkey_capturing = false;
            hotkey::end_capture();
        }
        // The morph shrinks the panel back into the pill; when it ends,
        // finish_panel_motion leaves panel mode.
        if !client_animations_enabled() {
            self.finish_panel_motion();
        }
        cx.notify();
    }

    /// The morph reached its end: settle into the panel or back into the pill.
    fn finish_panel_motion(&mut self) {
        if let Some(PanelMotion::Closing { .. }) = self.panel_motion {
            self.mode = WindowViewMode::Bubble;
            set_window_mode(false);
        }
        self.panel_motion = None;
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        // Already open or opening: a second click (or a double click on the
        // tray icon) must not restart the morph.
        if self.mode == WindowViewMode::StatsAndSettings
            && !matches!(self.panel_motion, Some(PanelMotion::Closing { .. }))
        {
            return;
        }
        self.mode = WindowViewMode::StatsAndSettings;
        self.pill_hovered = false;
        if !self.preview {
            self.stats = AppStats::load();
        }
        self.active_tab = SettingsTab::Settings;
        self.panel_needs_focus = true;
        self.check_for_update(CheckKind::Automatic);
        let started_at = Instant::now();
        self.panel_motion = Some(PanelMotion::Opening { started_at });
        set_window_mode(true);
        if !client_animations_enabled() {
            self.finish_panel_motion();
        }
        cx.notify();
    }

    fn copy_history(&mut self, key: &str, text: &str) {
        if !self.preview {
            if let Err(error) = self.injector.copy_to_clipboard(text) {
                self.set_error(
                    format!("Could not copy text. Try Copy again. {error}"),
                    ErrorKind::Other,
                );
                return;
            }
        }
        self.copied_key = Some(key.to_string());
        self.copied_at = Some(Instant::now());
    }

    /// True when nothing on the pill or the panel changes with time. The UI
    /// loop then runs at its slow tick.
    pub fn at_rest(&self) -> bool {
        matches!(self.status, HudStatus::Idle | HudStatus::Error { .. })
            && self.mode == WindowViewMode::Bubble
            && self.panel_motion.is_none()
            && self.copied_at.is_none()
            && self.model_loading.is_none()
    }

    /// Whether the model load moved since the last frame, so the bar needs one.
    pub fn model_load_moved(&mut self) -> bool {
        if self.model_loading.is_none() {
            return false;
        }
        let now = self.model_progress.load(Ordering::Relaxed);
        let moved = now != self.model_progress_drawn;
        self.model_progress_drawn = now;
        moved
    }

    fn model_busy(&self) -> bool {
        matches!(
            self.status,
            HudStatus::Listening { .. } | HudStatus::Transcribing { .. }
        )
    }

    fn next_load_seq(&mut self) -> u64 {
        self.model_load_seq = self.model_load_seq.wrapping_add(1);
        self.live_load_seq
            .store(self.model_load_seq, Ordering::Relaxed);
        self.model_load_seq
    }

    pub fn take_ready_model(&mut self) -> bool {
        let mut changed = false;
        while let Ok(result) = self.model_ready_rx.try_recv() {
            match result {
                Ok(model) => {
                    if model.seq == self.model_load_seq {
                        self.model_loading = None;
                        self.prepared_model = Some(model);
                        changed = true;
                    } else {
                        std::thread::spawn(move || {
                            drop(model);
                            trit::release_memory();
                        });
                    }
                }
                Err(error) => {
                    if error.seq == self.model_load_seq {
                        self.model_loading = None;
                        if error.use_gpu != self.active_use_gpu {
                            self.selected_use_gpu = self.active_use_gpu;
                        } else if !self.stt_engine.is_some() {
                            self.selected_use_gpu = false;
                        }
                        self.model_error = Some(error.message);
                        changed = true;
                    }
                }
            }
        }
        if self.model_loading.is_none() {
            if let Some(engine) = self.stt_engine.get() {
                let live_gpu = engine.device() == trit::Device::Gpu;
                let live_adapter = engine.gpu_adapter();
                if self.active_use_gpu != live_gpu {
                    self.active_use_gpu = live_gpu;
                    self.selected_use_gpu = live_gpu;
                    self.gpu_adapter = live_adapter;
                    changed = true;
                } else if self.gpu_adapter != live_adapter {
                    self.gpu_adapter = live_adapter;
                    changed = true;
                }
            }
        }
        if self.model_busy() {
            return changed;
        }
        let matches_selection = self.prepared_model.as_ref().is_some_and(|model| {
            model.seq == self.model_load_seq
                && model.id == self.selected_model
                && model.use_gpu == self.selected_use_gpu
        });
        if matches_selection {
            if let Some(model) = self.prepared_model.take() {
                match self.settings.update(|config| {
                    config.model_id = model.id.clone();
                    config.use_gpu = model.use_gpu;
                }) {
                    Ok(()) => {
                        let old = self.stt_engine.swap(Some(model.engine));
                        // The previous engine is gone now: give its buffers (CPU or GPU) back.
                        std::thread::spawn(move || {
                            drop(old);
                            trit::release_memory();
                        });
                        let model_changed = self.active_model.as_deref() != Some(model.id.as_str());
                        self.model_ready_note =
                            model_changed.then(|| models::resolve(&model.id).label);
                        self.active_model = Some(model.id);
                        self.active_use_gpu = model.use_gpu;
                        self.selected_use_gpu = model.use_gpu;
                        self.gpu_adapter = model.gpu_adapter;
                        self.model_error = None;
                        self.recovery = None;
                        if matches!(
                            self.status,
                            HudStatus::Error { .. } | HudStatus::NoSpeech { .. }
                        ) {
                            self.status = HudStatus::Idle;
                        }
                        changed = true;
                    }
                    Err(error) => {
                        self.selected_use_gpu = self.active_use_gpu;
                        self.model_error = Some(format!(
                            "Could not save the model choice. Try again. {error}"
                        ));
                        std::thread::spawn(move || {
                            drop(model);
                            trit::release_memory();
                        });
                        changed = true;
                    }
                }
            }
        } else if let Some(stale) = self.prepared_model.take() {
            std::thread::spawn(move || {
                drop(stale);
                trit::release_memory();
            });
        }
        if self.model_loading.is_some() {
            return changed;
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
            let use_gpu = self.selected_use_gpu;
            self.install_engine(&id, use_gpu);
        }
        true
    }

    fn set_use_gpu(&mut self, on: bool) {
        if self.model_busy() {
            self.model_error =
                Some("Wait until transcription finishes, then switch between CPU and GPU.".into());
            return;
        }
        if self.selected_use_gpu == on && self.model_loading.is_none() {
            return;
        }
        self.selected_use_gpu = on;
        self.model_ready_note = None;

        if self.preview {
            self.next_load_seq();
            self.model_loading = None;
            self.prepared_model = None;
            self.active_use_gpu = on;
            self.gpu_adapter = on.then(|| "NVIDIA GeForce RTX 4090, Dx12, f16".to_string());
            self.save_setting(|config| config.use_gpu = on);
            self.model_error = None;
            return;
        }

        let spec = models::resolve(&self.selected_model);
        let installed = models::find_dir(spec, self.model_dir().as_deref()).is_some();
        if !installed {
            self.next_load_seq();
            self.model_loading = None;
            self.prepared_model = None;
            if let Err(error) = self.settings.update(|config| config.use_gpu = on) {
                voice_stt_desktop::log::note(&format!("Could not save GPU preference: {error}"));
                self.selected_use_gpu = self.settings.get(|config| config.use_gpu);
                self.model_error = Some(format!("Could not save GPU setting. Try again. {error}"));
            } else {
                self.model_error = None;
            }
            return;
        }

        if self.active_model.as_deref() == Some(spec.id)
            && self.active_use_gpu == on
            && self.stt_engine.is_some()
        {
            self.next_load_seq();
            self.model_loading = None;
            self.prepared_model = None;
            if let Err(error) = self.settings.update(|config| config.use_gpu = on) {
                voice_stt_desktop::log::note(&format!("Could not save GPU preference: {error}"));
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
            self.next_load_seq();
            self.model_loading = None;
            self.active_model = Some(id.into());
            self.active_use_gpu = use_gpu;
            self.selected_use_gpu = use_gpu;
            self.gpu_adapter = use_gpu.then(|| "NVIDIA GeForce RTX 4090, Dx12, f16".to_string());
            self.preview_ready = Some(true);
            return;
        }
        let spec = models::resolve(id);
        let Some(dir) = models::find_dir(spec, self.model_dir().as_deref()) else {
            self.model_error = Some("Download this model before using it.".into());
            return;
        };
        let seq = self.next_load_seq();
        let switching_device_only = self.active_model.as_deref() == Some(spec.id);
        self.model_loading = Some(ModelLoad {
            seq,
            id: spec.id.into(),
            use_gpu,
        });
        self.prepared_model = None;
        self.model_error = None;
        self.model_ready_note = None;
        let progress = Arc::new(AtomicU32::new(0));
        self.model_progress = Arc::clone(&progress);
        self.model_progress_drawn = 0;

        let tx = self.model_ready_tx.clone();
        let live_seq = Arc::clone(&self.live_load_seq);
        let device = if use_gpu {
            trit::Device::Gpu
        } else {
            trit::Device::Cpu
        };
        std::thread::spawn(move || {
            if seq != live_seq.load(Ordering::Relaxed) {
                return;
            }
            let engine = SttEngine::new_with_device(&dir, spec, device);
            let progress_write = Arc::clone(&progress);
            let report: Arc<dyn Fn(f32) + Send + Sync> = Arc::new(move |fraction: f32| {
                progress_write.store((fraction * 1000.0) as u32, Ordering::Relaxed);
            });
            let result = match engine.prepare_reporting(Some(report)) {
                Ok(()) => {
                    if seq != live_seq.load(Ordering::Relaxed) {
                        drop(engine);
                        trit::release_memory();
                        return;
                    }
                    let gpu_adapter = engine.gpu_adapter();
                    Ok(PreparedModel {
                        seq,
                        id: spec.id.into(),
                        use_gpu,
                        gpu_adapter,
                        engine: Arc::new(engine),
                    })
                }
                Err(error) => {
                    if seq != live_seq.load(Ordering::Relaxed) {
                        return;
                    }
                    let message = if switching_device_only {
                        if use_gpu {
                            format!(
                                "Could not switch to GPU. Your previous CPU engine is unchanged. {error}"
                            )
                        } else {
                            format!(
                                "Could not switch to CPU. Your previous GPU engine is unchanged. {error}"
                            )
                        }
                    } else {
                        format!(
                            "Could not load {}. Your previous model is unchanged. {error}",
                            spec.label
                        )
                    };
                    Err(ModelLoadError {
                        seq,
                        use_gpu,
                        message,
                    })
                }
            };
            let _ = tx.send(result);
            hotkey::wake_loop();
        });
    }

    fn select_model(&mut self, id: &str) {
        if self.model_busy() {
            self.model_error =
                Some("Wait until transcription finishes, then switch models.".into());
            return;
        }
        let spec = models::resolve(id);
        self.selected_model = spec.id.to_string();
        self.model_ready_note = None;
        if self.active_model.as_deref() == Some(spec.id)
            && self.active_use_gpu == self.selected_use_gpu
            && self.stt_engine.is_some()
        {
            self.next_load_seq();
            self.model_loading = None;
            self.prepared_model = None;
            self.model_error = None;
            return;
        }
        if self
            .installed_models
            .iter()
            .any(|installed| installed == spec.id)
        {
            let use_gpu = self.selected_use_gpu;
            self.install_engine(spec.id, use_gpu);
        } else {
            self.next_load_seq();
            self.model_loading = None;
            self.prepared_model = None;
            self.model_error = None;
        }
    }

    fn start_model_download(&mut self) {
        if self.preview || self.model_loading.is_some() {
            return;
        }
        if let DownloadPhase::Downloading { id, .. } = &*self.model_phase.lock() {
            if id != &self.selected_model {
                self.model_error = Some("Wait for the current download to finish.".into());
            }
            return;
        }
        let spec = models::resolve(&self.selected_model);
        if models::find_dir(spec, self.model_dir().as_deref()).is_some() {
            let use_gpu = self.selected_use_gpu;
            self.install_engine(spec.id, use_gpu);
            return;
        }
        let dest = models::install_dir(spec);
        let id = spec.id.to_string();
        let phase = Arc::clone(&self.model_phase);
        *phase.lock() = DownloadPhase::Downloading {
            id: id.clone(),
            progress: models::DownloadProgress::start(spec),
        };
        std::thread::spawn(move || {
            let spec = models::resolve(&id);
            let result = models::download(spec, &dest, |progress| {
                *phase.lock() = DownloadPhase::Downloading {
                    id: spec.id.to_string(),
                    progress,
                };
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
        });
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn toggle_auto_paste(&mut self) {
        let on = !self.auto_paste();
        self.save_setting(|config| config.auto_paste = on);
    }

    fn set_remove_fillers(&mut self, on: bool) {
        self.save_setting(|config| config.remove_fillers = on);
    }

    fn set_save_takes(&mut self, on: bool) {
        self.save_setting(|config| config.save_takes = on);
    }

    fn set_auto_updates(&mut self, on: bool) {
        self.save_setting(|config| config.check_updates = on);
    }

    /// The model folder of the settings file, when it names one.
    fn model_dir(&self) -> Option<std::path::PathBuf> {
        self.settings.get(|config| config.model_dir.clone())
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn auto_paste(&self) -> bool {
        self.settings.get(|config| config.auto_paste)
    }

    fn remove_fillers(&self) -> bool {
        self.settings.get(|config| config.remove_fillers)
    }

    fn save_takes(&self) -> bool {
        self.settings.get(|config| config.save_takes)
    }

    fn auto_updates(&self) -> bool {
        self.settings.get(|config| config.check_updates)
    }

    /// Saves a change of the settings. A failed save shows an error under the
    /// settings, and the switch keeps the value that is on disk.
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
        let opened = voice_stt_desktop::stt::dictionary::ensure_user_file()
            .and_then(|path| crate::ui::window_util::open_file(&path));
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
        self.copied_key = None;
        self.copied_at = None;
    }

    /// Shows the changes of the dictation, in order.
    pub fn apply(&mut self, changes: Vec<ViewChange>, cx: &mut Context<Self>) {
        for change in changes {
            match change {
                ViewChange::Error(message, kind) => self.set_error(message, kind),
                ViewChange::NeedModel => {
                    self.set_error(
                        "Download a speech model in Settings before recording.".into(),
                        ErrorKind::Other,
                    );
                    self.open_settings(cx);
                }
                ViewChange::CloseSettings => self.close_stats_settings(cx),
                ViewChange::Listening(wave) => self.show_listening(wave),
                ViewChange::Transcribing { at_limit } => self.show_transcribing(at_limit),
                ViewChange::Success {
                    text,
                    auto_pasted,
                    latency_ms,
                    notice,
                } => self.show_success(text, auto_pasted, latency_ms, notice),
                #[cfg(any(windows, target_os = "macos"))]
                ViewChange::PostDelivery { clipboard_failed } => {
                    self.stats = AppStats::load();
                    if clipboard_failed && matches!(self.status, HudStatus::Success { .. }) {
                        self.recovery = Some(Recovery {
                            message: "TDT typed the text, but could not copy it to the clipboard."
                                .into(),
                            kind: ErrorKind::Other,
                        });
                    }
                }
                ViewChange::TakeError(error) => self.show_take_error(error),
                ViewChange::NoSpeech => self.show_no_speech(),
                ViewChange::MicrophoneReady => self.microphone_ready(),
            }
        }
    }

    /// A take started. The pill shows the live wave of `wave`.
    fn show_listening(&mut self, wave: Option<LiveWave>) {
        self.recovery = None;
        self.wave_source = wave;
        self.status = HudStatus::Listening {
            started_at: Instant::now(),
        };
    }

    /// The recording ended, and the pill waits for the text. `at_limit`: the
    /// take stopped at the take limit.
    fn show_transcribing(&mut self, at_limit: bool) {
        self.wave_peaks = [0.0; WAVE_BARS];
        self.wave_source = None;
        let recorded_for = match &self.status {
            HudStatus::Listening { started_at, .. } => started_at.elapsed(),
            _ => Duration::from_secs(0),
        };
        self.status = HudStatus::Transcribing { recorded_for };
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

    /// The text of a take is in the app or on the clipboard.
    fn show_success(
        &mut self,
        text: String,
        auto_pasted: bool,
        latency_ms: u64,
        notice: Option<(String, ErrorKind)>,
    ) {
        self.stats = AppStats::load();
        self.recovery = notice.map(|(message, kind)| Recovery { message, kind });
        self.status = HudStatus::Success {
            text,
            auto_pasted,
            latency_ms,
            finished_at: Instant::now(),
        };
    }

    /// A take ended with an error.
    fn show_take_error(&mut self, error: TakeError) {
        self.stats = AppStats::load();
        self.set_error(error.message, error.kind);
    }

    /// A take had no speech.
    fn show_no_speech(&mut self) {
        self.status = HudStatus::NoSpeech {
            since: Instant::now(),
        };
        self.recovery = Some(Recovery {
            message: NO_SPEECH.into(),
            kind: ErrorKind::Other,
        });
    }

    /// The microphone opened again after a failure.
    fn microphone_ready(&mut self) {
        self.status = HudStatus::Idle;
        self.recovery = None;
    }

    /// The hook captured a new shortcut. `saved` is the result of the save of
    /// the settings.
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
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn shortcut_capture_cancelled(&mut self) {
        self.hotkey_capturing = false;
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
    }

    #[cfg(target_os = "linux")]
    fn desktop_shortcut_row(&self, cx: &mut Context<Self>) -> AnyElement {
        use hotkey::{ShortcutRequest, ShortcutStatus};
        if let ShortcutStatus::Gnome { binding, .. } = &self.desktop_shortcut {
            let capturing = self.hotkey_capturing;
            let subtitle = if capturing {
                "Press keys. Esc cancels.".to_string()
            } else if binding.is_some() {
                "Tap to start and stop.".to_string()
            } else {
                "No shortcut set. Click Set shortcut, then press keys.".to_string()
            };
            let controls = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .when(capturing, |row| {
                    row.child(
                        div()
                            .text_size(px(TYPE_META))
                            .text_color(text())
                            .child("Press keys"),
                    )
                })
                .when(!capturing, |row| {
                    row.when_some(binding.clone(), |row, shortcut| {
                        row.child(controls::keycap_row(shortcut.key_labels()))
                    })
                })
                .child(
                    controls::secondary_button(
                        "hotkey_bind_btn",
                        if capturing {
                            "Cancel"
                        } else if binding.is_some() {
                            "Change"
                        } else {
                            "Set shortcut"
                        },
                    )
                    .disabled(self.preview)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_hotkey_capture();
                        window.focus(&this.panel_focus, cx);
                        cx.notify();
                    })),
                )
                .when(!capturing && binding.is_some(), |row| {
                    row.child(
                        controls::secondary_button("disable_linux_shortcut", "Turn off")
                            .disabled(self.preview)
                            .on_click(|_, _, _| {
                                hotkey::request_shortcut(ShortcutRequest::DisableGnome);
                            }),
                    )
                });
            return controls::line_row("Shortcut", subtitle, controls.into_any_element())
                .on_click(
                    "hotkey_row",
                    cx.listener(|this, _, window, cx| {
                        if !this.preview {
                            this.toggle_hotkey_capture();
                            window.focus(&this.panel_focus, cx);
                            cx.notify();
                        }
                    }),
                )
                .into_any_element();
        }
        let (subtitle, button) = match &self.desktop_shortcut {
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
                    (Some(label), true) => {
                        format!("{label}. Tap to toggle. Hold to talk.")
                    }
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
            ShortcutStatus::Unavailable => {
                ("The desktop shortcut dialog is unavailable.".into(), None)
            }
        };
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .when_some(button, |row, (label, request)| {
                row.child(
                    controls::secondary_button("linux_shortcut", label)
                        .disabled(self.preview)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if hotkey::request_shortcut(request.clone())
                                && matches!(request, ShortcutRequest::Set)
                            {
                                this.desktop_shortcut = ShortcutStatus::Setting;
                                cx.notify();
                            }
                        })),
                )
            })
            .when(
                matches!(self.desktop_shortcut, ShortcutStatus::Registered { .. }),
                |row| {
                    row.child(
                        controls::secondary_button("disable_linux_shortcut", "Turn off").on_click(
                            |_, _, _| {
                                hotkey::request_shortcut(ShortcutRequest::Disable);
                            },
                        ),
                    )
                },
            );
        controls::line_row("Shortcut", subtitle, controls.into_any_element()).into_any_element()
    }

    /// A click on the pill asked to start a take, since the last call.
    pub fn take_click(&mut self) -> bool {
        std::mem::take(&mut self.click_dictation)
    }

    /// The pill or the tray asked to stop the take, since the last call.
    pub fn take_stop_request(&mut self) -> bool {
        std::mem::take(&mut self.stop_requested)
    }

    /// The user chose Retry microphone, since the last call.
    pub fn take_retry_microphone(&mut self) -> bool {
        std::mem::take(&mut self.retry_microphone)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn request_stop(&mut self) {
        self.stop_requested = true;
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn status(&self) -> &HudStatus {
        &self.status
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn hotkey(&self) -> hotkey::HotkeyBinding {
        self.hotkey
    }

    /// Shows the errors of the start, one after the other.
    pub fn show_startup_error(&mut self, error: String, kind: ErrorKind) {
        let (message, kind) = match &self.status {
            HudStatus::Error {
                message: existing, ..
            } if !existing.is_empty() && existing != &error => {
                let microphone = kind == ErrorKind::Microphone
                    || self
                        .recovery
                        .as_ref()
                        .is_some_and(|recovery| recovery.kind == ErrorKind::Microphone);
                (
                    format!("{existing} {error}"),
                    if microphone {
                        ErrorKind::Microphone
                    } else {
                        ErrorKind::Other
                    },
                )
            }
            _ => (error, kind),
        };
        self.set_error(message, kind);
    }

    /// Moves the states that end with time: the "Copied" mark of a History
    /// row, a result, and "No speech detected". Returns true when nothing on
    /// the pill or the panel changes with time.
    pub fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        {
            let update = self.update.lock();
            if *update != self.last_update {
                self.last_update = update.clone();
                cx.notify();
            }
        }
        if let Some(copied_at) = self.copied_at {
            if self.age(copied_at) > Duration::from_millis(1400) {
                self.copied_key = None;
                self.copied_at = None;
                cx.notify();
            }
        }
        let back_to_idle = match &self.status {
            // The live wave requests a frame on every vsync and reads the
            // microphone itself, so the UI loop does not pace it.
            HudStatus::Listening { .. } => {
                if self.preview {
                    cx.notify();
                }
                false
            }
            // GPUI's pulse requests its own animation frames. A second redraw
            // loop keeps repainting even when reduced motion is on.
            HudStatus::Transcribing { .. } => false,
            HudStatus::Success { finished_at, .. } => {
                success_returns_to_idle(self.age(*finished_at), self.recovery.is_some())
            }
            HudStatus::NoSpeech { since } => success_returns_to_idle(self.age(*since), true),
            HudStatus::Error { .. } | HudStatus::Idle => false,
        };
        if back_to_idle {
            self.status = HudStatus::Idle;
            self.recovery = None;
            cx.notify();
        }
        self.at_rest()
    }

    /// The time since `since`. The preview captures have a frozen clock, so
    /// their states never time out.
    fn age(&self, since: Instant) -> Duration {
        if self.preview {
            Duration::ZERO
        } else {
            since.elapsed()
        }
    }

    pub fn set_error(&mut self, message: String, kind: ErrorKind) {
        self.recovery = Some(Recovery {
            message: message.clone(),
            kind,
        });
        self.status = HudStatus::Error {
            message,
            occurred_at: Instant::now(),
        };
    }

    fn model_ready(&self) -> bool {
        self.preview_ready
            .unwrap_or_else(|| self.stt_engine.is_some())
    }
}

impl Render for HudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        if self.mode == WindowViewMode::StatsAndSettings && self.panel_needs_focus {
            window.focus(&self.panel_focus, cx);
            self.panel_needs_focus = false;
        }
        let body = if self.mode == WindowViewMode::StatsAndSettings {
            let panel = self.render_stats_settings(cx);
            match self.panel_motion.filter(|_| client_animations_enabled()) {
                Some(motion) => {
                    let (open, moving) = motion.openness();
                    if moving {
                        window.request_animation_frame();
                    } else {
                        self.finish_panel_motion();
                    }
                    morph(panel, open, window.viewport_size())
                }
                None => panel,
            }
        } else {
            self.render_bubble(window, cx)
        };
        FocusScope::new(&self.root_focus)
            .root()
            .size_full()
            .child(body)
    }
}

impl HudView {
    fn render_bubble(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> AnyElement {
        let font_family = cx.theme().font_family.clone();
        let ready = self.model_ready();
        // GPUI on Windows sends no mouse-exit event, so a mouse that leaves
        // through the window edge never moves outside the zone. The window
        // does know it lost the mouse.
        if !self.preview && !window.is_window_hovered() {
            self.pill_hovered = false;
        }
        let hover_tip = self.pill_hovered && ready && matches!(self.status, HudStatus::Idle);
        let limit_left = match &self.status {
            HudStatus::Listening { started_at, .. } => {
                let elapsed = started_at.elapsed().as_secs();
                let limit = voice_stt_desktop::stt::MAX_TAKE_SECONDS as u64;
                (elapsed >= limit.saturating_sub(10)).then(|| limit.saturating_sub(elapsed))
            }
            _ => None,
        };

        // The message is laid out first: its measured width sizes the pill.
        let message = self.pill_message(ready);
        let message_width = message.as_ref().map(|parts| {
            let widths: f32 = parts
                .iter()
                .map(|part| part.width(window, &font_family))
                .sum();
            let gaps = PILL_GAP * parts.len().saturating_sub(1) as f32;
            (widths + gaps + 2.0 * MESSAGE_PAD).min(MESSAGE_MAX_W)
        });
        let target = match (&self.status, message_width) {
            (_, Some(width)) => (width, MESSAGE_H),
            (HudStatus::Listening { .. }, _) if limit_left.is_some() => (LIVE_W + 30.0, LIVE_H),
            (HudStatus::Listening { .. }, _) => (LIVE_W, LIVE_H),
            (HudStatus::Transcribing { .. }, _) => FINISHING,
            _ if hover_tip => REST_HOVER,
            _ => REST,
        };
        let (size, moving) = self.pill_motion.sample(target);
        if moving {
            window.request_animation_frame();
        }

        // Input reaches only the pill, plus a strip for the tip while it
        // shows, so the clear rest of the canvas never blocks clicks.
        let span = self.pill_motion.span();
        let canvas = window.viewport_size();
        let canvas_w = canvas.width / px(1.0);
        let (w, h) = if hover_tip {
            (canvas_w, span.1 + 2.0 * HIT_PAD + TIP_GAP + TIP_H)
        } else {
            (span.0 + 2.0 * HIT_PAD, span.1 + 2.0 * HIT_PAD)
        };
        set_pill_hit_rect(((canvas_w - w) / 2.0, canvas.height / px(1.0) - h, w, h));

        let at_rest = matches!(self.status, HudStatus::Idle) && ready && !hover_tip;
        let content: AnyElement = match (&self.status, message) {
            (_, Some(parts)) => div()
                .flex()
                .items_center()
                .gap(px(PILL_GAP))
                .px(px(MESSAGE_PAD))
                .children(
                    parts
                        .into_iter()
                        .map(|part| part.render(window, &font_family)),
                )
                .into_any_element(),
            (HudStatus::Listening { .. }, _) => self.live_wave(limit_left, window),
            (HudStatus::Transcribing { .. }, _) => finishing_dots(),
            _ => div().into_any_element(),
        };
        let state_key = match &self.status {
            HudStatus::Idle => "pill_rest",
            HudStatus::Listening { .. } => "pill_live",
            HudStatus::Transcribing { .. } => "pill_finishing",
            HudStatus::Success { .. } => "pill_success",
            HudStatus::Error { .. } => "danger",
            HudStatus::NoSpeech { .. } => "pill_no_speech",
        };
        let content = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h_full()
            .child(content);
        let content = if client_animations_enabled() {
            content
                .with_animation(
                    state_key,
                    Animation::new(Duration::from_millis(PILL_MOTION_MS))
                        .with_easing(ease_out_quint()),
                    |element, progress| element.opacity(((progress - 0.35) / 0.65).clamp(0.0, 1.0)),
                )
                .into_any_element()
        } else {
            content.into_any_element()
        };

        let pill = div()
            .id("recording_overlay_pill")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(size.0))
            .h(px(size.1))
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .when(at_rest, |pill| pill.bg(rest_bg()).border_color(rest_edge()))
            .when(!at_rest, |pill| pill.bg(bg()).border_color(edge()))
            .when(self.pill_action().is_some(), |pill| {
                pill.cursor_pointer().when(!at_rest, |pill| {
                    pill.hover(|style| style.border_color(theme::edge_strong()))
                        .active(|style| style.bg(theme::raised()))
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.pill_clicked(cx)),
            )
            .child(content);

        let zone = div()
            .id("pill_zone")
            .flex()
            .flex_col()
            .items_center()
            .gap(px(TIP_GAP))
            .p(px(HIT_PAD))
            // Not `on_hover`: it fires only on a change, and its own hover
            // state stays set after the mouse leaves through the window edge,
            // so the next hover never fired.
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, cx| {
                cx.stop_propagation();
                if !this.pill_hovered {
                    this.pill_hovered = true;
                    cx.notify();
                }
            }))
            .when(hover_tip, |zone| zone.child(self.rest_tip(cx)))
            .child(pill);

        div()
            .font_family(font_family)
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .size_full()
            // The zone stops its own moves, so a move here is outside it.
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, cx| {
                if this.pill_hovered {
                    this.pill_hovered = false;
                    cx.notify();
                }
            }))
            .child(zone)
            .into_any_element()
    }

    /// What the pill says in states that carry words. `None` keeps it wordless.
    fn pill_message(&self, ready: bool) -> Option<Vec<PillPart>> {
        let details = || PillPart::chip("Details");
        Some(match &self.status {
            HudStatus::Idle if !ready => vec![
                PillPart::label("Download a speech model", text()),
                PillPart::chip("Set up"),
            ],
            HudStatus::Success {
                text: said,
                auto_pasted,
                latency_ms,
                ..
            } => {
                let mut parts = vec![
                    PillPart::label(if *auto_pasted { "Pasted" } else { "Copied" }, text()),
                    PillPart::snippet(said, soft(), SNIPPET_MAX_W),
                    PillPart::meta(format_latency_ms(*latency_ms)),
                ];
                if self.recovery.is_some() {
                    parts.push(details());
                }
                parts
            }
            HudStatus::Error { message, .. } => vec![
                PillPart::snippet(first_sentence(message), danger(), ERROR_MAX_W),
                details(),
            ],
            HudStatus::NoSpeech { .. } => {
                vec![PillPart::label("No speech detected", text()), details()]
            }
            _ => return None,
        })
    }

    /// What a click on the pill does now. `None` while it only reports.
    fn pill_action(&self) -> Option<PillAction> {
        match &self.status {
            HudStatus::Idle if self.model_ready() => Some(PillAction::Start),
            HudStatus::Listening { .. } => Some(PillAction::Stop),
            HudStatus::Idle | HudStatus::Error { .. } | HudStatus::NoSpeech { .. } => {
                Some(PillAction::Settings)
            }
            HudStatus::Success { .. } if self.recovery.is_some() => Some(PillAction::Settings),
            _ => None,
        }
    }

    fn pill_clicked(&mut self, cx: &mut Context<Self>) {
        match self.pill_action() {
            Some(PillAction::Start) => self.click_dictation = true,
            Some(PillAction::Stop) => self.stop_requested = true,
            Some(PillAction::Settings) => self.open_settings(cx),
            None => {}
        }
        // The UI loop reads the request: do not let it wait for its tick.
        hotkey::wake_loop();
        cx.notify();
    }

    /// The live pill: a blue orb and a short white wave, as in Aqua Voice.
    fn live_wave(&self, limit_left: Option<u64>, window: &mut Window) -> AnyElement {
        // The live wave draws on every vsync, at the display's refresh rate.
        let peaks = match &self.wave_source {
            Some(source) => {
                window.request_animation_frame();
                source.bars_at(Instant::now())
            }
            None => self.wave_peaks,
        };
        let bars = live_peaks(&peaks).into_iter().map(|peak| {
            div()
                .flex_none()
                .w(px(LIVE_BAR_W))
                .h(px(LIVE_BAR_MIN + (LIVE_BAR_MAX - LIVE_BAR_MIN) * peak))
                .rounded_full()
                .bg(text())
                .opacity(0.7 + 0.3 * peak)
        });
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(img(orb_image()).flex_none().size(px(LIVE_ORB)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(LIVE_BAR_GAP))
                    .h(px(LIVE_BAR_MAX))
                    .children(bars),
            )
            .when_some(limit_left, |row, left| {
                row.child(
                    div()
                        .text_size(px(11.0))
                        .font_family("Consolas")
                        .text_color(danger())
                        .whitespace_nowrap()
                        .child(format!("{left}s")),
                )
            })
            .into_any_element()
    }

    /// The tip over the resting pill: how to start, and a way into Settings.
    fn rest_tip(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let update_ready = matches!(*self.update.lock(), UpdatePhase::Available(_));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .h(px(TIP_H))
            .pl(px(12.0))
            .pr(px(4.0))
            .rounded_full()
            .bg(bg())
            .border_1()
            .border_color(edge())
            .child(
                div()
                    .mr(px(4.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text())
                    .whitespace_nowrap()
                    .child("Click to start dictation"),
            )
            .when(cfg!(windows), |tip| {
                tip.child(controls::shortcut_keys(self.hotkey))
            })
            .when_some(self.linux_shortcut_labels(), |tip, labels| {
                tip.child(controls::keycap_row(labels))
            })
            .child(
                div()
                    .id("open_settings_btn")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .relative()
                    .ml(px(2.0))
                    .size(px(22.0))
                    .rounded_full()
                    .cursor_pointer()
                    .text_color(soft())
                    .hover(|button| button.bg(chip()).text_color(text()))
                    .active(|button| button.bg(theme::pressed()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_settings(cx);
                            cx.notify();
                        }),
                    )
                    .child(Icon::new(IconName::Settings).size(IconSize::Xs))
                    // A new version waits in Settings.
                    .when(update_ready, |button| {
                        button.child(
                            div()
                                .absolute()
                                .top(px(2.0))
                                .right(px(2.0))
                                .size(px(6.0))
                                .rounded_full()
                                .bg(theme::accent()),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_stats_settings(&mut self, cx: &mut Context<'_, Self>) -> AnyElement {
        let font = cx.theme().font_family.clone();
        let tab_key = match self.active_tab {
            SettingsTab::Stats => "stats",
            SettingsTab::Settings => "settings",
        };
        let tabs = cx.entity();
        let panel_tabs = SegmentedControl::new("panel_tabs", tab_key)
            .size(ControlSize::Sm)
            .segment("stats", "Stats", None)
            .segment("settings", "Settings", None)
            .on_change(move |key, _, cx| {
                tabs.update(cx, |this, cx| {
                    this.active_tab = if key.as_ref() == "settings" {
                        SettingsTab::Settings
                    } else {
                        SettingsTab::Stats
                    };
                    cx.notify();
                });
            });

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .min_w(px(0.0))
            .gap(px(8.0))
            .pb(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(TYPE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text())
                            .whitespace_nowrap()
                            .child("TDT"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(2.0))
                            .p(px(2.0))
                            .rounded(r_section())
                            .bg(theme::transparent())
                            .child(panel_tabs),
                    )
                    .child(
                        controls::icon_button("close_settings_btn", IconName::X, "Close").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.close_stats_settings(cx);
                                cx.notify();
                            }),
                        ),
                    ),
            );

        let content = match self.active_tab {
            SettingsTab::Stats => self.render_stats_tab(cx),
            SettingsTab::Settings => self.render_settings_tab(cx),
        };

        let tab_id = match self.active_tab {
            SettingsTab::Stats => "panel_tab_stats",
            SettingsTab::Settings => "panel_tab_settings",
        };
        // No fixed width: the body stretches across the panel, and the
        // Settings gutter below widens it into the padding.
        let faded_content = div()
            .id("stats_settings_body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0));
        let faded_content = if self.active_tab == SettingsTab::Stats {
            faded_content.w_full().overflow_hidden().child(content)
        } else {
            // The scrollbar runs in a gutter in the panel padding, beside the
            // cards and not over their edge.
            faded_content
                .overflow_hidden()
                .mr(px(-SCROLL_GUTTER))
                .child(
                    ScrollArea::new("settings_scroll")
                        .shadows()
                        .flex_1()
                        .w_full()
                        .min_h(px(0.0))
                        .child(div().pr(px(SCROLL_GUTTER)).child(content)),
                )
        };
        let faded_content = if client_animations_enabled() {
            faded_content
                .with_animation(
                    tab_id,
                    Animation::new(Duration::from_millis(TAB_FADE_MS))
                        .with_easing(ease_out_quint()),
                    |this, delta| this.opacity(0.82 + 0.18 * delta),
                )
                .into_any_element()
        } else {
            faded_content.into_any_element()
        };
        let panel_body = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .px(pad())
            .pt(pad())
            .pb(pad())
            .rounded(r_window())
            .bg(bg())
            .border_1()
            .border_color(edge())
            .overflow_hidden()
            .child(header);

        div()
            .id("stats_settings_container")
            .font_family(font)
            .track_focus(&self.panel_focus)
            .flex()
            .w_full()
            .h_full()
            .relative()
            .rounded(r_window())
            .overflow_hidden()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                #[cfg(target_os = "linux")]
                if this.hotkey_capturing && event.keystroke.key != "escape" {
                    let mods = event.keystroke.modifiers;
                    match hotkey::gnome::GnomeShortcut::from_gpui_keystroke(
                        mods.control,
                        mods.alt,
                        mods.shift,
                        mods.platform,
                        &event.keystroke.key,
                    ) {
                        hotkey::gnome::KeyCapture::ModifierOnly => {}
                        hotkey::gnome::KeyCapture::Valid(binding) => {
                            this.hotkey_capturing = false;
                            hotkey::request_shortcut(hotkey::ShortcutRequest::SetGnome(binding));
                            cx.notify();
                        }
                        hotkey::gnome::KeyCapture::Invalid => {
                            this.hotkey_capturing = false;
                            cx.notify();
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "tab" && !this.hotkey_capturing {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
                if event.keystroke.key == "escape" {
                    if this.hotkey_capturing {
                        this.toggle_hotkey_capture();
                    } else if this.clear_history_pending {
                        this.clear_history_pending = false;
                    } else {
                        this.close_stats_settings(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child({
                let panel = panel_body
                    .when_some(self.recovery.clone(), |panel, recovery| {
                        let retry = recovery.kind == ErrorKind::Microphone;
                        let message = recovery.message;
                        let hud = cx.entity();
                        let mut alert = Alert::new("recovery", Severity::Warning, "Action needed")
                            .body(message)
                            .on_dismiss({
                                let hud = hud.clone();
                                move |_, cx| {
                                    hud.update(cx, |this, cx| {
                                        this.recovery = None;
                                        if matches!(
                                            this.status,
                                            HudStatus::Error { .. } | HudStatus::NoSpeech { .. }
                                        ) {
                                            this.status = HudStatus::Idle;
                                        }
                                        cx.notify();
                                    });
                                }
                            });
                        if retry {
                            let hud = hud.clone();
                            alert = alert.action(
                                controls::secondary_button("retry_microphone", "Retry microphone")
                                    .on_click(move |_, _, cx| {
                                        hud.update(cx, |this, cx| {
                                            this.retry_microphone = true;
                                            hotkey::wake_loop();
                                            cx.notify();
                                        });
                                    }),
                            );
                        }
                        panel.child(div().flex_none().pb(px(GAP_SECTION)).child(alert))
                    })
                    .child(faded_content);
                panel.into_any_element()
            })
            .into_any_element()
    }

    fn render_stats_tab(&mut self, cx: &mut Context<'_, Self>) -> AnyElement {
        let mut history_items = Vec::new();
        if self.stats.history.is_empty() {
            history_items.push(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .py(px(32.0))
                    .child(
                        div()
                            .text_size(px(TYPE_LABEL))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text())
                            .child("No transcriptions yet"),
                    )
                    .child(div().text_size(px(TYPE_DESC)).text_color(muted()).child(
                        if cfg!(windows) {
                            format!("Press or hold {} to talk.", self.hotkey.display())
                        } else if let Some(labels) = self.linux_shortcut_labels() {
                            format!("Press {} to talk.", labels.join("+"))
                        } else {
                            "Click the pill or use your desktop shortcut to talk.".into()
                        },
                    ))
                    .into_any_element(),
            );
        } else {
            for (idx, item) in self.stats.history.iter().enumerate() {
                let latest = idx == 0;
                let text_val = item.text.clone();
                let is_copied = self.copied_key.as_deref() == Some(item.timestamp.as_str());
                let btn_text = if is_copied { "Copied" } else { "Copy" };
                let copy_tx = text_val.clone();
                let click_key = item.timestamp.clone();
                let btn_key = click_key.clone();
                let expanded =
                    self.expanded_history_key.as_deref() == Some(item.timestamp.as_str());
                let can_expand = history_text_overflows(&text_val, latest);

                let copy_icon = if is_copied {
                    IconName::Check
                } else {
                    IconName::Copy
                };
                let copy_btn = IconButton::new(
                    ElementId::Name(format!("history_copy:{}", item.timestamp).into()),
                    copy_icon,
                )
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .tooltip(btn_text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.copy_history(&btn_key, &copy_tx);
                    cx.notify();
                }));

                history_items.push(
                    div()
                        .id(ElementId::Name(
                            format!("history_row:{}", item.timestamp).into(),
                        ))
                        .flex()
                        .flex_col()
                        .w_full()
                        .gap(px(4.0))
                        .px(px(HISTORY_ROW_PADDING))
                        .py(px(10.0))
                        .rounded(r_chip())
                        .border(px(HISTORY_ROW_BORDER))
                        .border_color(theme::transparent())
                        .group("history_row")
                        .when(can_expand, |row| {
                            row.tab_index(0)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::hover()))
                                .active(|style| style.bg(theme::pressed()))
                        })
                        .focus(|style| style.border_color(theme::focus_ring()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if can_expand {
                                this.toggle_history_preview(&click_key);
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .w_full()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(TYPE_META))
                                        .font_family("Consolas")
                                        .text_color(rgb(MUTED))
                                        .whitespace_nowrap()
                                        .child(format!(
                                            "{}  -  {}ms",
                                            item.timestamp, item.latency_ms
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .when(!is_copied, |slot| slot.opacity(0.5))
                                        .group_hover("history_row", |slot| slot.opacity(1.0))
                                        .child(copy_btn),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(if latest { TYPE_LABEL } else { 12.0 }))
                                .line_height(px(if latest { 18.0 } else { 16.0 }))
                                .text_color(rgb(TEXT))
                                .when(!expanded, |text| {
                                    text.line_clamp(if latest { 4 } else { 2 }).text_ellipsis()
                                })
                                .child(text_val),
                        )
                        .when(can_expand, |row| {
                            row.child(div().text_size(px(TYPE_META)).text_color(rgb(MUTED)).child(
                                if expanded {
                                    "Collapse text"
                                } else {
                                    "Expand text"
                                },
                            ))
                        })
                        .into_any_element(),
                );
            }
        }

        let has_recents = !self.stats.history.is_empty();
        let mut history_header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .min_h(px(28.0))
            .px(px(HISTORY_INSET))
            .child(controls::group_label("Recent"));
        if has_recents && !self.clear_history_pending {
            history_header = history_header.child(
                controls::icon_button("clear_recents_btn", IconName::Trash2, "Clear history")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clear_history_pending = true;
                        cx.notify();
                    })),
            );
        }
        let confirm = self.clear_history_pending.then(|| {
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(8.0))
                .px(px(HISTORY_INSET))
                .py(px(12.0))
                .rounded(r_section())
                .bg(well())
                .child(
                    div()
                        .text_size(px(TYPE_LABEL))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text())
                        .child("Clear history?"),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.0))
                        .child(controls::ghost_button("cancel_clear", "Cancel").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.clear_history_pending = false;
                                cx.notify();
                            }),
                        ))
                        .child(controls::danger_button("confirm_clear", "Clear").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.clear_recents();
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element()
        });

        let stats_row = div()
            .flex()
            .w_full()
            .gap(px(8.0))
            .child(controls::stat_tile(
                "Dictations",
                self.stats.total_transcriptions.to_string(),
                IconName::Mic,
            ))
            .child(controls::stat_tile(
                "Words",
                self.stats.total_words.to_string(),
                IconName::AlignLeft,
            ))
            .child(controls::stat_tile(
                "Recorded",
                format_time_saved(self.stats.total_seconds),
                IconName::Timer,
            ));

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(GAP_SECTION))
            .child(stats_row)
            .child(history_header)
            .when_some(confirm, |section, card| section.child(card))
            .child(
                ScrollArea::new("history_scroller")
                    .shadows()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .gap(px(GAP_TIGHT))
                            .children(history_items),
                    ),
            )
            .into_any_element()
    }

    fn render_settings_tab(&mut self, cx: &mut Context<'_, Self>) -> AnyElement {
        #[cfg(any(windows, target_os = "macos"))]
        let is_auto_paste = self.auto_paste();
        #[cfg(any(windows, target_os = "macos"))]
        let hotkey = self.hotkey;

        let settings_row = |title: &'static str, subtitle: String, trailing: AnyElement| {
            controls::line_row(title, subtitle, trailing)
        };

        let hud = cx.entity();
        #[cfg(any(windows, target_os = "macos"))]
        let auto_paste_switch = Switch::new("auto_paste", is_auto_paste).on_change({
            let hud = hud.clone();
            move |on, _, cx| {
                hud.update(cx, |this, cx| {
                    if this.auto_paste() != on {
                        this.toggle_auto_paste();
                    }
                    cx.notify();
                });
            }
        });
        #[cfg(any(windows, target_os = "macos"))]
        let auto_paste_row = settings_row(
            "Auto-paste",
            if is_auto_paste {
                "Inserts into the app you were using."
            } else {
                "Copies text to the clipboard."
            }
            .to_string(),
            auto_paste_switch.into_any_element(),
        )
        .on_click(
            "auto_paste_row",
            cx.listener(|this, _, _, cx| {
                this.toggle_auto_paste();
                cx.notify();
            }),
        );

        let fillers_switch = Switch::new("remove_fillers", self.remove_fillers()).on_change({
            let hud = hud.clone();
            move |on, _, cx| {
                hud.update(cx, |this, cx| {
                    if this.remove_fillers() != on {
                        this.set_remove_fillers(on);
                    }
                    cx.notify();
                });
            }
        });
        let fillers_row = settings_row(
            "Remove filler words",
            if self.remove_fillers() {
                "Drops um, uh, and similar sounds."
            } else {
                "Keeps every word as spoken."
            }
            .to_string(),
            fillers_switch.into_any_element(),
        )
        .on_click(
            "fillers_row",
            cx.listener(|this, _, _, cx| {
                let on = !this.remove_fillers();
                this.set_remove_fillers(on);
                cx.notify();
            }),
        );

        let startup_switch = Switch::new("start_with_windows", self.autostart_enabled).on_change({
            let hud = hud.clone();
            move |on, _, cx| {
                hud.update(cx, |this, cx| {
                    if this.autostart_enabled != on {
                        this.set_autostart(on);
                    }
                    cx.notify();
                });
            }
        });
        let dictionary_row = settings_row(
            "Dictionary",
            "Names and terms TDT should spell your way.".to_string(),
            controls::secondary_button("dictionary_btn", "Edit")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_dictionary();
                    cx.notify();
                }))
                .into_any_element(),
        )
        .on_click(
            "dictionary_row",
            cx.listener(|this, _, _, cx| {
                this.open_dictionary();
                cx.notify();
            }),
        );
        let startup_row = settings_row(
            if cfg!(windows) {
                "Start with Windows"
            } else if cfg!(target_os = "macos") {
                "Start at login"
            } else {
                "Start on sign-in"
            },
            "Opens TDT when you sign in.".to_string(),
            startup_switch.into_any_element(),
        )
        .on_click(
            "startup_row",
            cx.listener(|this, _, _, cx| {
                this.set_autostart(!this.autostart_enabled);
                cx.notify();
            }),
        );

        #[cfg(any(windows, target_os = "macos"))]
        let capturing = self.hotkey_capturing;
        #[cfg(any(windows, target_os = "macos"))]
        let hotkey_sub = if capturing {
            "Press keys or a side mouse button. Esc cancels.".to_string()
        } else {
            "Tap to toggle. Hold to talk.".to_string()
        };
        #[cfg(any(windows, target_os = "macos"))]
        let hotkey_control = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(if capturing {
                div()
                    .text_size(px(TYPE_META))
                    .text_color(text())
                    .child("Press keys")
                    .into_any_element()
            } else {
                controls::shortcut_keys(hotkey)
            })
            .child(
                controls::secondary_button(
                    "hotkey_bind_btn",
                    if capturing { "Cancel" } else { "Change" },
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_hotkey_capture();
                    window.focus(&this.panel_focus, cx);
                    cx.notify();
                })),
            )
            .into_any_element();
        #[cfg(any(windows, target_os = "macos"))]
        let hotkey_row = settings_row("Shortcut", hotkey_sub, hotkey_control).on_click(
            "hotkey_row",
            cx.listener(|this, _, window, cx| {
                this.toggle_hotkey_capture();
                window.focus(&this.panel_focus, cx);
                cx.notify();
            }),
        );
        #[cfg(target_os = "macos")]
        let hotkey_row = match &self.hotkey_error {
            Some(error) => {
                settings_row("Shortcut", error.clone(), div().into_any_element()).into_any_element()
            }
            None => hotkey_row.into_any_element(),
        };

        let phase = self.update.lock().clone();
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
                if release_can_install(release) {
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
        let update_btn = if matches!(phase, UpdatePhase::Available(_)) {
            controls::primary_button("check_updates_btn", update_action)
        } else {
            controls::secondary_button("check_updates_btn", update_action)
        };
        let update_btn = update_btn
            .loading(phase.is_loading())
            .disabled(phase.is_busy())
            .on_click(cx.listener(move |this, _, _, cx| {
                let phase = this.update.lock().clone();
                match phase {
                    #[cfg(windows)]
                    UpdatePhase::Available(_) => this.install_update(),
                    #[cfg(target_os = "linux")]
                    UpdatePhase::Available(release) => {
                        if !this.preview {
                            if release.can_install() {
                                this.install_update();
                            } else {
                                cx.open_url(release.downloads_url());
                            }
                        }
                    }
                    #[cfg(target_os = "macos")]
                    UpdatePhase::Available(release) => {
                        if !this.preview {
                            cx.open_url(release.downloads_url());
                        }
                    }
                    phase if !phase.is_busy() => this.check_for_update(CheckKind::Manual),
                    _ => {}
                }
                cx.notify();
            }));
        let update_meter = match phase {
            UpdatePhase::Downloading { done, total } => {
                Some(controls::progress_bar("update_progress", done, total))
            }
            _ => None,
        };
        let update_row = settings_row("Updates", update_sub, update_btn.into_any_element());
        let takes_switch = Switch::new("save_takes", self.save_takes()).on_change({
            let hud = hud.clone();
            move |on, _, cx| {
                hud.update(cx, |this, cx| {
                    if this.save_takes() != on {
                        this.set_save_takes(on);
                    }
                    cx.notify();
                });
            }
        });
        let takes_row = settings_row(
            "Save takes for testing",
            if self.save_takes() {
                voice_stt_desktop::stt::takes::folder()
                    .map(|path| format!("Audio and text go to {}.", path.display()))
                    .unwrap_or_else(|| "The data folder could not be found.".into())
            } else {
                "Off. Nothing is kept.".to_string()
            },
            takes_switch.into_any_element(),
        )
        .on_click(
            "save_takes_row",
            cx.listener(|this, _, _, cx| {
                let on = !this.save_takes();
                this.set_save_takes(on);
                cx.notify();
            }),
        );
        let auto_updates_switch = Switch::new("auto_updates", self.auto_updates()).on_change({
            let hud = hud.clone();
            move |on, _, cx| {
                hud.update(cx, |this, cx| {
                    if this.auto_updates() != on {
                        this.set_auto_updates(on);
                    }
                    cx.notify();
                });
            }
        });
        let auto_updates_row = settings_row(
            "Check for updates automatically",
            if self.auto_updates() {
                update::AUTOMATIC_SCHEDULE
            } else {
                "Only when you select Check for updates."
            }
            .to_string(),
            auto_updates_switch.into_any_element(),
        )
        .on_click(
            "auto_updates_row",
            cx.listener(|this, _, _, cx| {
                let on = !this.auto_updates();
                this.set_auto_updates(on);
                cx.notify();
            }),
        );

        let spec = models::resolve(&self.selected_model);
        let installed = self.installed_models.iter().any(|id| id == spec.id);
        let loading_model_switch = self.model_loading.as_ref().is_some_and(|loading| {
            loading.id == spec.id && self.active_model.as_deref() != Some(spec.id)
        });
        let gpu_switching_to = self
            .model_loading
            .as_ref()
            .filter(|loading| {
                loading.use_gpu != self.active_use_gpu
                    || self.active_model.as_deref() == Some(loading.id.as_str())
            })
            .map(|loading| loading.use_gpu);
        let model_guard = self.model_phase.lock();
        let model_phase = &*model_guard;
        let downloading = matches!(
            model_phase,
            DownloadPhase::Downloading { id, .. } if id == spec.id
        );
        let model_sub = match model_phase {
            DownloadPhase::Downloading { id, progress } if id == spec.id => format!(
                "Downloading {} ({} of {}).",
                models::file_label(&progress.file),
                progress.file_index,
                progress.file_count
            ),
            DownloadPhase::Failed { id, message } if id == spec.id => message.clone(),
            _ if loading_model_switch => {
                let percent = self.model_progress.load(Ordering::Relaxed) / 10;
                match self
                    .active_model
                    .as_deref()
                    .filter(|active| *active != spec.id)
                {
                    Some(active) => format!(
                        "Loading, {percent}%. {} runs until it is ready.",
                        models::resolve(active).label
                    ),
                    None => format!("Loading, {percent}%."),
                }
            }
            _ if self.active_model.as_deref() == Some(spec.id) => "Active".to_string(),
            _ if installed => "Installed, not in use".to_string(),
            _ => "Not downloaded".to_string(),
        };
        let model_rows: Vec<AnyElement> = CATALOG
            .iter()
            .map(|option| {
                let selected = option.id == spec.id;
                let status = if selected {
                    model_sub.clone()
                } else if self.installed_models.iter().any(|id| id == option.id) {
                    "Installed".to_string()
                } else {
                    "Not downloaded".to_string()
                };
                let mark = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.0))
                    .when(selected, |mark| {
                        mark.child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Sm)
                                .color(theme::accent()),
                        )
                    });
                controls::line_row(
                    option.label,
                    format!("{} · {status}", option.size_label),
                    mark,
                )
                .on_click(
                    option.id,
                    cx.listener(move |this, _, _, cx| {
                        if this.selected_model != option.id {
                            this.select_model(option.id);
                        }
                        cx.notify();
                    }),
                )
                .into_any_element()
            })
            .collect();
        let download_action = match model_phase {
            DownloadPhase::Downloading { id, progress } if id == spec.id => {
                format!("{}%", models::percent(progress.done, progress.total))
            }
            DownloadPhase::Failed { id, .. } if id == spec.id => "Try again".to_string(),
            _ => "Download".to_string(),
        };
        let show_download = !installed
            || matches!(
                model_phase,
                DownloadPhase::Failed { id, .. } if id == spec.id
            );
        let model_meter = match model_phase {
            DownloadPhase::Downloading { id, progress } if id == spec.id => Some(
                controls::progress_bar("model_progress", progress.done, progress.total),
            ),
            _ if loading_model_switch => Some(controls::progress_bar(
                "model_load",
                u64::from(self.model_progress.load(Ordering::Relaxed)),
                1000,
            )),
            _ => None,
        };
        let ready_note = self
            .model_ready_note
            .filter(|_| self.active_model.as_deref() == Some(spec.id))
            .map(|label| format!("{label} is loaded and ready."));
        drop(model_guard);
        let running_note = if !loading_model_switch {
            self.active_model
                .as_ref()
                .filter(|active| active.as_str() != self.selected_model)
                .map(|active| {
                    if installed {
                        format!("{} is still running.", models::resolve(active).label)
                    } else {
                        format!(
                            "{} keeps running until you download this model.",
                            models::resolve(active).label
                        )
                    }
                })
        } else {
            None
        };
        let show_activate = installed
            && (self.active_model.as_deref() != Some(spec.id)
                || self.active_use_gpu != self.selected_use_gpu)
            && self.model_loading.is_none();

        let model_actions = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .when(show_activate, |row| {
                row.child(
                    controls::secondary_button("activate_model", "Use this model").on_click(
                        cx.listener(|this, _, _, cx| {
                            let id = this.selected_model.clone();
                            let use_gpu = this.selected_use_gpu;
                            this.install_engine(&id, use_gpu);
                            cx.notify();
                        }),
                    ),
                )
            })
            .when(show_download, |row| {
                row.child(
                    controls::secondary_button("download_model_btn", download_action)
                        .loading(downloading)
                        .disabled(downloading)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_model_download();
                            cx.notify();
                        })),
                )
            });

        let gpu_adapter = self
            .active_use_gpu
            .then_some(self.gpu_adapter.as_deref())
            .flatten();
        let gpu_sub = gpu_row_subtitle(gpu_switching_to, self.selected_use_gpu, gpu_adapter);
        let gpu_meter = (gpu_switching_to.is_some() && model_meter.is_none()).then(|| {
            controls::progress_bar(
                "gpu_load",
                u64::from(self.model_progress.load(Ordering::Relaxed)),
                1000,
            )
        });
        let gpu_switch = Switch::new("use_gpu", self.selected_use_gpu).on_change({
            let hud = hud.clone();
            move |on, _, cx| {
                hud.update(cx, |this, cx| {
                    if this.selected_use_gpu != on {
                        this.set_use_gpu(on);
                    }
                    cx.notify();
                });
            }
        });
        let gpu_row = settings_row("Use GPU", gpu_sub, gpu_switch.into_any_element()).on_click(
            "use_gpu_row",
            cx.listener(|this, _, _, cx| {
                let on = !this.selected_use_gpu;
                this.set_use_gpu(on);
                cx.notify();
            }),
        );

        let inset = |content: AnyElement| controls::inset().child(content);
        let dictation = controls::section("Dictation");
        #[cfg(any(windows, target_os = "macos"))]
        let dictation = dictation.child(hotkey_row).child(auto_paste_row);
        #[cfg(target_os = "linux")]
        let gnome_shortcut_error = match &self.desktop_shortcut {
            hotkey::ShortcutStatus::Gnome { error, .. } => error.clone(),
            _ => None,
        };
        #[cfg(target_os = "linux")]
        let dictation = dictation
            .child(self.desktop_shortcut_row(cx))
            .when_some(gnome_shortcut_error, |card, error| {
                card.note(inset(
                    InlineMessage::new(Severity::Danger, error).into_any_element(),
                ))
            })
            .when(
                !matches!(
                    self.desktop_shortcut,
                    hotkey::ShortcutStatus::Gnome { .. }
                        | hotkey::ShortcutStatus::Registered {
                            trigger: Some(_),
                            ..
                        }
                ),
                |card| {
                    card.note(inset(
                        InlineMessage::new(
                            Severity::Info,
                            "For a manual shortcut, bind tdt --toggle in system keyboard settings. If you use the portable archive, use the full path to tdt.",
                        )
                        .into_any_element(),
                    ))
                },
            );
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(GAP_SECTION + 4.0))
            .child(
                dictation
                    .child(fillers_row)
                    .child(dictionary_row)
                    .when_some(self.dictionary_error.clone(), |card, error| {
                        card.note(inset(
                            InlineMessage::new(Severity::Danger, error).into_any_element(),
                        ))
                    }),
            )
            .child(
                controls::section("Model")
                    .children(model_rows)
                    .when_some(running_note, |card, note| {
                        card.note(inset(
                            InlineMessage::new(Severity::Info, note).into_any_element(),
                        ))
                    })
                    .when_some(model_meter, |card, meter| {
                        card.note(inset(meter.into_any_element()))
                    })
                    .when_some(ready_note, |card, note| {
                        card.note(inset(
                            InlineMessage::new(Severity::Success, note).into_any_element(),
                        ))
                    })
                    .when(show_activate || show_download, |card| {
                        card.note(inset(model_actions.into_any_element()))
                    })
                    .child(gpu_row)
                    .when_some(gpu_meter, |card, meter| {
                        card.note(inset(meter.into_any_element()))
                    }),
            )
            .when_some(self.model_error.clone(), |column, error| {
                column.child(InlineMessage::new(Severity::Danger, error))
            })
            .child(
                controls::section("App")
                    .child(startup_row)
                    .child(auto_updates_row)
                    .child(update_row)
                    .when_some(update_meter, |card, meter| {
                        card.note(inset(meter.into_any_element()))
                    })
                    .child(takes_row),
            )
            .when_some(self.settings_error.clone(), |column, error| {
                column.child(InlineMessage::new(Severity::Danger, error))
            })
            .into_any_element()
    }
    fn linux_shortcut_labels(&self) -> Option<Vec<String>> {
        #[cfg(target_os = "linux")]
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

#[cfg(windows)]
fn release_can_install(_: &update::Release) -> bool {
    true
}

#[cfg(target_os = "macos")]
fn release_can_install(_: &update::Release) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn release_can_install(release: &update::Release) -> bool {
    release.can_install()
}

fn gpu_row_subtitle(
    switching_to: Option<bool>,
    selected_use_gpu: bool,
    gpu_adapter: Option<&str>,
) -> String {
    match switching_to {
        Some(true) => "Switching to GPU...".to_string(),
        Some(false) => "Switching to CPU...".to_string(),
        None if selected_use_gpu => match gpu_adapter {
            Some(adapter) => format!("Running on GPU ({adapter})."),
            None => "Running on GPU.".to_string(),
        },
        None => "Running on CPU. Turn on to run speech on your GPU.".to_string(),
    }
}

/// A finished dictation returns to Ready. A notice stays long enough to read, then leaves.
fn success_returns_to_idle(elapsed: Duration, has_notice: bool) -> bool {
    let hold = if has_notice {
        Duration::from_secs(4)
    } else {
        Duration::from_millis(1800)
    };
    elapsed > hold
}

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

// Compile-time invariant: the painted settings surface must stay inset within
// the pill so its highlight never collides with the border and 14px corners.
const _: () = assert!(SETTINGS_SURFACE_HEIGHT >= 24.0);

#[cfg(test)]
mod tests {
    use super::gpu_row_subtitle;

    #[test]
    fn gpu_subtitle_tracks_switching_and_active_device() {
        assert_eq!(
            gpu_row_subtitle(Some(true), true, None),
            "Switching to GPU..."
        );
        assert_eq!(
            gpu_row_subtitle(Some(false), false, None),
            "Switching to CPU..."
        );
        assert_eq!(
            gpu_row_subtitle(None, true, Some("NVIDIA GeForce RTX 4090, Dx12, f16")),
            "Running on GPU (NVIDIA GeForce RTX 4090, Dx12, f16)."
        );
        assert_eq!(gpu_row_subtitle(None, true, None), "Running on GPU.");
        assert_eq!(
            gpu_row_subtitle(None, false, None),
            "Running on CPU. Turn on to run speech on your GPU."
        );
    }
}
