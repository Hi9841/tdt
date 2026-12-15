#[cfg(any(windows, target_os = "macos"))]
mod shortcut;
#[cfg(any(windows, target_os = "macos"))]
pub use shortcut::*;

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
