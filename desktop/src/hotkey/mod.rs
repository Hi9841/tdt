#[cfg(windows)]
pub mod hook;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
pub mod hook;
#[cfg(any(windows, target_os = "macos"))]
pub use hook::{
    begin_capture, current_binding, end_capture, input_held, note_user_typed, poll_capture_timeout,
    poll_missed_release, set_binding, typed_generation, user_typed_since, wake_loop, HotkeyAction,
    HotkeyBinding, HotkeyListener,
};

#[cfg(any(target_os = "linux", test))]
pub mod gnome;
#[cfg(any(target_os = "linux", test))]
mod press;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
pub use portal::{ShortcutRequest, ShortcutStatus};
