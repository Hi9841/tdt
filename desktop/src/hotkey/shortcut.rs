//! Shortcut state shared by the Windows hook and the macOS event tap.

#[cfg_attr(windows, path = "hook.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
mod platform;
pub use platform::{input_held, HotkeyListener};

use crate::CoordEvent;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    PressStarted {
        asked: Instant,
        generation: u64,
    },
    /// A hold came up. The `Instant` is the key-up: a hold asks the take to
    /// stop when the user lets go.
    HoldReleased {
        asked: Instant,
        generation: u64,
    },
    /// A short tap. The `Instant` is the key-down: a tap that stops a take
    /// asks to stop when the user presses it, not when the key comes up.
    Toggled(Instant),
    Captured(HotkeyBinding),
    CaptureCancelled,
    /// No key: a tray click or a click on the pill asks the UI loop to run now.
    Wake,
}

/// A press longer than this records until release instead of toggling.
const HOLD_THRESHOLD: Duration = Duration::from_millis(350);

/// A rebind request that is left unanswered stops listening for keys after
/// this long, so a forgotten capture cannot swallow the keyboard.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(6);

/// Virtual-key codes of the side mouse buttons (XBUTTON1 and XBUTTON2).
const VK_MOUSE4: u16 = 0x05;
const VK_MOUSE5: u16 = 0x06;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
}

impl HotkeyBinding {
    pub const DEFAULT: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        win: false,
        vk: 0xBA,
    };

    pub fn parse(raw: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut vk = None;
        for part in raw.split('+') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" => alt = true,
                "shift" => shift = true,
                "win" | "windows" | "super" | "meta" => win = true,
                #[cfg(target_os = "macos")]
                "cmd" | "command" => win = true,
                other => vk = parse_vk(other),
            }
        }
        let binding = Self {
            ctrl,
            alt,
            shift,
            win,
            vk: vk?,
        };
        binding.is_valid().then_some(binding)
    }

    /// The text of the shortcut in the settings file and on the screen, such as `Ctrl+;`.
    pub fn display(self) -> String {
        self.key_labels().join("+")
    }

    /// The modifiers, then the key, each as the keycap shows it.
    pub fn key_labels(self) -> Vec<String> {
        let (alt, meta) = if cfg!(target_os = "macos") {
            ("Option", "Cmd")
        } else {
            ("Alt", "Win")
        };
        let mut parts: Vec<_> = [
            (self.ctrl, "Ctrl"),
            (self.alt, alt),
            (self.shift, "Shift"),
            (self.win, meta),
        ]
        .into_iter()
        .filter(|(active, _)| *active)
        .map(|(_, label)| label.to_owned())
        .collect();
        parts.push(vk_label(self.vk));
        parts
    }

    pub fn is_valid(self) -> bool {
        if self.vk == 0 || self.vk == 0x1B || crate::keys::is_modifier(self.vk) {
            return false;
        }
        let has_mod = self.ctrl || self.alt || self.shift || self.win;
        let is_function = (0x70..=0x87).contains(&self.vk);
        has_mod || is_function || self.is_mouse()
    }

    /// Mouse 4 and Mouse 5, the side buttons. Other mouse buttons stay free.
    pub fn is_mouse(self) -> bool {
        matches!(self.vk, VK_MOUSE4 | VK_MOUSE5)
    }
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self::DEFAULT
    }
}

static BINDING: Mutex<HotkeyBinding> = Mutex::new(HotkeyBinding::DEFAULT);
static CAPTURE: AtomicBool = AtomicBool::new(false);
static CAPTURE_START: Mutex<Option<Instant>> = Mutex::new(None);
static PRESS_START: Mutex<Option<Instant>> = Mutex::new(None);
static SENDER: Mutex<Option<Sender<CoordEvent>>> = Mutex::new(None);

pub fn set_binding(binding: HotkeyBinding) {
    if binding.is_valid() {
        *BINDING.lock() = binding;
        // The mark is for the key of the binding before.
        SHORTCUT_DOWN.store(false, Ordering::SeqCst);
    }
}

/// The shortcut key is down from a press that TDT kept from the apps. TDT
/// keeps the repeats of the key and its key-up from the apps too. A hold that
/// ends with the modifier up first gave the repeats of the key to the app:
/// the app got characters that the user did not type, and TDT then did not
/// type the text, because a key went down.
static SHORTCUT_DOWN: AtomicBool = AtomicBool::new(false);

