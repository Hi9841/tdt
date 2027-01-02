//! macOS platform helpers for foreground app tracking, focus restoration,
//! and reduced-motion detection.

use crate::target::{activate_pid, frontmost_pid};
use core_graphics::display::{CGDisplay, CGRect};
use core_graphics::event::CGEvent;
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::NSWorkspace;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

pub const PANEL_WIDTH: f32 = 400.0;
pub const PANEL_HEIGHT: f32 = 540.0;
pub const PILL_BOTTOM_MARGIN: f32 = 40.0;

pub fn primary_panel_origin() -> (f64, f64) {
    panel_origin(CGDisplay::main().bounds())
}

pub fn panel_origin_under_pointer() -> (f64, f64) {
    panel_origin(pointer_display().unwrap_or_else(CGDisplay::main).bounds())
}

fn pointer_display() -> Option<CGDisplay> {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()?;
    let point = CGEvent::new(source).ok()?.location();
    CGDisplay::active_displays()
        .ok()?
        .into_iter()
        .map(CGDisplay::new)
        .find(|display| display.bounds().contains(&point))
}

// Rune's edge placement reapplies the viewport size during a scale change.
// Move only the origin in global points so a stale 1x size cannot halve the panel on Retina.
fn panel_origin(bounds: CGRect) -> (f64, f64) {
    (
        bounds.origin.x + (bounds.size.width - f64::from(PANEL_WIDTH)) / 2.0,
        bounds.origin.y + bounds.size.height - f64::from(PANEL_HEIGHT + PILL_BOTTOM_MARGIN),
    )
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use core_graphics::display::{CGPoint, CGSize};

    #[test]
    fn panel_stays_bottom_centered_in_global_display_points() {
        for (x, y, w, h, expected) in [
            (0.0, 0.0, 1728.0, 1117.0, (664.0, 537.0)),
            (-1920.0, 0.0, 1920.0, 1080.0, (-1160.0, 500.0)),
            (0.0, -1080.0, 1920.0, 1080.0, (760.0, -580.0)),
        ] {
            let bounds = CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h));
            assert_eq!(panel_origin(bounds), expected);
        }
    }
}
