//! Clipboard delivery is common to all platforms. Only typing needs native code.
#[cfg(windows)]
mod injector;
#[cfg(target_os = "macos")]
mod macos;

use arboard::Clipboard;
use parking_lot::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// Where the delivery time went, for the log.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeliverySteps {
    pub copy: Duration,
    pub focus: Duration,
    pub typing: Duration,
    /// When the OS accepted the final input. The target may render it later.
    #[cfg(any(windows, target_os = "macos"))]
    pub typed_at: Option<Instant>,
}

impl std::fmt::Display for DeliverySteps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "copy {}, focus {}, insert {}",
            self.copy.as_millis(),
            self.focus.as_millis(),
            self.typing.as_millis()
        )
    }
}

/// How the text got into the app.
#[cfg(any(windows, target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inserted {
    /// In one paste. The text is on the clipboard already.
    #[cfg(windows)]
    Pasted,
    /// As key events.
    Typed,
}

#[derive(Debug, PartialEq)]
pub enum DeliveryOutcome {
    Copied,
    #[cfg(any(windows, target_os = "macos"))]
    Inserted(Inserted),
    /// The text is in the app, but the clipboard did not take it.
    #[cfg(any(windows, target_os = "macos"))]
    PastedNotCopied(String),
    #[cfg(any(windows, target_os = "macos"))]
    CopiedFallback(NotTyped),
}

/// Why the text is on the clipboard but not in the app.
#[cfg(any(windows, target_os = "macos"))]
#[derive(Debug, PartialEq)]
pub enum NotTyped {
    /// A key or mouse button went down while TDT was finishing.
    UserTyped,
    /// The operating system does not permit typing into the target.
    Elevated,
    /// The app is gone or did not get focus.
    NoFocus(&'static str),
    /// The app received only part of the text.
    Partial(String),
}

#[cfg(any(windows, target_os = "macos"))]
impl NotTyped {
    /// What the pill tells the user.
    pub fn notice(&self) -> String {
        let paste = if cfg!(target_os = "macos") {
            "Cmd+V"
        } else {
            "Ctrl+V"
        };
        match self {
            Self::UserTyped => "You typed while TDT was finishing. The final text is on the clipboard.".into(),
            #[cfg(target_os = "macos")]
            Self::Elevated => "TDT needs Accessibility permission to type into other apps. Press Cmd+V to paste the text.".into(),
            #[cfg(windows)]
            Self::Elevated => "This app runs as administrator, so Windows does not let TDT type into it. Press Ctrl+V to paste the text.".into(),
            Self::NoFocus(_) => format!(
                "TDT could not go back to the app. Click in the app and press {paste} to paste the text."
            ),
            Self::Partial(_) => format!(
                "Copied. Could not insert all text. Check the destination before pasting with {paste}."
            ),
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
impl std::fmt::Display for NotTyped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UserTyped => f.write_str("the user typed"),
            #[cfg(windows)]
            Self::Elevated => f.write_str("the app runs as administrator"),
            #[cfg(target_os = "macos")]
            Self::Elevated => f.write_str("Accessibility permission is not granted"),
            Self::NoFocus(detail) => f.write_str(detail),
            Self::Partial(detail) => f.write_str(detail),
        }
    }
}

pub struct PasteInjector {
    clipboard: Mutex<Option<Clipboard>>,
}

impl PasteInjector {
    pub fn new() -> Self {
        let clipboard = Clipboard::new().ok();
        Self {
            clipboard: Mutex::new(clipboard),
        }
    }

    pub fn copy_to_clipboard(&self, text: &str) -> Result<(), String> {
        // Keep the transcript on the clipboard after delivery.
        let mut last_err = String::new();
        for _ in 0..4 {
            let mut guard = self.clipboard.lock();
            if guard.is_none() {
                *guard = Clipboard::new().ok();
            }

            if let Some(ref mut cb) = *guard {
                match cb.set_text(text) {
                    Ok(_) => return Ok(()),
                    Err(e) => {
                        last_err = format!("Clipboard error: {e}");
                        // Another app can hold the clipboard for a moment.
                        *guard = None;
                    }
                }
            } else {
                last_err = "Failed to open system clipboard".to_string();
            }
            drop(guard);
            thread::sleep(Duration::from_millis(25));
        }
        Err(last_err)
    }

    pub fn copy_timed(&self, text: &str, steps: &mut DeliverySteps) -> Result<(), String> {
        let started = Instant::now();
        let copied = self.copy_to_clipboard(text);
        steps.copy = started.elapsed();
        copied
    }
}
