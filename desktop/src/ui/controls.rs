//! Reusable Rune controls styled to TDT's dark theme.

use crate::ui::theme;
use rune::{col, el, icon, row, text, Beat, Color, Cursor, El, Icon, Sequence, Tx};

const BUTTON_HEIGHT: f32 = 28.0;

pub static ICON_SETTINGS: Icon = Icon {
    name: "settings",
    view: 24.0,
    body: r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_X: Icon = Icon {
    name: "x",
    view: 24.0,
    body: r#"<path d="M18 6 6 18M6 6l12 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_CHECK: Icon = Icon {
    name: "check",
    view: 24.0,
    body: r#"<path d="M20 6 9 17l-5-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_COPY: Icon = Icon {
    name: "copy",
    view: 24.0,
    body: r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_TRASH: Icon = Icon {
    name: "trash-2",
    view: 24.0,
    body: r#"<path d="M3 6h18M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2M10 11v6M14 11v6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_MIC: Icon = Icon {
    name: "mic",
    view: 24.0,
    body: r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M19 10v2a7 7 0 0 1-14 0v-2M12 19v3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_ALIGN_LEFT: Icon = Icon {
    name: "align-left",
    view: 24.0,
    body: r#"<path d="M15 12H3M17 18H3M21 6H3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_TIMER: Icon = Icon {
    name: "timer",
    view: 24.0,
    body: r#"<path d="M10 2h4M12 14l3-3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="14" r="8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_ALERT_TRIANGLE: Icon = Icon {
    name: "alert-triangle",
    view: 24.0,
    body: r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M12 9v4M12 17h.01" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_INFO: Icon = Icon {
    name: "info",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="10" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M12 16v-4M12 8h.01" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_CHECK_CIRCLE: Icon = Icon {
    name: "check-circle",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="10" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="m9 12 2 2 4-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_ALERT_CIRCLE: Icon = Icon {
    name: "alert-circle",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="10" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M12 8v4M12 16h.01" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Use the render clock so the same frame is reproducible in a capture.
/// Rune samples the three tracks without a poll and holds the first pose
/// under Reduce Motion.
pub fn pulsing_dots(color: Color) -> El {
    const PULSE: &[Beat] = &[
        Beat::new(0.0).opacity(0.55),
        Beat::new(0.12).easing(theme::EASE_OUT),
        Beat::new(0.36).opacity(0.35).easing(theme::EASE_IN_OUT),
        Beat::new(0.54).opacity(0.55).easing(theme::EASE_IN_OUT),
    ];
    let mut dots = row().size(15.0, 12.0).gap(3.0).center();
    for delay in [0.0, 0.18, 0.36] {
        dots = dots.child(
            el().size(3.0, 3.0)
                .radius(1.5)
                .fill(color)
                .sequence(Sequence::new(PULSE).delay(delay).repeating()),
        );
    }
    dots
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Success,
    Danger,
}

/// Pointer feedback stays on the hit target. Keyboard and accessibility
/// activations apply the resulting state in the same frame.
pub fn pressable<S: 'static>(control: El, action: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    control
        .cursor(Cursor::Pointer)
        .press_scale(0.97)
        .press_motion(theme::PRESS, theme::EXIT)
        .hover_motion(theme::EXIT, theme::EXIT)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            if tx.press_clicks() == 0 {
                tx.instant();
            } else {
                tx.motion_curve(theme::ENTER);
            }
            action(s, tx);
        })
}

pub fn button<S: 'static>(
    key: impl rune::IntoMemoKey,
    label: impl Into<String>,
    variant: ButtonVariant,
    disabled: bool,
    loading: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let label_str: String = label.into();
    let (fill, hover_fill, press_fill, border, ink) = match variant {
        ButtonVariant::Primary => (
            theme::accent(),
            theme::accent_hover(),
            theme::accent().alpha(0.85),
            None,
            theme::text(),
        ),
        ButtonVariant::Secondary => (
            theme::well(),
            theme::hover(),
            theme::pressed(),
            Some(theme::edge_strong()),
            theme::text(),
        ),
        ButtonVariant::Ghost => (
            Color::TRANSPARENT,
            theme::hover(),
            theme::pressed(),
            None,
            theme::text(),
        ),
        ButtonVariant::Danger => (
            theme::danger().alpha(0.16),
            theme::danger().alpha(0.24),
            theme::danger().alpha(0.32),
            Some(theme::danger().alpha(0.35)),
            theme::danger(),
        ),
    };

    let mut btn = row()
        .key(key)
        .role("button")
        .label(label_str.clone())
        .h(BUTTON_HEIGHT)
        .px(12.0)
        .gap(6.0)
        .center()
        .radius(BUTTON_HEIGHT / 2.0)
        .fill(fill);

    if let Some(border_color) = border {
        btn = btn.border(1.0, border_color);
    }

    if loading {
        btn = btn.child(pulsing_dots(ink));
    }
    btn = btn.child(text(label_str).font(theme::LABEL_SM).color(ink));

    if disabled {
        btn.opacity(if loading { 0.7 } else { 0.45 }).disabled(true)
    } else {
        pressable(
            btn.focusable(true)
                .hover_fill(hover_fill)
                .press_fill(press_fill),
            on_press,
        )
    }
}

