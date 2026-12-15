#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
compile_error!("TDT desktop supports Windows, macOS, and Linux.");

mod audio;
#[cfg_attr(target_os = "linux", path = "autostart_linux.rs")]
#[cfg_attr(target_os = "macos", path = "autostart_macos.rs")]
mod autostart;
mod clock;
mod config;
mod dictation;
mod hotkey;
#[cfg(windows)]
mod integrity;
#[cfg(any(windows, target_os = "macos"))]
mod keys;
mod logfile;
mod paste;
mod priority;
#[cfg(any(windows, target_os = "macos"))]
mod target;
mod ui;
mod update;

// The speech engine frees and allocates large buffers on every take; this
// allocator keeps them mapped instead of returning them to Windows.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(any(windows, target_os = "macos"))]
use audio::AudioRecorder;
use audio::{prewarm, watch_default_input};
use config::{AppConfig, Settings};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use dictation::{Dictation, Input, ViewChange};
#[cfg(any(windows, target_os = "macos"))]
use hotkey::{poll_capture_timeout, poll_missed_release, set_binding};
use hotkey::{wake_loop, HotkeyAction, HotkeyBinding, HotkeyListener};
use parking_lot::Mutex;
use rune::{
    Align, App, AppHandle, AppSpec, CloseResponse, ColorScheme, KeyPolicy, OverlayHandle,
    OverlayInput, OverlayOptions, OverlaySpec, ScreenEdge, WindowOptions,
};
#[cfg(any(windows, target_os = "macos"))]
use rune::{DisplayTarget, OverlayPlacement};
use std::sync::Arc;
use std::time::Duration;
use ui::hud::{
    panel_on_key_capture, panel_poll, panel_view, pill_poll, pill_view, HudStatus, PanelState,
    PillState, SettingsTab, PANEL_SCENES, PILL_SCENES, PILL_SURFACE_SIZE,
};
use ui::preview;

#[cfg(windows)]
use ui::window_util::follow_current_virtual_desktop;
use ui::window_util::{PANEL_HEIGHT, PANEL_WIDTH, PILL_BOTTOM_MARGIN};
use ui::SystemTray;
use update::{CheckKind, UpdatePhase};
use voice_stt_desktop::log;
use voice_stt_desktop::stt::{models, EngineSlot, ErrorKind, SttEngine};

/// UI, tray, and shortcut events share the coordinator queue.
#[derive(Debug)]
enum CoordEvent {
    Hotkey(HotkeyAction),
    Activate {
        token: Option<String>,
    },
    OpenSettings,
    StartDictation,
    StopDictation,
    RetryMicrophone,
    #[cfg(any(windows, target_os = "macos"))]
    ToggleAutoPaste,
    CheckUpdates,
    SyncTray {
        status: HudStatus,
        hotkey: String,
        auto_paste: bool,
    },
    Quit,
}

#[derive(Clone)]
struct Services {
    stt_engine: EngineSlot,
    settings: Settings,
    update: Arc<Mutex<UpdatePhase>>,
    injector: Arc<paste::PasteInjector>,
}

