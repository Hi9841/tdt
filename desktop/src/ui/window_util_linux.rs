//! Linux platform helpers for panel sizing and file opening.

pub const PANEL_WIDTH: f32 = 440.0;
pub const PANEL_HEIGHT: f32 = 580.0;
pub const PILL_BOTTOM_MARGIN: f32 = 32.0;

pub fn capture_previous_foreground() {}
pub fn restore_previous_foreground() {}

pub fn client_animations_enabled() -> bool {
    true
}

pub fn dictation_target_window() -> Option<isize> {
    None
}