pub fn secondary_button<S: 'static>(
    key: impl rune::IntoMemoKey,
    label: impl Into<String>,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    button(key, label, ButtonVariant::Secondary, false, false, on_press)
}

pub fn ghost_button<S: 'static>(
    key: impl rune::IntoMemoKey,
    label: impl Into<String>,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    button(key, label, ButtonVariant::Ghost, false, false, on_press)
}

pub fn danger_button<S: 'static>(
    key: impl rune::IntoMemoKey,
    label: impl Into<String>,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    button(key, label, ButtonVariant::Danger, false, false, on_press)
}

pub fn icon_button<S: 'static>(
    key: impl rune::IntoMemoKey,
    glyph: &'static Icon,
    tip: &'static str,
    ink: Color,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    pressable(
        row()
            .key(key)
            .role("button")
            .label(tip)
            .help(tip)
            .size(BUTTON_HEIGHT, BUTTON_HEIGHT)
            .center()
            .radius(BUTTON_HEIGHT / 2.0)
            .fill(Color::TRANSPARENT)
            .hover_fill(theme::hover())
            .press_fill(theme::pressed())
            .focusable(true),
        on_press,
    )
    .child(icon(glyph, 14.0).color(ink))
}

/// Visual switch track and sliding knob.
pub fn switch_visual(key: &str, on: bool) -> El {
    let knob = el()
        .key(format!("{key}/knob"))
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(theme::text())
        .absolute(if on { 18.0 } else { 2.0 }, 2.0)
        .frame_motion(theme::SLIDE);
    el().key(format!("{key}/track"))
        .size(theme::TRAILING_SLOT, 20.0)
        .radius(10.0)
        .fill(if on {
            theme::accent()
        } else {
            theme::edge_strong()
        })
        .child(knob)
}

/// Interactive pill segmented control (Stats / Settings).
pub fn segmented_tabs<S: 'static>(
    key: &'static str,
    active_index: usize,
    labels: &[(&'static str, &'static str)],
    on_select: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    let mut track = row()
        .key(key)
        .role("tablist")
        .h(BUTTON_HEIGHT)
        .padding(2.0)
        .gap(2.0)
        .center_y()
        .radius(BUTTON_HEIGHT / 2.0)
        .fill(theme::well())
        .border(1.0, theme::edge());

    for (idx, &(seg_key, label)) in labels.iter().enumerate() {
        let active = idx == active_index;
        let handler = on_select.clone();
        let mut tab = pressable(
            row()
                .key(format!("{key}/{seg_key}"))
                .role("tab")
                .label(label)
                .checked(active)
                .focusable(true)
                .h(BUTTON_HEIGHT - 4.0)
                .px(12.0)
                .center()
                .radius((BUTTON_HEIGHT - 4.0) / 2.0)
                .press_fill(theme::pressed()),
            move |s: &mut S, tx: &mut Tx| {
                tx.instant();
                handler(s, idx, tx)
            },
        );

        if active {
            tab = tab
                .fill(theme::raised())
                .border(1.0, theme::edge_strong())
                .child(text(label).font(theme::LABEL_SM).color(theme::text()));
        } else {
            tab = tab
                .fill(Color::TRANSPARENT)
                .hover_fill(theme::hover())
                .child(text(label).font(theme::LABEL_SM).color(theme::muted()));
        }
        track = track.child(tab);
    }

    track
}

