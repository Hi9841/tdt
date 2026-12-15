//! Direct GNOME shortcut management through `gsettings` custom keybindings.
//!
//! GNOME's `GlobalShortcuts` portal has inconsistent support across desktop
//! releases (missing `ConfigureShortcuts` before GNOME 51, broken responses on
//! GNOME 48, and no dialog on GNOME 46). Writing a custom keybinding under
//! `org.gnome.settings-daemon.plugins.media-keys` uses the exact same backend as
//! GNOME Settings > Keyboard > Custom Shortcuts and takes effect immediately on
//! both Wayland and X11.

use std::path::Path;

#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(target_os = "linux")]
const MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
#[cfg(target_os = "linux")]
const CUSTOM_KEYBINDING_SCHEMA: &str =
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
#[cfg(target_os = "linux")]
const CUSTOM_KEYBINDINGS_KEY: &str = "custom-keybindings";
pub const TDT_KEYBINDING_PATH: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/tdt/";
#[cfg(target_os = "linux")]
const TDT_KEYBINDING_NAME: &str = "TDT Dictation";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GnomeShortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    /// Canonical GTK/X11 keysym name, such as `"semicolon"`, `"d"`, `"space"`, or `"F8"`.
    pub keysym: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCapture {
    /// Only a modifier or lock key was pressed; keep waiting for the main key.
    ModifierOnly,
    /// A valid shortcut was captured.
    Valid(GnomeShortcut),
    /// A non-modifier key without a required modifier (or an unsupported key).
    Invalid,
}

impl GnomeShortcut {
    pub fn from_rune_key(event: &rune::KeyEvent) -> KeyCapture {
        use rune::Key;
        let ctrl = event.mods.ctrl || (cfg!(not(target_os = "macos")) && event.mods.cmd);
        let alt = event.mods.alt;
        let shift = event.mods.shift;
        let super_key = event.mods.logo;
        let name: std::borrow::Cow<'_, str> = match &event.key {
            Key::Modifier { .. } | Key::CapsLock | Key::NumLock | Key::ScrollLock => {
                return KeyCapture::ModifierOnly;
            }
            Key::Command(' ') => "space".into(),
            Key::Command(ch) => ch.to_string().into(),
            Key::Text(s) if s == " " => "space".into(),
            Key::Text(s) => s.as_str().into(),
            Key::Enter => "enter".into(),
            Key::Tab => "tab".into(),
            Key::Backspace => "backspace".into(),
            Key::Delete => "delete".into(),
            Key::Insert => "insert".into(),
            Key::Home => "home".into(),
            Key::End => "end".into(),
            Key::PageUp => "pageup".into(),
            Key::PageDown => "pagedown".into(),
            Key::Up => "up".into(),
            Key::Down => "down".into(),
            Key::Left => "left".into(),
            Key::Right => "right".into(),
            Key::Pause => "pause".into(),
            Key::Function(n) => format!("f{n}").into(),
            _ => return KeyCapture::Invalid,
        };
        Self::from_key_name(ctrl, alt, shift, super_key, &name)
    }

    pub fn from_key_name(
        ctrl: bool,
        alt: bool,
        shift: bool,
        super_key: bool,
        key: &str,
    ) -> KeyCapture {
        let lower = key.trim().to_ascii_lowercase();
        if lower.is_empty() || is_modifier_key(&lower) {
            return KeyCapture::ModifierOnly;
        }
        if lower == "escape" {
            return KeyCapture::Invalid;
        }
        let Some(keysym) = key_name_to_gtk_keysym(&lower) else {
            return KeyCapture::Invalid;
        };
        let binding = Self {
            ctrl,
            alt,
            shift,
            super_key,
            keysym,
        };
        if binding.is_valid() {
            KeyCapture::Valid(binding)
        } else {
            KeyCapture::Invalid
        }
    }

    pub fn is_valid(&self) -> bool {
        if self.keysym.is_empty() || self.keysym.eq_ignore_ascii_case("escape") {
            return false;
        }
        let has_mod = self.ctrl || self.alt || self.shift || self.super_key;
        has_mod || function_number(&self.keysym).is_some()
    }

    /// Formats as a GTK accelerator string, such as `"<Control>semicolon"`.
    pub fn to_gtk_accel(&self) -> String {
        let mut accel = String::new();
        if self.ctrl {
            accel.push_str("<Control>");
        }
        if self.alt {
            accel.push_str("<Alt>");
        }
        if self.shift {
            accel.push_str("<Shift>");
        }
        if self.super_key {
            accel.push_str("<Super>");
        }
        accel.push_str(&self.keysym);
        accel
    }

    /// Parses a GTK accelerator string stored in GNOME gsettings.
    pub fn from_gtk_accel(raw: &str) -> Option<Self> {
        let mut rest = raw.trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("disabled") {
            return None;
        }
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut super_key = false;
        while let Some(after_open) = rest.strip_prefix('<') {
            let close = after_open.find('>')?;
            let tag = &after_open[..close];
            match tag.to_ascii_lowercase().as_str() {
                "control" | "ctrl" | "primary" => ctrl = true,
                "alt" | "mod1" => alt = true,
                "shift" => shift = true,
                "super" | "meta" | "mod4" | "hyper" => super_key = true,
                _ => return None,
            }
            rest = &after_open[close + 1..];
        }
        let keysym = normalize_gtk_keysym(rest)?;
        let binding = Self {
            ctrl,
            alt,
            shift,
            super_key,
            keysym,
        };
        binding.is_valid().then_some(binding)
    }

    /// Individual keycap labels, matching the Windows Settings display.
    pub fn key_labels(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.super_key {
            parts.push("Super".to_string());
        }
        parts.push(keysym_label(&self.keysym));
        parts
    }

    pub fn display(&self) -> String {
        self.key_labels().join("+")
    }
}

