pub const PANEL_WIDTH: i32 = 440;
pub const PANEL_HEIGHT: i32 = 580;

pub fn open_file(path: &std::path::Path) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map_err(|error| error.to_string())
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
}

pub fn client_animations_enabled() -> bool {
    true
}

pub fn set_pill_hit_rect(_: (f32, f32, f32, f32)) {}
pub fn set_window_mode(_: bool) {}
pub fn move_pill_to_screen_of(_: Option<isize>) {}
pub fn dictation_target_window() -> Option<isize> {
    None
}