pub fn progress_bar(key: &'static str, done: u64, total: u64) -> El {
    let fraction = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    el().key(key)
        .role("progressbar")
        .w_full()
        .h(6.0)
        .radius(3.0)
        .fill(theme::well())
        .clip_rounded(3.0)
        .child(
            el().key(format!("{key}/fill"))
                .w_frac(fraction)
                .h_full()
                .radius(3.0)
                .fill(theme::accent())
                .frame_motion(theme::PRESS),
        )
}

pub fn inline_message(severity: Severity, message: impl Into<String>) -> El {
    let (accent, glyph) = match severity {
        Severity::Info => (theme::link(), &ICON_INFO),
        Severity::Success => (theme::success(), &ICON_CHECK_CIRCLE),
        Severity::Danger => (theme::danger(), &ICON_ALERT_CIRCLE),
    };
    row()
        .w_full()
        .items_start()
        .gap(8.0)
        .px(theme::CONTENT_INSET)
        .py(8.0)
        .radius(theme::R_CHIP)
        .fill(accent.alpha(0.10))
        .border(1.0, accent.alpha(0.28))
        .child(el().pt(1.0).child(icon(glyph, 14.0).color(accent)))
        .child(
            text(message.into())
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .font(theme::CAPTION)
                .color(theme::text().alpha(0.92)),
        )
}

pub fn recovery_alert<S: 'static>(
    message: String,
    show_retry: bool,
    on_retry: impl Fn(&mut S, &mut Tx) + 'static,
    on_dismiss: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let accent = theme::warning();
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .center_y()
                .gap(6.0)
                .child(icon(&ICON_ALERT_TRIANGLE, 14.0).color(accent))
                .child(
                    text("Action needed")
                        .font(theme::ALERT_TITLE)
                        .color(theme::text()),
                ),
        )
        .child(icon_button(
            "dismiss_recovery",
            &ICON_X,
            "Dismiss",
            theme::muted(),
            on_dismiss,
        ));

    let mut card = col()
        .key("recovery_alert")
        .role("alert")
        .w_full()
        .gap(6.0)
        .px(theme::CONTENT_INSET)
        .py(8.0)
        .radius(theme::R_SECTION)
        .fill(accent.alpha(0.10))
        .border(1.0, accent.alpha(0.32))
        .child(header)
        .child(
            text(message)
                .w_full()
                .wrap()
                .font(theme::CAPTION)
                .color(theme::text().alpha(0.90)),
        );

    if show_retry {
        card = card.child(row().w_full().pt(2.0).child(secondary_button(
            "retry_microphone",
            "Retry microphone",
            on_retry,
        )));
    }

    card
}

/// Content on a section card that is not a row, aligned with the row text.
pub fn inset(child: El) -> El {
    el().w_full().px(theme::ROW_PAD_X).py(4.0).child(child)
}

pub fn group_label(title: impl Into<String>) -> El {
    text(title.into())
        .font(theme::LABEL_SM)
        .color(theme::muted())
}

/// A titled group of settings: the title, then the rows on one card, with a
/// hairline between rows.
pub struct Section {
    title: String,
    children: Vec<(El, bool)>,
}