fn is_modifier_key(lower: &str) -> bool {
    matches!(
        lower,
        "control"
            | "control_l"
            | "control_r"
            | "ctrl"
            | "shift"
            | "shift_l"
            | "shift_r"
            | "alt"
            | "alt_l"
            | "alt_r"
            | "meta"
            | "meta_l"
            | "meta_r"
            | "super"
            | "super_l"
            | "super_r"
            | "hyper_l"
            | "hyper_r"
            | "iso_level3_shift"
            | "iso_level5_shift"
            | "mode_switch"
            | "caps_lock"
            | "num_lock"
            | "scroll_lock"
    )
}

// Rune key name, GTK keysym, and keycap label.
const NAMED_KEYS: &[(&str, &str, &str)] = &[
    (";", "semicolon", ";"),
    (":", "colon", ":"),
    (",", "comma", ","),
    (".", "period", "."),
    ("<", "less", "<"),
    (">", "greater", ">"),
    ("/", "slash", "/"),
    ("?", "question", "?"),
    ("'", "apostrophe", "'"),
    ("\"", "quotedbl", "\""),
    ("[", "bracketleft", "["),
    ("{", "braceleft", "{"),
    ("]", "bracketright", "]"),
    ("}", "braceright", "}"),
    ("\\", "backslash", "\\"),
    ("|", "bar", "|"),
    ("`", "grave", "`"),
    ("~", "asciitilde", "~"),
    ("-", "minus", "-"),
    ("_", "underscore", "_"),
    ("=", "equal", "="),
    ("+", "plus", "+"),
    ("!", "exclam", "!"),
    ("@", "at", "@"),
    ("#", "numbersign", "#"),
    ("$", "dollar", "$"),
    ("%", "percent", "%"),
    ("^", "asciicircum", "^"),
    ("&", "ampersand", "&"),
    ("*", "asterisk", "*"),
    ("(", "parenleft", "("),
    (")", "parenright", ")"),
    ("space", "space", "Space"),
    ("enter", "Return", "Enter"),
    ("tab", "Tab", "Tab"),
    ("backspace", "BackSpace", "Backspace"),
    ("delete", "Delete", "Delete"),
    ("insert", "Insert", "Insert"),
    ("home", "Home", "Home"),
    ("end", "End", "End"),
    ("pageup", "Page_Up", "Page Up"),
    ("pagedown", "Page_Down", "Page Down"),
    ("up", "Up", "Up"),
    ("down", "Down", "Down"),
    ("left", "Left", "Left"),
    ("right", "Right", "Right"),
    ("pause", "Pause", "Pause"),
];

fn function_number(key: &str) -> Option<u8> {
    key.strip_prefix(['F', 'f'])?
        .parse()
        .ok()
        .filter(|n| (1..=24).contains(n))
}