pub fn current_binding() -> HotkeyBinding {
    *BINDING.lock()
}

pub fn begin_capture() {
    // A press was possibly still active; never leave the app thinking it is.
    if PRESS_START.lock().take().is_some() {
        send_action(hold_released());
    }
    *CAPTURE_START.lock() = Some(Instant::now());
    CAPTURE.store(true, Ordering::SeqCst);
}

pub fn end_capture() {
    *CAPTURE_START.lock() = None;
    CAPTURE.store(false, Ordering::SeqCst);
}

/// Cancel an abandoned capture from the application poll loop. Keyboard hooks
/// only run when a key changes, so relying on the hook alone would leave the
/// settings UI in capture mode forever when the user walks away.
pub fn poll_capture_timeout() {
    if CAPTURE.load(Ordering::SeqCst) && capture_expired() {
        cancel_capture();
    }
}

fn capture_expired() -> bool {
    CAPTURE_START
        .lock()
        .is_some_and(|start| start.elapsed() >= CAPTURE_TIMEOUT)
}

/// Ends the wait of the UI loop. Its idle tick is slow, and a click must
/// not wait for it.
pub fn wake_loop() {
    send_action(HotkeyAction::Wake);
}

/// A lock screen can consume key-up. A released modifier also ends the hold.
pub fn poll_missed_release() {
    if PRESS_START.lock().is_none() {
        return;
    }
    finish_if_released(platform::modifiers_down());
}

fn finish_if_released((ctrl, alt, shift, win): (bool, bool, bool, bool)) {
    let binding = current_binding();
    if (binding.ctrl && !ctrl)
        || (binding.alt && !alt)
        || (binding.shift && !shift)
        || (binding.win && !win)
    {
        finish_press();
    }
}

fn capture_key(vk: u16, down: bool, modifiers: impl FnOnce() -> (bool, bool, bool, bool)) -> bool {
    if capture_expired() {
        cancel_capture();
        return false;
    }
    if down && vk == 0x1B {
        cancel_capture();
        return true;
    }
    if crate::keys::is_modifier(vk) {
        return false;
    }
    if down {
        finish_capture(vk, modifiers());
    }
    true
}

fn cancel_capture() {
    end_capture();
    send_action(HotkeyAction::CaptureCancelled);
}

fn register_listener(sender: Sender<CoordEvent>) -> Result<(), String> {
    let mut slot = SENDER.lock();
    if slot.is_some() {
        return Err("Hotkey listener is already running.".into());
    }
    *slot = Some(sender);
    Ok(())
}

fn send_action(action: HotkeyAction) {
    if let Some(ref sender) = *SENDER.lock() {
        // Unbounded, so this never waits inside the hook. The receiving
        // loop wakes at once instead of at its next poll.
        let _ = sender.try_send(CoordEvent::Hotkey(action));
    }
}

// The upper bits count key events. The lower 16 bits hold the latest key.
static TYPED_EVENT: AtomicU64 = AtomicU64::new(0);

pub fn typed_generation() -> u64 {
    TYPED_EVENT.load(Ordering::SeqCst) >> 16
}

pub fn note_user_typed(vk: u16) {
    let _ = TYPED_EVENT.try_update(Ordering::SeqCst, Ordering::SeqCst, |event| {
        Some(((event & !0xffff).wrapping_add(1 << 16)) | u64::from(vk))
    });
}

pub fn user_typed_since(generation: u64) -> Option<u16> {
    let event = TYPED_EVENT.load(Ordering::SeqCst);
    (event >> 16 != generation).then_some(event as u16)
}

/// Keys the hook saw go down and not up. Keys that a program sent are not here.
static PHYSICAL_DOWN: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

/// The shortcut went down. Key repeat sends more downs; only the first counts.
fn start_press() {
    let mut start_guard = PRESS_START.lock();
    if start_guard.is_none() {
        let asked = Instant::now();
        *start_guard = Some(asked);
        send_action(HotkeyAction::PressStarted {
            asked,
            generation: typed_generation(),
        });
    }
}

