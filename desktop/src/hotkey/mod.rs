#[cfg(windows)]
pub mod hook;
#[cfg(windows)]
pub use hook::{
    begin_capture, current_binding, end_capture, input_held, note_user_typed, poll_capture_timeout,
    poll_missed_release, set_binding, typed_generation, user_typed_since, wake_loop, HotkeyAction,
    HotkeyBinding, HotkeyListener,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
pub use portal::{ShortcutRequest, ShortcutStatus};