fn simple_keysym(key: &str) -> Option<String> {
    if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(key.to_ascii_lowercase());
    }
    function_number(key).map(|n| format!("F{n}"))
}

fn key_name_to_gtk_keysym(lower: &str) -> Option<String> {
    let key = if lower == "return" { "enter" } else { lower };
    simple_keysym(key).or_else(|| {
        NAMED_KEYS
            .iter()
            .find(|(name, _, _)| *name == key)
            .map(|(_, symbol, _)| symbol.to_string())
    })
}

fn normalize_gtk_keysym(raw: &str) -> Option<String> {
    let key = raw.trim();
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some(simple_keysym(key).unwrap_or_else(|| key.to_owned()))
}

fn keysym_label(keysym: &str) -> String {
    if keysym.len() == 1 {
        return keysym.to_ascii_uppercase();
    }
    NAMED_KEYS
        .iter()
        .find(|(_, symbol, _)| symbol.eq_ignore_ascii_case(keysym))
        .map_or_else(|| keysym.to_owned(), |(_, _, label)| label.to_string())
}

/// Formats the command executed by GNOME when the custom keybinding fires.
pub fn toggle_command(exe: &Path) -> Result<String, String> {
    let raw = exe
        .to_str()
        .filter(|path| !path.is_empty() && !path.chars().any(char::is_control))
        .ok_or("Move TDT to a path with valid UTF-8 to set a GNOME shortcut.")?;
    let safe = raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_'));
    if safe {
        Ok(format!("{raw} --toggle"))
    } else {
        let escaped = raw.replace('\'', r"'\''");
        Ok(format!("'{escaped}' --toggle"))
    }
}

/// Returns true when a GNOME custom keybinding command invokes `tdt --toggle`.
pub fn command_is_tdt_toggle(command: &str) -> bool {
    let Some(tokens) = split_shell_words(command) else {
        return false;
    };
    let [program, flag] = tokens.as_slice() else {
        return false;
    };
    if flag != "--toggle" {
        return false;
    }
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("tdt"))
}

fn split_shell_words(input: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_ascii_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(c);
                }
                if !closed {
                    return None;
                }
            }
            '"' => {
                in_word = true;
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    if c == '\\' {
                        let next = chars.next()?;
                        if matches!(next, '"' | '\\' | '$' | '`') {
                            current.push(next);
                        } else {
                            current.push('\\');
                            current.push(next);
                        }
                    } else {
                        current.push(c);
                    }
                }
                if !closed {
                    return None;
                }
            }
            '\\' => {
                in_word = true;
                current.push(chars.next()?);
            }
            c => {
                in_word = true;
                current.push(c);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

/// Parses a `gsettings get` GVariant string array such as `@as []` or `['a', 'b']`.
pub fn parse_gvariant_string_array(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed == "@as []" || trimmed == "[]" {
        return Ok(Vec::new());
    }
    let body = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("Unexpected gsettings array: {trimmed}"))?;
    let mut items = Vec::new();
    let mut chars = body.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        let Some(quote) = chars.next() else {
            break;
        };
        if quote != '\'' && quote != '"' {
            return Err(format!("Unexpected token in gsettings array: {trimmed}"));
        }
        let mut item = String::new();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == quote {
                closed = true;
                break;
            }
            if ch == '\\' {
                let escaped = chars
                    .next()
                    .ok_or_else(|| format!("Unterminated escape in gsettings array: {trimmed}"))?;
                item.push(escaped);
            } else {
                item.push(ch);
            }
        }
        if !closed {
            return Err(format!("Unterminated string in gsettings array: {trimmed}"));
        }
        items.push(item);
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            Some(',') => {
                chars.next();
            }
            None => break,
            Some(_) => return Err(format!("Expected comma in gsettings array: {trimmed}")),
        }
    }
    Ok(items)
}

/// Formats paths as a GVariant string array accepted by `gsettings set`.
pub fn format_gvariant_string_array(items: &[String]) -> String {
    if items.is_empty() {
        return "@as []".to_string();
    }
    let quoted: Vec<String> = items
        .iter()
        .map(|item| {
            let escaped = item.replace('\\', r"\\").replace('\'', r"\'");
            format!("'{escaped}'")
        })
        .collect();
    format!("[{}]", quoted.join(", "))
}

