//! Shared visual tokens. Every surface pulls from here.
//!
//! One black theme, after Aqua Voice: black surfaces, zinc hairlines, white
//! text, and one blue accent. Errors take the only other strong color.

use rune::tok::{Family, TextStyle};
use rune::{Color, Cursor, Cx, HelpLook};
pub const R_WINDOW: f32 = 18.0;
pub const R_SECTION: f32 = 12.0;
pub const R_CHIP: f32 = 8.0;
pub const PAD: f32 = 12.0;
pub const GAP_SECTION: f32 = 12.0;
pub const GAP_TIGHT: f32 = 6.0;
pub fn raised() -> Color {
    Color::srgb(0x18181b)
}

pub fn edge() -> Color {
    Color::srgb(0x27272a)
}

pub fn edge_strong() -> Color {
    Color::srgb(0x3f3f46)
}

pub fn text() -> Color {
    Color::srgb(0xfafafa)
}

pub fn muted() -> Color {
    Color::srgb(0xa1a1aa)
}

pub fn subtle() -> Color {
    Color::srgb(0x71717a)
}

pub fn soft() -> Color {
    Color::srgba(0xffffff9e)
}

pub fn accent() -> Color {
    Color::srgb(0x3b7ddd)
}

pub fn accent_hover() -> Color {
    Color::srgb(0x5a93e6)
}

pub fn link() -> Color {
    Color::srgb(0x8ab8f5)
}

pub fn warning() -> Color {
    Color::srgb(0xf6c177)
}

pub fn danger() -> Color {
    Color::srgb(0xfca5a5)
}

pub fn success() -> Color {
    Color::srgb(0x7edbb3)
}

pub fn well() -> Color {
    Color::srgba(0xffffff0f)
}

pub fn chip() -> Color {
    Color::srgba(0xffffff24)
}

pub fn hover() -> Color {
    Color::srgba(0xffffff1f)
}

pub fn pressed() -> Color {
    Color::srgba(0xffffff2c)
}

pub fn rest_bg() -> Color {
    Color::srgba(0x000000a3)
}

pub fn rest_edge() -> Color {
    Color::srgba(0x9ca3af99)
}

pub const TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(22.0);
pub const LABEL: TextStyle = TextStyle::new(14.0, 500.0).lh(18.0);
pub const ROW_TITLE: TextStyle = TextStyle::new(13.0, 500.0).lh(18.0);
pub const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(18.0);
pub const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
pub const LABEL_SM: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);
pub const STAT_VALUE: TextStyle = TextStyle::new(18.0, 600.0).lh(24.0);
pub const META: TextStyle = TextStyle::new(12.0, 400.0)
    .family(Family::SystemMono)
    .lh(16.0);
pub const KEYCAP: TextStyle = TextStyle::new(11.0, 500.0).lh(14.0);
pub const PILL_LABEL: TextStyle = TextStyle::new(13.5, 500.0).lh(20.0);
pub const PILL_SNIPPET: TextStyle = TextStyle::new(13.5, 400.0).lh(20.0);
pub const PILL_CHIP: TextStyle = TextStyle::new(12.0, 500.0).lh(20.0);
pub const PILL_META: TextStyle = TextStyle::new(12.0, 400.0)
    .family(Family::SystemMono)
    .lh(20.0);
pub const PILL_LIMIT: TextStyle = TextStyle::new(11.0, 500.0)
    .family(Family::SystemMono)
    .lh(14.0);
pub const ALERT_TITLE: TextStyle = TextStyle::new(13.0, 600.0).lh(18.0);

/// Applies shared defaults for TDT's Rune windows and overlays.
pub fn apply_window_defaults<S>(cx: &mut Cx<S>) {
    cx.foreground(text());
    cx.focus_ring(2.0, 1.0, Color::WHITE);
    cx.press_cursor(Cursor::Pointer);
    cx.keyboard_focus_only();
    cx.help_look(
        HelpLook::system(true)
            .fill(raised())
            .ink(text())
            .ring(1.0, edge_strong())
            .radius(6.0)
            .padding(8.0, 5.0)
            .font(CAPTION),
    );
}