fn main() {
    #[cfg(target_os = "linux")]
    if hotkey::handle_cli() {
        return;
    }
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("TDT {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let is_headless = preview::is_headless_cli();
    let scene = preview::requested();
    let is_preview = is_headless || scene.is_some();
    #[cfg(any(windows, target_os = "macos"))]
    if !is_headless {
        lock_working_directory();
    }
    // A windowed program has no console: the lines of the library go to the log.
    log::set_sink(logfile::append);
    trit::set_log(Some(Arc::new(|message| {
        log::note(&format!("trit: {message}"))
    })));
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("TDT crashed: {info}");
        // The dialog shows where it panicked, not how it got there; the log does.
        log::note(&format!(
            "{msg}\n{}",
            std::backtrace::Backtrace::force_capture()
        ));
        // The engine call catches this panic: the take ends with an error on
        // the pill, and the app stays open.
        if voice_stt_desktop::stt::panic_in_engine_call() {
            return;
        }
        if is_headless {
            eprintln!("{msg}");
            std::process::exit(1);
        }
        // MessageBox runs a message loop; give the dialog its own thread so it
        // never re-enters a panicked UI loop.
        if let Ok(dialog) = std::thread::Builder::new().spawn(move || show_error(&msg)) {
            let _ = dialog.join();
        }
        // A crashed process that stays open holds the single-instance claim,
        // so the next start would do nothing.
        exit_now(1);
    }));

    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    #[cfg(target_os = "linux")]
    rune::set_app_id(hotkey::APP_ID);

    // The preview captures (`ui::preview`) and Rune headless CLI runs execute
    // with none of the live services: no instance claim, no settings file, no
    // microphone, no hooks, no update checks.
    let (_instance, settings) = if is_preview {
        (None, Settings::new(AppConfig::default(), false))
    } else {
        let guard = match claim_instance() {
            InstanceClaim::AlreadyRunning => return,
            InstanceClaim::Owned(guard) => guard,
            InstanceClaim::Failed(error) => {
                log::note(&error);
                show_error(&error);
                return;
            }
        };
        (Some(guard), Settings::new(AppConfig::load(), true))
    };

    // A damaged settings file: say so on the pill, and write the defaults so
    // the next load is clean. `load` kept a copy of the old file.
    let config_error = config::take_reset_notice();
    if config_error.is_some() {
        if let Err(error) = settings.save() {
            log::note(&format!("Could not save the default settings: {error}"));
        }
    }
    // A retired model id moves to the model that replaces it, also in the file.
    let model_id = settings.get(|config| config.model_id.clone());
    let model_spec = models::resolve(&model_id);
    if model_spec.id != model_id {
        if let Err(error) = settings.update(|config| config.model_id = model_spec.id.to_string()) {
            log::note(&format!("Could not save the model id: {error}"));
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    let hotkey_text = settings.get(|config| config.hotkey.clone());
    #[cfg(any(windows, target_os = "macos"))]
    let hotkey_binding = HotkeyBinding::parse(&hotkey_text).unwrap_or_else(|| {
        log::note(&format!(
            "Could not read the shortcut '{hotkey_text}' of the settings. TDT uses the default."
        ));
        let binding = HotkeyBinding::default();
        if let Err(error) = settings.update(|config| config.hotkey = binding.display()) {
            log::note(&format!("Could not save the default shortcut: {error}"));
        }
        binding
    });
    #[cfg(target_os = "linux")]
    let hotkey_binding = HotkeyBinding::DEFAULT;
    #[cfg(any(windows, target_os = "macos"))]
    set_binding(hotkey_binding);
    let hotkey_label = hotkey_binding.display();

    let model_dir = settings.get(|config| config.model_dir.clone());
    let initial_device = if settings.get(|config| config.use_gpu) {
        trit::Device::Gpu
    } else {
        trit::Device::Cpu
    };
    let stt_engine = EngineSlot::default();
    stt_engine.set(
        if let Some(dir) = models::find_dir(model_spec, model_dir.as_deref()) {
            log::note(&format!(
                "{} speech model found at: {}",
                model_spec.label,
                dir.display()
            ));
            Some(Arc::new(SttEngine::new_with_device(
                &dir,
                model_spec,
                initial_device,
            )))
        } else {
            log::note(&format!(
                "{} is not downloaded. Open Settings to download it.",
                model_spec.label
            ));
            None
        },
    );

    let update_state = Arc::new(Mutex::new(UpdatePhase::Idle));
    #[cfg(target_os = "linux")]
    let restart_exe: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::new(Mutex::new(None));
    #[cfg(target_os = "linux")]
    let restart_for_loop = Arc::clone(&restart_exe);

    let (coord_tx, coord_rx) = crossbeam_channel::unbounded();
    let (_hotkey_guard, hotkey_error) = if is_preview {
        (None, None)
    } else {
        start_services(&stt_engine, &settings, &update_state, coord_tx.clone())
    };

    // One injector for delivery and for history Copy, so their clipboard
    // writes serialize on the same handle instead of racing.
    let injector = Arc::new(paste::PasteInjector::new());

    let ui_tx_for_views = (!is_preview).then(|| coord_tx.clone());

    // Preview runs keep the tray here. Live runs move it to the coordinator.
    let keep_running_on_close = !is_headless && cfg!(any(windows, target_os = "macos"));
    let tray = if keep_running_on_close
        && (!is_preview || std::env::var_os("TDT_PREVIEW_TRAY").is_some())
    {
        match SystemTray::new(
            settings.get(|config| config.auto_paste),
            &hotkey_label,
            coord_tx,
        ) {
            Ok(tray) => Some(tray),
            Err(error) => {
                log::note(&format!("Failed to create system tray: {error}"));
                None
            }
        }
    } else {
        None
    };

    let open_panel = (cfg!(target_os = "linux") && !is_preview)
        || std::env::var_os("VOICE_STT_OPEN_PANEL").is_some()
        || scene
            .as_deref()
            .is_some_and(|name| name.starts_with("panel."));

    let services = Services {
        stt_engine,
        settings,
        update: update_state,
        injector,
    };
    let mut panel_state = PanelState::new(
        #[cfg(not(target_os = "linux"))]
        hotkey_binding,
        services.clone(),
        is_preview,
        keep_running_on_close,
        ui_tx_for_views.clone(),
    );
    #[cfg(target_os = "macos")]
    {
        panel_state.hotkey_error = hotkey_error.clone();
    }
    #[cfg(target_os = "linux")]
    if hotkey_error.is_some() {
        panel_state.desktop_shortcut_changed(hotkey::ShortcutStatus::Unavailable);
    }
    let startup_error = match (config_error, hotkey_error) {
        (Some(a), Some(b)) if !a.is_empty() && a != b => Some(format!("{a} {b}")),
        (a, b) => b.or(a),
    };
    if let Some(error) = startup_error {
        panel_state.set_error(error, ErrorKind::Other);
    }

    let mut pill_state = PillState::new(
        hotkey_binding.key_labels(),
        services.stt_engine.is_some(),
        is_preview,
        ui_tx_for_views,
    );
    if let Some(name) = scene {
        if let Some((_, apply)) = PANEL_SCENES.iter().find(|(key, _)| *key == name) {
            apply(&mut panel_state);
            pill_state.reset_preview();
        } else if let Some((_, apply)) = PILL_SCENES.iter().find(|(key, _)| *key == name) {
            apply(&mut pill_state);
            panel_state.reset_preview();
        }
    } else if !is_preview {
        pill_state.status = panel_state.status.clone();
        pill_state.has_recovery = panel_state.has_recovery();
    }

    let mut spec = AppSpec::without_init("TDT", (PANEL_WIDTH, PANEL_HEIGHT), panel_view);
    spec.poll = Some(panel_poll);
    spec.scenes = PANEL_SCENES;

    let panel_opts = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .resizable(false)
        .min_size((0.0, 0.0));
    #[cfg(any(windows, target_os = "macos"))]
    let panel_opts = panel_opts
        .always_on_top(true)
        .windows(|w| w.tool_window(true));

    let mut app = App::new(spec)
        .window_options(panel_opts)
        .color_scheme(ColorScheme::Dark)
        .tab_visits_controls(true)
        .on_key_capture(panel_on_key_capture)
        .on_close_request(|s: &mut PanelState, _tx| {
            s.restore_focus_on_close = true;
            CloseResponse::Close
        })
        .on_close(|s: &mut PanelState, _tx| {
            s.on_panel_closed();
        })
        .on_quit(|s: &mut PanelState, _tx| {
            s.send_quit();
        });

    #[cfg(any(windows, target_os = "macos"))]
    {
        app = app.on_focus(|s: &mut PanelState, focused: bool, tx| {
            s.on_window_focus(focused, tx);
        });
    }
    #[cfg(target_os = "macos")]
    {
        app = app.accessory();
    }
    #[cfg(target_os = "linux")]
    {
        app = app.centered();
    }

    if !is_headless {
        if keep_running_on_close {
            app = app.keep_running();
        }
        if !open_panel {
            app = app.windowless();
        }
    }

    let pill_spec = OverlaySpec::new("tdt-pill", PILL_SURFACE_SIZE, pill_view)
        .edge(ScreenEdge::Bottom)
        .margin(PILL_BOTTOM_MARGIN)
        .align(Align::Center)
        .options(OverlayOptions {
            input: OverlayInput::Regions,
            keys: KeyPolicy::None,
            prewarm: true,
            ..Default::default()
        })
        .poll(pill_poll)
        .scenes(PILL_SCENES);

    let pill_handle = app.overlay(pill_spec, pill_state);
    let app_handle = app.handle();

    panel_state.pill_handle = Some(pill_handle.clone());
    panel_state.app_handle = Some(app_handle.clone());
    let app = app.with_state(panel_state);

    if !is_headless {
        #[cfg(any(windows, target_os = "macos"))]
        if open_panel {
            app_handle.place(
                DisplayTarget::Primary,
                OverlayPlacement::Edge {
                    edge: ScreenEdge::Bottom,
                    margin: PILL_BOTTOM_MARGIN,
                    align: Align::Center,
                    inset: 0.0,
                },
            );
        }
        if !open_panel {
            pill_handle.show();
        }
    }

    if !is_preview {
        // The pill follows the user to another virtual desktop. The check is a
        // COM call into Explorer, so it runs on its own thread: a slow Explorer
        // must not hold hotkey or dictation handling.
        #[cfg(windows)]
        let _ = std::thread::Builder::new()
            .name("tdt-vdesktop".into())
            .spawn(|| loop {
                follow_current_virtual_desktop();
                std::thread::sleep(Duration::from_millis(400));
            });

        std::thread::Builder::new()
            .name("tdt-coordinator".into())
            .spawn(move || {
                run_coordinator(
                    services,
                    &coord_rx,
                    &app_handle,
                    &pill_handle,
                    tray,
                    keep_running_on_close,
                    #[cfg(target_os = "linux")]
                    &restart_for_loop,
                );
            })
            .expect("could not start dictation coordinator");
    }

    log::note("TDT window opened successfully.");

    if let Err(err) = app.try_run() {
        let msg = format!("Failed to open TDT window: {err}");
        log::note(&msg);
        if is_headless {
            eprintln!("{msg}");
            std::process::exit(2);
        } else {
            show_error(&msg);
        }
    }

    drop(_hotkey_guard);
    drop(_instance);
    #[cfg(target_os = "linux")]
    if let Some(exe) = restart_exe.lock().take() {
        let _ = std::process::Command::new(&exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    if is_headless {
        return;
    }
    exit_now(0);
}

fn run_coordinator(
    services: Services,
    coord_rx: &Receiver<CoordEvent>,
    app_handle: &AppHandle<PanelState>,
    pill_handle: &OverlayHandle<PillState>,
    mut tray: Option<SystemTray>,
    keep_running_on_close: bool,
    #[cfg(target_os = "linux")] restart_target: &Mutex<Option<std::path::PathBuf>>,
) {
    let Services {
        stt_engine,
        settings,
        update: update_phase,
        injector,
    } = services;
    // Open the microphone on the coordinator thread so `cpal::Stream` stays on
    // its owning thread for its entire lifetime and never blocks UI startup.
    #[cfg(target_os = "linux")]
    let recorder = None;
    #[cfg(any(windows, target_os = "macos"))]
    let recorder = match AudioRecorder::new() {
        Ok(recorder) => {
            log::note(&format!("Microphone: {}", recorder.describe()));
            Some(recorder)
        }
        Err(error) => {
            let message = format!(
                "Could not start the microphone. Connect a microphone and choose Retry microphone. {error}"
            );
            dispatch_changes(
                vec![ViewChange::Error(message, ErrorKind::Microphone)],
                false,
                app_handle,
                pill_handle,
                keep_running_on_close,
            );
            None
        }
    };
    let open_panel =
        |tab, token| open_panel_ui(app_handle, pill_handle, tab, token, keep_running_on_close);
    let stt_for_tray = stt_engine.clone();
    #[cfg(any(windows, target_os = "macos"))]
    let shortcut_settings = settings.clone();
    let mut dictation = Dictation::new(recorder, stt_engine, settings, injector);
    let mut last_update = update_phase.lock().clone();

    loop {
        let poll_interval = if dictation.is_busy() {
            Duration::from_millis(25)
        } else {
            Duration::from_millis(200)
        };

        let first = match coord_rx.recv_timeout(poll_interval) {
            Ok(ev) => Some(ev),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        // Wake the hidden panel's `poll` when background update checks change phase
        // so the floating pill reflects `update_available` without waiting for a panel open.
        {
            let current_update = update_phase.lock().clone();
            if current_update != last_update {
                last_update = current_update;
                app_handle.wake();
            }
        }

        #[cfg(any(windows, target_os = "macos"))]
        {
            poll_capture_timeout();
            poll_missed_release();
            if take_show_request() {
                open_panel(SettingsTab::Stats, None);
            }
            if *update_phase.lock() == UpdatePhase::Installing {
                break;
            }
        }
        #[cfg(target_os = "linux")]
        {
            let ready_exe = match &*update_phase.lock() {
                UpdatePhase::ReadyToRestart(exe) => Some(exe.clone()),
                _ => None,
            };
            if let Some(exe) = ready_exe {
                *restart_target.lock() = Some(exe);
                break;
            }
        }

        let mut input = Vec::new();
        let mut clicked = false;
        let mut stop_requested = false;
        let mut retry_mic = false;
        let mut quitting = false;

        for event in first.into_iter().chain(coord_rx.try_iter()) {
            match event {
                CoordEvent::Hotkey(action) => match action {
                    #[cfg(any(windows, target_os = "macos"))]
                    HotkeyAction::Captured(binding) => {
                        let label = binding.display();
                        set_binding(binding);
                        let saved =
                            shortcut_settings.update(|config| config.hotkey = label.clone());
                        app_handle.update(move |panel, _| {
                            panel.shortcut_captured(binding, saved);
                        });
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    HotkeyAction::CaptureCancelled => {
                        app_handle.update(|panel, _| panel.hotkey_capturing = false);
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    HotkeyAction::PressStarted(generation) => {
                        input.push(Input::Press(generation));
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    HotkeyAction::HoldReleased { asked, generation } => {
                        input.push(Input::HoldReleased { asked, generation });
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    HotkeyAction::Toggled(asked) => input.push(Input::Toggled(asked)),
                    #[cfg(target_os = "linux")]
                    HotkeyAction::Show => {
                        open_panel(SettingsTab::Stats, None);
                    }
                    #[cfg(target_os = "linux")]
                    HotkeyAction::Toggle => input.push(Input::Toggle),
                    #[cfg(target_os = "linux")]
                    HotkeyAction::Start => input.push(Input::Start),
                    #[cfg(target_os = "linux")]
                    HotkeyAction::Stop => input.push(Input::Stop),
                    #[cfg(target_os = "linux")]
                    HotkeyAction::ShortcutStatus(status) => {
                        app_handle.update(move |panel, _| {
                            panel.desktop_shortcut_changed(status);
                        });
                    }
                    HotkeyAction::Wake => {
                        app_handle.wake();
                    }
                },

                CoordEvent::Activate { token } => {
                    let tab = if stt_for_tray.is_some() {
                        SettingsTab::Stats
                    } else {
                        SettingsTab::Settings
                    };
                    open_panel(tab, token);
                }
                CoordEvent::OpenSettings => {
                    open_panel(SettingsTab::Settings, None);
                }
                #[cfg(any(windows, target_os = "macos"))]
                CoordEvent::ToggleAutoPaste => {
                    app_handle.update(|panel, _| panel.toggle_auto_paste());
                }
                CoordEvent::CheckUpdates => {
                    app_handle.update(|panel, _| panel.check_for_update(CheckKind::Manual));
                    open_panel(SettingsTab::Settings, None);
                }
                CoordEvent::StartDictation => clicked = true,
                CoordEvent::StopDictation => stop_requested = true,
                CoordEvent::RetryMicrophone => retry_mic = true,
                CoordEvent::SyncTray {
                    status,
                    hotkey,
                    auto_paste,
                } => {
                    if let Some(tray) = tray.as_mut() {
                        tray.update(&status, &hotkey, auto_paste);
                    }
                }
                CoordEvent::Quit => {
                    quitting = true;
                }
            }
        }

        if quitting {
            break;
        }

        if retry_mic {
            let changes = dictation.retry_microphone();
            dispatch_changes(
                changes,
                false,
                app_handle,
                pill_handle,
                keep_running_on_close,
            );
        }

        let from_shortcut = !input.is_empty();
        let changes = dictation.step(input, clicked, stop_requested);
        dispatch_changes(
            changes,
            from_shortcut,
            app_handle,
            pill_handle,
            keep_running_on_close,
        );
    }
    dictation.quit();
    drop(tray);
    app_handle.quit();
}

fn open_panel_ui(
    app_handle: &AppHandle<PanelState>,
    pill_handle: &OverlayHandle<PillState>,
    tab: SettingsTab,
    activation_token: Option<String>,
    keep_running_on_close: bool,
) {
    if !app_handle.is_visible() {
        ui::window_util::capture_previous_foreground();
    }
    if keep_running_on_close {
        pill_handle.hide();
    }
    app_handle.update(move |panel, _| {
        panel.prepare_for_open(tab);
    });
    #[cfg(any(windows, target_os = "macos"))]
    app_handle.place(
        DisplayTarget::UnderPointer,
        OverlayPlacement::Edge {
            edge: ScreenEdge::Bottom,
            margin: PILL_BOTTOM_MARGIN,
            align: Align::Center,
            inset: 0.0,
        },
    );
    if let Some(token) = activation_token {
        app_handle.activate(token);
    } else {
        app_handle.open();
    }
}

fn dispatch_changes(
    changes: Vec<ViewChange>,
    from_shortcut: bool,
    app_handle: &AppHandle<PanelState>,
    pill_handle: &OverlayHandle<PillState>,
    keep_running_on_close: bool,
) {
    if changes.is_empty() {
        return;
    }

    let mut need_model = false;
    let mut close_settings = false;
    for change in &changes {
        match change {
            ViewChange::NeedModel => need_model = true,
            ViewChange::Listening {
                #[cfg(windows)]
                target,
                ..
            } => {
                close_settings = true;
                #[cfg(windows)]
                pill_handle.set_display(ui::window_util::pill_display(*target));
                #[cfg(target_os = "macos")]
                pill_handle.set_display(DisplayTarget::UnderPointer);
            }
            _ => {}
        }
    }

    let overlay = pill_handle.clone();
    app_handle.update(move |panel, tx| {
        for change in changes {
            // Start and stop on the shortcut frame. Keep the live meter and
            // asynchronous feedback independent of the key event.
            let immediate = from_shortcut
                && matches!(
                    change,
                    ViewChange::Listening { .. } | ViewChange::Transcribing { .. }
                );
            let update = panel.apply_change(change, tx);
            overlay.update(move |pill, tx| {
                update(pill, tx);
                if immediate {
                    tx.instant();
                }
            });
        }
        if close_settings && panel.keep_running_on_close {
            panel.restore_focus_on_close = true;
            tx.close_window();
        }
    });

    if close_settings && keep_running_on_close {
        pill_handle.show();
    }
    if need_model {
        open_panel_ui(
            app_handle,
            pill_handle,
            SettingsTab::Settings,
            None,
            keep_running_on_close,
        );
    }
}

fn start_services(
    stt_engine: &EngineSlot,
    settings: &Settings,
    update_state: &Arc<Mutex<UpdatePhase>>,
    sender: Sender<CoordEvent>,
) -> (Option<HotkeyListener>, Option<String>) {
    // Task Scheduler calls are slow enough to delay the first window.
    #[cfg(any(windows, target_os = "macos"))]
    std::thread::spawn(autostart::refresh_if_enabled);

    // Prewarm sound effects and remove leftover installer setups off the UI thread.
    std::thread::spawn(|| {
        update::remove_downloaded_setups();
        prewarm();
    });
    watch_default_input();

    // Load and warm the selected model while the app opens, so a short first
    // dictation does not pay the full initialization cost after release.
    // prepare() serializes with recording and retries on failure. It
    // starts before the microphone opens, so a slow device does not
    // serialize ahead of it.
    if let Some(engine) = stt_engine.get() {
        let slot = stt_engine.clone();
        std::thread::spawn(move || match engine.prepare() {
            Ok(()) => wake_loop(),
            Err(error) => {
                log::note(&format!("Could not prepare the speech model: {error}"));
                if engine.device() == trit::Device::Gpu {
                    log::note("Falling back to CPU because GPU initialization failed.");
                    let cpu_engine = Arc::new(engine.with_device(trit::Device::Cpu));
                    if slot.replace_if_same(&engine, Arc::clone(&cpu_engine)) {
                        wake_loop();
                        trit::release_memory();
                        if let Err(cpu_error) = cpu_engine.prepare() {
                            log::note(&format!(
                                "Could not prepare the CPU fallback model: {cpu_error}"
                            ));
                        } else {
                            wake_loop();
                        }
                    }
                }
            }
        });
    }

    // A failed install must not look like a working shortcut.
    #[cfg(any(windows, target_os = "macos"))]
    let listener = HotkeyListener::start(sender);
    #[cfg(target_os = "linux")]
    let listener = HotkeyListener::start(
        settings.get(|config| config.desktop_shortcut_enabled),
        sender,
    );
    let result = match listener {
        Ok(guard) => {
            // The hook installs fine at low integrity but never sees keys
            // typed into normal apps, so say why instead of failing silently.
            #[cfg(windows)]
            let error = low_rights_message();
            #[cfg(not(windows))]
            let error: Option<String> = None;
            if let Some(message) = &error {
                log::note(message);
            }
            (Some(guard), error)
        }
        Err(error) => {
            log::note(&format!("Hotkey hook failed: {error}"));
            (None, Some(error))
        }
    };

    let settings = settings.clone();
    update::start_automatic_checks(Arc::clone(update_state), move || {
        settings.get(|config| config.check_updates)
    });

    result
}

/// Ends the process without DLL and thread-local teardown. Teardown runs
/// after Windows stops every other thread, so a step that waits on one, as a
/// COM release into Explorer did, keeps a windowless TDT alive forever.
fn exit_now(code: u32) -> ! {
    // SAFETY: TerminateProcess on this process's own pseudo-handle.
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), code);
    }
    std::process::exit(code as i32)
}

/// The single-instance mutex. Setup (`packaging/tdt-setup`, `INSTANCE_MUTEX`)
/// waits on this name for TDT to quit: change both together.
#[cfg(windows)]
const INSTANCE_MUTEX: windows::core::PCWSTR = windows::core::w!("Local\\TDT-TalkDontType");
/// A second start sets this event, and the running TDT opens its panel.
#[cfg(windows)]
const SHOW_EVENT: windows::core::PCWSTR = windows::core::w!("Local\\TDT-ShowOverlay");

enum InstanceClaim {
    Owned(InstanceGuard),
    AlreadyRunning,
    Failed(String),
}

#[cfg(target_os = "linux")]
use hotkey::InstanceGuard;

#[cfg(windows)]
struct InstanceGuard {
    mutex: windows::Win32::Foundation::HANDLE,
    show_event: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // SAFETY: both handles come from `claim_instance` and are closed once, here. The slot is cleared first,
        // so `take_show_request` cannot use the event after it closes.
        unsafe {
            *show_event_slot().lock() = None;
            let _ = windows::Win32::Foundation::CloseHandle(self.show_event);
            let _ = windows::Win32::Foundation::CloseHandle(self.mutex);
        }
    }
}

#[cfg(windows)]
fn show_event_slot() -> &'static Mutex<Option<isize>> {
    static SLOT: Mutex<Option<isize>> = Mutex::new(None);
    &SLOT
}

#[cfg(windows)]
fn take_show_request() -> bool {
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;
    // The lock stays held, so `InstanceGuard::drop` cannot close the event mid-call.
    let slot = show_event_slot().lock();
    let Some(raw) = *slot else {
        return false;
    };
    // SAFETY: the slot holds the event until `InstanceGuard::drop` clears it under this
    // lock, so the handle is open. A zero timeout only reads the event state.
    unsafe { WaitForSingleObject(HANDLE(raw as _), 0) == WAIT_OBJECT_0 }
}

#[cfg(windows)]
fn signal_running_instance() {
    use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
    // SAFETY: the name is a static null-terminated string, and the opened handle is closed after use.
    unsafe {
        if let Ok(handle) = OpenEventW(EVENT_MODIFY_STATE, false, SHOW_EVENT) {
            let _ = SetEvent(handle);
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
    }
}

/// Windows starts an exe at low integrity when the file carries a low-rights
/// label (files saved into a folder with that label inherit it). A low process
/// cannot read keys from, or paste into, normal apps.
#[cfg(windows)]
fn low_rights_message() -> Option<String> {
    if integrity::own()? >= integrity::MEDIUM {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    Some(format!(
        "Windows started TDT with low rights, so the shortcut and auto-paste cannot reach \
         other apps. The TDT.exe file has a low-rights label. Run this in PowerShell, then \
         start TDT again: icacls \"{}\" /setintegritylevel M",
        exe.display()
    ))
}

#[cfg(windows)]
fn claim_instance() -> InstanceClaim {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::{CreateEventW, CreateMutexW};

    // SAFETY: Win32 object calls with static names. Each handle is closed on every failure path or owned
    // by the returned guard.
    unsafe {
        // CreateMutexW's wrapper does not surface ERROR_ALREADY_EXISTS.
        // Open the existing object first so a second launch cannot start
        // another speech worker.
        if let Ok(existing) = windows::Win32::System::Threading::OpenMutexW(
            windows::Win32::System::Threading::SYNCHRONIZATION_ACCESS_RIGHTS(0x00100000),
            false,
            INSTANCE_MUTEX,
        ) {
            let _ = windows::Win32::Foundation::CloseHandle(existing);
            signal_running_instance();
            return InstanceClaim::AlreadyRunning;
        }
        match CreateMutexW(None, true, INSTANCE_MUTEX) {
            Ok(mutex) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = windows::Win32::Foundation::CloseHandle(mutex);
                    signal_running_instance();
                    InstanceClaim::AlreadyRunning
                } else {
                    match CreateEventW(None, false, false, SHOW_EVENT) {
                        Ok(show_event) => {
                            *show_event_slot().lock() = Some(show_event.0 as isize);
                            InstanceClaim::Owned(InstanceGuard { mutex, show_event })
                        }
                        Err(error) => {
                            let _ = windows::Win32::Foundation::CloseHandle(mutex);
                            InstanceClaim::Failed(format!("Could not start TDT: {error}"))
                        }
                    }
                }
            }
            Err(error) => InstanceClaim::Failed(format!("Could not start TDT: {error}")),
        }
    }
}

#[cfg(target_os = "linux")]
fn claim_instance() -> InstanceClaim {
    match hotkey::claim_instance() {
        Ok(Some(guard)) => InstanceClaim::Owned(guard),
        Ok(None) => InstanceClaim::AlreadyRunning,
        Err(error) => InstanceClaim::Failed(error.to_string()),
    }
}

#[cfg(target_os = "macos")]
struct InstanceGuard {
    _file: std::fs::File,
    lock_path: std::path::PathBuf,
}

#[cfg(target_os = "macos")]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

#[cfg(target_os = "macos")]
fn show_signal_path() -> std::path::PathBuf {
    std::env::temp_dir().join("tdt-show-overlay.flag")
}

#[cfg(target_os = "macos")]
fn take_show_request() -> bool {
    let path = show_signal_path();
    if path.exists() {
        let _ = std::fs::remove_file(path);
        true
    } else {
        false
    }
}

#[cfg(target_os = "macos")]
fn claim_instance() -> InstanceClaim {
    use std::os::fd::AsRawFd;
    let lock_path = std::env::temp_dir().join("tdt-talkdonttype.lock");
    let file = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(error) => return InstanceClaim::Failed(format!("Could not start TDT: {error}")),
    };
    // SAFETY: `flock` operates on a valid file descriptor owned by `file`.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 };
    if locked {
        let _ = std::fs::remove_file(show_signal_path());
        InstanceClaim::Owned(InstanceGuard {
            _file: file,
            lock_path,
        })
    } else {
        let _ = std::fs::write(show_signal_path(), b"1");
        InstanceClaim::AlreadyRunning
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn lock_working_directory() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = std::env::set_current_dir(dir);
        }
    }
}

#[cfg(target_os = "linux")]
fn show_error(message: &str) {
    eprintln!("{message}");
}

#[cfg(target_os = "macos")]
fn show_error(message: &str) {
    eprintln!("TDT error: {message}");
    let escaped = message.replace('\\', "\\\\").replace('"', "\\\"");
    let _ = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(format!(
            "display alert \"TDT\" message \"{escaped}\" as critical"
        ))
        .status();
}

#[cfg(windows)]
fn show_error(message: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    // SAFETY: MessageBoxW gets owned strings that outlive the call.
    unsafe {
        let _ = MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from("TDT"),
            MB_OK | MB_ICONERROR,
        );
    }
}
