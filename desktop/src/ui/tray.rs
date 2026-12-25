use super::hud::HudStatus;
use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::CoordEvent;

pub struct SystemTray {
    tray: Tray,
    recording: bool,
    auto_paste: bool,
    last_tooltip: String,
}

impl SystemTray {
    pub fn new(
        auto_paste_enabled: bool,
        hotkey_label: &str,
        sender: crossbeam_channel::Sender<CoordEvent>,
    ) -> Result<Self, String> {
        let icon = app_icon()?;
        let initial_tooltip = format!("TDT. Shortcut {hotkey_label}. Click to open.");
        let spec = TraySpec::new("io.github.hi9841.tdt", "TDT", icon)
            .tooltip(initial_tooltip.clone())
            .menu_on_primary_click(false)
            .menu(build_menu(false, auto_paste_enabled));

        let tray = Tray::new(spec, move |event| {
            let command = match event {
                TrayEvent::Activate { token } => CoordEvent::Activate { token },
                TrayEvent::Menu(id) => match id.as_str() {
                    "open" => CoordEvent::Activate { token: None },
                    "settings" => CoordEvent::OpenSettings,
                    "stop" => CoordEvent::StopDictation,
                    #[cfg(any(windows, target_os = "macos"))]
                    "auto_paste" => CoordEvent::ToggleAutoPaste,
                    "updates" => CoordEvent::CheckUpdates,
                    "quit" => CoordEvent::Quit,
                    _ => return,
                },
                _ => return,
            };
            let _ = sender.send(command);
        })
        .map_err(|err| format!("Failed to build tray icon: {err}"))?;

        Ok(Self {
            tray,
            recording: false,
            auto_paste: auto_paste_enabled,
            last_tooltip: initial_tooltip,
        })
    }

    pub fn update(&mut self, status: &HudStatus, hotkey: &str, auto_paste: bool) {
        let recording = matches!(status, HudStatus::Listening { .. });
        if self.recording != recording || self.auto_paste != auto_paste {
            self.recording = recording;
            self.auto_paste = auto_paste;
            self.tray.set_menu(build_menu(recording, auto_paste));
        }

        // A tooltip change is a call to Explorer, and a slow Explorer can hold
        // a worker loop. Update tooltips only between takes.
        let Some(tooltip) = status_tooltip(status, hotkey) else {
            return;
        };
        if tooltip != self.last_tooltip {
            self.tray.set_tooltip(tooltip.clone());
            self.last_tooltip = tooltip;
        }
    }
}

fn build_menu(recording: bool, auto_paste_enabled: bool) -> Vec<TrayItem> {
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = auto_paste_enabled;

    let mut items = vec![
        TrayItem::action("open", "Open TDT"),
        TrayItem::action("settings", "Open settings"),
        TrayItem::action("stop", "Stop recording").enabled(recording),
        TrayItem::Separator,
    ];
    #[cfg(any(windows, target_os = "macos"))]
    items.push(TrayItem::check(
        "auto_paste",
        "Auto-paste into the focused app",
        auto_paste_enabled,
    ));
    items.push(TrayItem::action("updates", "Check for updates"));
    items.push(TrayItem::Separator);
    items.push(TrayItem::action("quit", "Quit TDT"));
    items
}

fn app_icon() -> Result<TrayIcon, String> {
    static ICON_PNG: &[u8] = include_bytes!("../../assets/orb.png");
    let icon = TrayIcon::from_png(ICON_PNG)
        .map_err(|error| format!("Failed to decode the app icon: {error}"))?;
    #[cfg(target_os = "macos")]
    let icon = icon.point_size(18.0, 18.0);
    Ok(icon)
}

fn status_tooltip(status: &HudStatus, hotkey: &str) -> Option<String> {
    let text = match status {
        HudStatus::Idle => format!("TDT. Ready. Shortcut {hotkey}. Click to open."),
        HudStatus::Listening { .. } | HudStatus::Transcribing { .. } => return None,
        HudStatus::Success {
            text,
            auto_pasted,
            latency_ms,
            ..
        } => format!(
            "TDT. {} {}: {text}",
            if *auto_pasted { "Inserted" } else { "Copied" },
            crate::ui::text::format_latency_ms(*latency_ms)
        ),
        HudStatus::NoSpeech { .. } => "TDT. No speech detected. Try again or open settings.".into(),
        HudStatus::Error { message } => format!("TDT. {message}"),
    };
    // NOTIFYICONDATAW reserves 128 UTF-16 units including its terminator.
    let mut units = 0;
    Some(
        text.chars()
            .take_while(|ch| {
                let len = ch.len_utf16();
                if units + len > 127 {
                    return false;
                }
                units += len;
                true
            })
            .collect(),
    )
}
