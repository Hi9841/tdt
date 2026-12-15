//! Shared visual tokens. Every surface pulls from here.
//!
//! One black theme, after Aqua Voice: black surfaces, zinc hairlines, white
//! text, and one blue accent. Errors take the only other strong color.

use rune::tok::{Family, TextStyle};
use rune::{Color, Cursor, Curve, Cx, Easing, HelpLook};
pub const R_WINDOW: f32 = 18.0;
pub const R_SECTION: f32 = 12.0;
pub const R_CHIP: f32 = 8.0;
// Panel grid (logical points, 400 wide). The frame and card boxes run from
// x=12 to 388. Title, tabs and close share y=26, close centres at x=374.
// Body text, dividers and trailing controls run from x=24 to 376. Rune paints
// borders inside the box. Only the card and row padding consume layout space.
// History actions centre at x=362, settings marks and tracks at x=358.
// Centre each trailing control on the whole title/caption stack, including
// wrapped lines. The overlay centres on x=198 with a fixed bottom at y=90.
pub const PAD: f32 = 12.0;
pub const CARD_PAD: f32 = 4.0;
pub const ROW_PAD_X: f32 = 8.0;
pub const CONTENT_INSET: f32 = CARD_PAD + ROW_PAD_X;
pub const TRAILING_SLOT: f32 = 36.0;

pub const EASE_OUT: Easing = Easing::cubic(0.23, 1.0, 0.32, 1.0);
pub const EASE_IN_OUT: Easing = Easing::cubic(0.77, 0.0, 0.175, 1.0);
pub const PRESS: Curve = Curve::tween(0.16, EASE_OUT);
pub const ENTER: Curve = Curve::tween(0.18, EASE_OUT);
pub const EXIT: Curve = Curve::tween(0.11, EASE_OUT);
pub const SLIDE: Curve = Curve::tween(0.16, EASE_IN_OUT);
// Hold content until the expanding capsule can contain its outer edges.
pub const MESSAGE_REVEAL: f32 = 0.085;
pub const WAVE_REVEAL: f32 = 0.07;
pub const ENTRY_SCALE: f32 = 0.93;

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
            .delay(0.4)
            .skip_delay(0.35)
            .fill(raised())
            .ink(text())
            .ring(1.0, edge_strong())
            .radius(6.0)
            .padding(8.0, 5.0)
            .font(CAPTION),
    );
}

#[cfg(test)]
mod tests {
    use super::{EASE_IN_OUT, EASE_OUT};

    #[test]
    fn press_responds_early_and_slide_stays_between_endpoints() {
        assert!(EASE_OUT.eval(0.25) > 0.6);
        assert!(EASE_IN_OUT.eval(0.25) < 0.2);
        for curve in [EASE_OUT, EASE_IN_OUT] {
            let mut last = 0.0;
            for step in 0..=100 {
                let value = curve.eval(step as f32 / 100.0);
                assert!((last..=1.0).contains(&value));
                last = value;
            }
            assert_eq!(last, 1.0);
        }
    }
}