/// A valid capture replaces the shortcut. An invalid one, such as a lone
/// letter, ends capture instead of swallowing input until the timeout.
fn finish_capture(vk: u16, (ctrl, alt, shift, win): (bool, bool, bool, bool)) {
    let captured = HotkeyBinding {
        ctrl,
        alt,
        shift,
        win,
        vk,
    };
    end_capture();
    if captured.is_valid() {
        set_binding(captured);
        send_action(HotkeyAction::Captured(captured));
    } else {
        send_action(HotkeyAction::CaptureCancelled);
    }
}

fn finish_press() {
    let Some(start) = PRESS_START.lock().take() else {
        return;
    };
    let action = if start.elapsed() > HOLD_THRESHOLD {
        hold_released()
    } else {
        HotkeyAction::Toggled(start)
    };
    send_action(action);
}

fn hold_released() -> HotkeyAction {
    HotkeyAction::HoldReleased {
        asked: Instant::now(),
        generation: typed_generation(),
    }
}

/// The keys whose name is not their character: the label that the keycap
/// shows, then each name that the settings file can use for the key.
const KEY_NAMES: &[(u16, &str, &[&str])] = &[
    (VK_MOUSE4, "Mouse 4", &["mouse4", "xbutton1"]),
    (VK_MOUSE5, "Mouse 5", &["mouse5", "xbutton2"]),
    (0x08, "Backspace", &["backspace"]),
    (0x09, "Tab", &["tab"]),
    (0x0D, "Enter", &["enter", "return"]),
    (0x20, "Space", &["space"]),
    (0xBA, ";", &[";", "semicolon"]),
    (0xBB, "=", &["=", "plus", "equal"]),
    (0xBC, ",", &[",", "comma"]),
    (0xBD, "-", &["-", "minus"]),
    (0xBE, ".", &[".", "period", "dot"]),
    (0xBF, "/", &["/", "slash"]),
    (0xC0, "`", &["`", "grave"]),
    (0xDB, "[", &["["]),
    (0xDC, "\\", &["\\", "backslash"]),
    (0xDD, "]", &["]"]),
    (0xDE, "'", &["'", "quote"]),
];

fn parse_vk(token: &str) -> Option<u16> {
    let lower = token.trim().to_ascii_lowercase().replace(' ', "");
    if let Some((vk, ..)) = KEY_NAMES
        .iter()
        .find(|(_, _, names)| names.contains(&lower.as_str()))
    {
        return Some(*vk);
    }
    if let Some(num) = lower.strip_prefix('f') {
        let n: u16 = num.parse().ok()?;
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    let mut chars = lower.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii_alphanumeric() => Some(ch.to_ascii_uppercase() as u16),
        _ => None,
    }
}

fn vk_label(vk: u16) -> String {
    if let Some((_, label, _)) = KEY_NAMES.iter().find(|(key, ..)| *key == vk) {
        return (*label).to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => format!("Vk{vk:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_press_carries_the_original_key_down_time() {
        let (tx, rx) = crossbeam_channel::unbounded();
        register_listener(tx).expect("test shortcut listener");
        start_press();
        start_press();
        let start = PRESS_START.lock().take();
        *SENDER.lock() = None;
        let Ok(CoordEvent::Hotkey(HotkeyAction::PressStarted { asked, .. })) = rx.try_recv() else {
            panic!("missing key-down event");
        };
        assert_eq!(Some(asked), start);
        assert!(rx.is_empty(), "key repeat must not reset the stop time");
    }

    #[test]
    fn shortcut_labels_round_trip() {
        for raw in [
            "Ctrl+;",
            "F24",
            "Mouse 4",
            "Ctrl+Alt+Shift+Win+D",
            "Control+Space",
        ] {
            let binding = HotkeyBinding::parse(raw).unwrap();
            assert_eq!(HotkeyBinding::parse(&binding.display()), Some(binding));
        }
        for raw in ["A", "Ctrl", "F25", "Ctrl+Escape"] {
            assert_eq!(HotkeyBinding::parse(raw), None);
        }
    }

    #[test]
    fn hold_release_distinguishes_keys_typed_during_and_after_recording() {
        let at_press = typed_generation();
        note_user_typed(0x41);
        let HotkeyAction::HoldReleased { generation, .. } = hold_released() else {
            unreachable!();
        };
        assert_eq!(user_typed_since(at_press), Some(0x41));
        assert_eq!(user_typed_since(generation), None);

        note_user_typed(0x42);
        assert_eq!(user_typed_since(generation), Some(0x42));
    }
}
