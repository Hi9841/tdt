//! macOS platform helpers for foreground app tracking, focus restoration,
//! and reduced-motion detection.

use crate::target::{activate_pid, frontmost_pid};
use objc2_app_kit::NSWorkspace;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

pub const PANEL_WIDTH: f32 = 400.0;
pub const PANEL_HEIGHT: f32 = 540.0;
pub const PILL_BOTTOM_MARGIN: f32 = 40.0;

static PREVIOUS_APP_PID: Mutex<Option<i32>> = Mutex::new(None);
static LAST_EXTERNAL_PID: AtomicI32 = AtomicI32::new(0);

pub fn capture_previous_foreground() {
    if let Some(pid) = frontmost_external_pid() {
        LAST_EXTERNAL_PID.store(pid, Ordering::Relaxed);
        *PREVIOUS_APP_PID.lock() = Some(pid);
    }
}

pub fn restore_previous_foreground() {
    let Some(pid) = PREVIOUS_APP_PID.lock().take() else {
        return;
    };
    let own_pid = std::process::id() as i32;
    if frontmost_pid() == Some(own_pid) {
        activate_pid(pid);
    }
}

pub fn dictation_target_window() -> Option<isize> {
    if let Some(pid) = frontmost_external_pid() {
        LAST_EXTERNAL_PID.store(pid, Ordering::Relaxed);
        return Some(pid as isize);
    }
    if let Some(pid) = *PREVIOUS_APP_PID.lock() {
        return Some(pid as isize);
    }
    let last = LAST_EXTERNAL_PID.load(Ordering::Relaxed);
    (last > 0).then_some(last as isize)
}

pub fn client_animations_enabled() -> bool {
    let workspace = NSWorkspace::sharedWorkspace();
    !workspace.accessibilityDisplayShouldReduceMotion()
}

fn frontmost_external_pid() -> Option<i32> {
    let own = std::process::id() as i32;
    frontmost_pid().filter(|&pid| pid > 0 && pid != own)
}