/// Parses a single GVariant string printed by `gsettings get`, such as `'TDT'`.
pub fn parse_gvariant_string(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(quote) = trimmed.chars().next().filter(|c| *c == '\'' || *c == '"') {
        if let Some(inner) = trimmed
            .strip_prefix(quote)
            .and_then(|s| s.strip_suffix(quote))
        {
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                } else {
                    out.push(ch);
                }
            }
            return out;
        }
    }
    trimmed.to_string()
}

/// Computes the target keybinding path, the updated `custom-keybindings` list,
/// and any superseded duplicate TDT paths to clear.
pub fn plan_apply_paths(
    existing: &[String],
    tdt_paths: &[String],
) -> (String, Vec<String>, Vec<String>) {
    let target = TDT_KEYBINDING_PATH.to_string();
    let mut duplicates = Vec::new();
    let mut updated = Vec::with_capacity(existing.len() + 1);
    let mut has_target = false;
    for path in existing {
        if path == &target {
            if !has_target {
                updated.push(path.clone());
                has_target = true;
            }
        } else if tdt_paths.iter().any(|candidate| candidate == path) {
            duplicates.push(path.clone());
        } else {
            updated.push(path.clone());
        }
    }
    if !has_target {
        updated.push(target.clone());
    }
    (target, updated, duplicates)
}

/// Computes the remaining `custom-keybindings` list and removed TDT paths.
pub fn plan_disable_paths(existing: &[String], tdt_paths: &[String]) -> (Vec<String>, Vec<String>) {
    let mut remaining = Vec::with_capacity(existing.len());
    let mut removed = Vec::new();
    for path in existing {
        if path == TDT_KEYBINDING_PATH || tdt_paths.iter().any(|candidate| candidate == path) {
            removed.push(path.clone());
        } else {
            remaining.push(path.clone());
        }
    }
    (remaining, removed)
}

#[cfg(target_os = "linux")]
pub fn is_available() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop
        .split(':')
        .any(|part| part.eq_ignore_ascii_case("gnome"))
    {
        return false;
    }
    Command::new("gsettings")
        .arg("list-schemas")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .is_some_and(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line.trim() == MEDIA_KEYS_SCHEMA)
        })
}