pub fn section(title: impl Into<String>) -> Section {
    Section {
        title: title.into(),
        children: Vec::new(),
    }
}

impl Section {
    pub fn row(mut self, element: El) -> Self {
        self.children.push((element, true));
        self
    }

    pub fn rows(mut self, elements: impl IntoIterator<Item = El>) -> Self {
        self.children
            .extend(elements.into_iter().map(|element| (element, true)));
        self
    }

    /// Content that belongs to the row above it (a message, a progress bar):
    /// no hairline between them.
    pub fn note(mut self, element: El) -> Self {
        self.children.push((element, false));
        self
    }

    pub fn build(self) -> El {
        let mut card = col()
            .w_full()
            .padding(theme::CARD_PAD)
            .radius(theme::R_SECTION)
            .fill(theme::raised())
            .border(1.0, theme::edge());

        for (index, (element, divided)) in self.children.into_iter().enumerate() {
            if index > 0 && divided {
                card = card.child(
                    el().w_full()
                        .h(1.0)
                        .px(theme::ROW_PAD_X)
                        .my(2.0)
                        .child(el().w_full().h(1.0).fill(theme::edge())),
                );
            }
            card = card.child(element);
        }

        col()
            .w_full()
            .gap(6.0)
            .child(el().pl(theme::CONTENT_INSET).child(group_label(self.title)))
            .child(card)
    }
}

/// One figure on the stats page: a short label, the value, and a matching icon.
pub fn stat_tile(label: impl Into<String>, value: impl Into<String>, glyph: &'static Icon) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .px(theme::CONTENT_INSET)
        .py(8.0)
        .radius(theme::R_CHIP)
        .fill(theme::well())
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(4.0)
                .child(
                    text(label.into())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(theme::CAPTION)
                        .color(theme::muted()),
                )
                .child(icon(glyph, 14.0).color(theme::subtle())),
        )
        .child(
            text(value.into())
                .font(theme::STAT_VALUE)
                .color(theme::text()),
        )
}

pub fn line_row(title: impl Into<String>, caption: impl Into<String>, trailing: El) -> El {
    row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(12.0)
        .px(theme::ROW_PAD_X)
        .py(8.0)
        .radius(theme::R_CHIP)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.into())
                        .w_full()
                        .wrap()
                        .font(theme::ROW_TITLE)
                        .color(theme::text()),
                )
                .child(
                    text(caption.into())
                        .w_full()
                        .wrap()
                        .font(theme::CAPTION)
                        .color(theme::muted()),
                ),
        )
        .child(trailing)
}

/// Interactive setting row whose whole area triggers `on_press`.
pub fn clickable_row<S: 'static>(
    key: impl rune::IntoMemoKey,
    title: impl Into<String>,
    caption: impl Into<String>,
    trailing: El,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let title_str = title.into();
    pressable(
        line_row(title_str.clone(), caption, trailing)
            .key(key)
            .role("button")
            .label(title_str)
            .focusable(true)
            .fill(Color::TRANSPARENT)
            .hover_fill(theme::hover())
            .press_fill(theme::pressed()),
        on_press,
    )
}

/// Whole-row switch setting: clicking anywhere on the row toggles the switch.
pub fn switch_row<S: 'static>(
    key: &'static str,
    title: impl Into<String>,
    caption: impl Into<String>,
    on: bool,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    clickable_row(key, title, caption, switch_visual(key, on), on_toggle)
        .role("switch")
        .checked(on)
}

/// Flat keycaps, one for each label.
pub fn keycap_row(keys: impl IntoIterator<Item = String>) -> El {
    let mut strip = row().center_y().gap(4.0);
    for key in keys {
        strip = strip.child(
            row()
                .center()
                .h(18.0)
                .px(5.0)
                .radius(4.5)
                .fill(theme::chip())
                .child(text(key).font(theme::KEYCAP).color(theme::text())),
        );
    }
    strip
}