#[cfg(target_os = "linux")]
fn gsettings_get(schema: &str, key: &str) -> Result<String, String> {
    let output = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .map_err(|error| format!("Could not run gsettings: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "gsettings get {schema} {key} failed: {}",
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(target_os = "linux")]
fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<(), String> {
    let output = Command::new("gsettings")
        .args(["set", schema, key, value])
        .output()
        .map_err(|error| format!("Could not run gsettings: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "gsettings set {schema} {key} failed: {}",
            stderr.trim()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn custom_schema(path: &str) -> String {
    format!("{CUSTOM_KEYBINDING_SCHEMA}:{path}")
}

#[cfg(target_os = "linux")]
fn find_tdt_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|path| {
            if path.as_str() == TDT_KEYBINDING_PATH {
                return true;
            }
            gsettings_get(&custom_schema(path), "command")
                .ok()
                .map(|raw| parse_gvariant_string(&raw))
                .is_some_and(|cmd| command_is_tdt_toggle(&cmd))
        })
        .cloned()
        .collect()
}

#[cfg(target_os = "linux")]
pub fn read_current() -> Result<Option<GnomeShortcut>, String> {
    let raw_list = gsettings_get(MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS_KEY)?;
    let paths = parse_gvariant_string_array(&raw_list)?;
    let tdt_paths = find_tdt_paths(&paths);
    let preferred = tdt_paths
        .iter()
        .find(|path| path.as_str() == TDT_KEYBINDING_PATH)
        .or_else(|| tdt_paths.first());
    let Some(path) = preferred else {
        return Ok(None);
    };
    let schema = custom_schema(path);
    let binding_raw = gsettings_get(&schema, "binding")?;
    let binding = GnomeShortcut::from_gtk_accel(&parse_gvariant_string(&binding_raw));
    if path.as_str() == TDT_KEYBINDING_PATH && binding.is_some() {
        if let Ok(exe) = std::env::current_exe() {
            if let Ok(expected_cmd) = toggle_command(&exe) {
                let stored_cmd = gsettings_get(&schema, "command")
                    .ok()
                    .map(|raw| parse_gvariant_string(&raw));
                if stored_cmd.as_deref() != Some(expected_cmd.as_str()) {
                    let _ = gsettings_set(&schema, "command", &expected_cmd);
                }
            }
        }
    }
    Ok(binding)
}

#[cfg(target_os = "linux")]
pub fn apply_shortcut(shortcut: &GnomeShortcut) -> Result<(), String> {
    if !shortcut.is_valid() {
        return Err("Include Ctrl, Alt, Shift, Super, or use a function key.".into());
    }
    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not locate TDT for the shortcut: {error}"))?;
    let command = toggle_command(&exe)?;
    let raw_list = gsettings_get(MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS_KEY)?;
    let existing = parse_gvariant_string_array(&raw_list)?;
    let tdt_paths = find_tdt_paths(&existing);
    let (target, updated, duplicates) = plan_apply_paths(&existing, &tdt_paths);

    // Clear any older manual `tdt --toggle` custom binding first so GNOME never
    // treats the new binding as conflicting with the old slot.
    for dup in &duplicates {
        let _ = gsettings_set(&custom_schema(dup), "binding", "");
    }

    let target_schema = custom_schema(&target);
    gsettings_set(&target_schema, "name", TDT_KEYBINDING_NAME)?;
    gsettings_set(&target_schema, "command", &command)?;
    gsettings_set(&target_schema, "binding", &shortcut.to_gtk_accel())?;
    gsettings_set(
        MEDIA_KEYS_SCHEMA,
        CUSTOM_KEYBINDINGS_KEY,
        &format_gvariant_string_array(&updated),
    )?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn disable_shortcut() -> Result<(), String> {
    let raw_list = gsettings_get(MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS_KEY)?;
    let existing = parse_gvariant_string_array(&raw_list)?;
    let tdt_paths = find_tdt_paths(&existing);
    let (remaining, removed) = plan_disable_paths(&existing, &tdt_paths);
    for path in &removed {
        let _ = gsettings_set(&custom_schema(path), "binding", "");
    }
    if !removed.is_empty() {
        gsettings_set(
            MEDIA_KEYS_SCHEMA,
            CUSTOM_KEYBINDINGS_KEY,
            &format_gvariant_string_array(&remaining),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystrokes_convert_to_gtk_accelerators_and_round_trip() {
        let cases = [
            (
                (true, false, false, false, ";"),
                "<Control>semicolon",
                "Ctrl+;",
                vec!["Ctrl", ";"],
            ),
            (
                (true, false, true, false, "d"),
                "<Control><Shift>d",
                "Ctrl+Shift+D",
                vec!["Ctrl", "Shift", "D"],
            ),
            (
                (false, false, false, true, "space"),
                "<Super>space",
                "Super+Space",
                vec!["Super", "Space"],
            ),
            ((false, false, false, false, "f8"), "F8", "F8", vec!["F8"]),
            (
                (true, true, false, false, "enter"),
                "<Control><Alt>Return",
                "Ctrl+Alt+Enter",
                vec!["Ctrl", "Alt", "Enter"],
            ),
        ];
        for ((ctrl, alt, shift, super_key, key), accel, display, labels) in cases {
            let KeyCapture::Valid(shortcut) =
                GnomeShortcut::from_key_name(ctrl, alt, shift, super_key, key)
            else {
                panic!("expected valid shortcut for {key}");
            };
            assert_eq!(shortcut.to_gtk_accel(), accel);
            assert_eq!(shortcut.display(), display);
            assert_eq!(shortcut.key_labels(), labels);
            assert_eq!(GnomeShortcut::from_gtk_accel(accel), Some(shortcut));
        }
    }

    #[test]
    fn rune_key_events_map_to_gnome_shortcuts() {
        use rune::{Key, KeyEvent, Mods};

        for (key, mods, accel) in [
            (
                Key::Command(';'),
                Mods::CTRL | Mods::CMD,
                "<Control>semicolon",
            ),
            (Key::Text(";".into()), Mods::CTRL, "<Control>semicolon"),
            (
                Key::Command(' '),
                Mods::CTRL | Mods::SHIFT,
                "<Control><Shift>space",
            ),
            (Key::Function(8), Mods::NONE, "F8"),
        ] {
            let KeyCapture::Valid(shortcut) = GnomeShortcut::from_rune_key(&KeyEvent { key, mods })
            else {
                panic!("expected {accel}");
            };
            assert_eq!(shortcut.to_gtk_accel(), accel);
        }
    }

    #[test]
    fn primary_modifier_and_disabled_parse_cleanly() {
        let parsed = GnomeShortcut::from_gtk_accel("<Primary>semicolon").unwrap();
        assert_eq!(parsed.to_gtk_accel(), "<Control>semicolon");
        assert_eq!(GnomeShortcut::from_gtk_accel("disabled"), None);
        assert_eq!(GnomeShortcut::from_gtk_accel(""), None);
    }

    #[test]
    fn modifier_only_and_bare_letters_are_distinguished() {
        assert_eq!(
            GnomeShortcut::from_key_name(true, false, false, false, "control_l"),
            KeyCapture::ModifierOnly
        );
        assert_eq!(
            GnomeShortcut::from_key_name(false, false, false, false, "a"),
            KeyCapture::Invalid
        );
        assert_eq!(
            GnomeShortcut::from_key_name(true, false, false, false, "escape"),
            KeyCapture::Invalid
        );
    }

    #[test]
    fn gvariant_string_arrays_round_trip() {
        assert_eq!(
            parse_gvariant_string_array("@as []").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(format_gvariant_string_array(&[]), "@as []");

        let paths = vec![
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/".to_string(),
            TDT_KEYBINDING_PATH.to_string(),
        ];
        let encoded = format_gvariant_string_array(&paths);
        assert_eq!(parse_gvariant_string_array(&encoded).unwrap(), paths);
    }

    #[test]
    fn gvariant_string_unquotes_values() {
        assert_eq!(
            parse_gvariant_string("'<Control>semicolon'"),
            "<Control>semicolon"
        );
        assert_eq!(parse_gvariant_string("''"), "");
        assert_eq!(
            parse_gvariant_string("'/usr/bin/tdt --toggle'"),
            "/usr/bin/tdt --toggle"
        );
    }

    #[test]
    fn toggle_command_quotes_spaces_and_matches_detector() {
        let standard = toggle_command(Path::new("/usr/bin/tdt")).unwrap();
        assert_eq!(standard, "/usr/bin/tdt --toggle");
        assert!(command_is_tdt_toggle(&standard));

        let portable = toggle_command(Path::new("/home/user/My Apps/tdt's/tdt")).unwrap();
        assert_eq!(portable, "'/home/user/My Apps/tdt'\\''s/tdt' --toggle");
        assert!(command_is_tdt_toggle(&portable));

        assert!(command_is_tdt_toggle("tdt --toggle"));
        assert!(!command_is_tdt_toggle("/usr/bin/tdt --show"));
        assert!(!command_is_tdt_toggle("/usr/bin/other --toggle"));
    }

    #[test]
    fn apply_and_disable_plans_preserve_other_custom_keybindings() {
        let other =
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/".to_string();
        let manual_tdt =
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/".to_string();
        let existing = vec![other.clone(), manual_tdt.clone()];

        let (target, updated, duplicates) =
            plan_apply_paths(&existing, std::slice::from_ref(&manual_tdt));
        assert_eq!(target, TDT_KEYBINDING_PATH);
        assert_eq!(
            updated,
            vec![other.clone(), TDT_KEYBINDING_PATH.to_string()]
        );
        assert_eq!(duplicates, vec![manual_tdt]);

        let (remaining, removed) = plan_disable_paths(&updated, &[TDT_KEYBINDING_PATH.to_string()]);
        assert_eq!(remaining, vec![other]);
        assert_eq!(removed, vec![TDT_KEYBINDING_PATH.to_string()]);
    }

    #[test]
    fn rune_key_capture_distinguishes_modifiers_from_invalid_keys() {
        use rune::{Key, KeyEvent, Modifier, Mods};

        let capture = |key, mods| GnomeShortcut::from_rune_key(&KeyEvent { key, mods });
        assert_eq!(
            capture(
                Key::Modifier {
                    modifier: Modifier::ControlLeft,
                    pressed: true
                },
                Mods::CTRL
            ),
            KeyCapture::ModifierOnly
        );
        for key in [Key::Escape, Key::Text("a".into())] {
            assert_eq!(capture(key, Mods::NONE), KeyCapture::Invalid);
        }
    }
}
