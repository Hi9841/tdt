//! Words and names the engine should spell the user's way: the terms in
//! `%LOCALAPPDATA%\TDT\dictionary.txt`, which the user edits. Bundled developer spellings only run after
//! the engine returns text. The file is read again whenever it changes.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

const USER_FILE_HEADER: &str = "\
# TDT dictionary
# One word or name per line, written the way you want it (for example: Kubernetes).
# TDT favors these spellings when you dictate them. Lines that start with # are ignored.
# Save the file; the next dictation uses it.
";

/// `%LOCALAPPDATA%\TDT\dictionary.txt`.
pub fn user_file() -> Option<PathBuf> {
    crate::data_dir().map(|dir| dir.join("dictionary.txt"))
}

/// The user file, created with a short explanation when it does not exist.
pub fn ensure_user_file() -> Result<PathBuf, String> {
    let path = user_file().ok_or("Could not find the TDT data directory")?;
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        }
        std::fs::write(&path, USER_FILE_HEADER)
            .map_err(|e| format!("Could not create {}: {e}", path.display()))?;
    }
    Ok(path)
}

/// Terms from dictionary text: one per line, blank lines and `#` comments skipped.
/// A leading byte order mark, which Windows editors can add, is not part of the first term.
pub fn parse(text: &str) -> Vec<String> {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

#[cfg(windows)]
mod changes {
    use std::path::Path;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
    use windows::Win32::Storage::FileSystem::{
        FindCloseChangeNotification, FindFirstChangeNotificationW, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    };
    use windows::Win32::System::Threading::WaitForSingleObject;

    /// A one-shot directory notification. Always rearm before reading the file
    /// so a concurrent save leaves a signal for the next take.
    pub(super) struct Signal(isize);

    impl Signal {
        pub(super) fn new(file: &Path) -> Option<Self> {
            let folder = HSTRING::from(file.parent()?.as_os_str());
            let flags = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_LAST_WRITE
                | FILE_NOTIFY_CHANGE_SIZE;
            // SAFETY: the UTF-16 path lives through the call. Drop owns the result.
            let handle = unsafe { FindFirstChangeNotificationW(&folder, false, flags) }.ok()?;
            Some(Self(handle.0 as isize))
        }

        pub(super) fn unchanged(&self) -> bool {
            // SAFETY: the owner stays alive for this nonblocking wait. On error,
            // fall back to checking the file, just as for a signalled handle.
            unsafe { WaitForSingleObject(HANDLE(self.0 as _), 0) == WAIT_TIMEOUT }
        }
    }

    impl Drop for Signal {
        fn drop(&mut self) {
            // SAFETY: this notification is owned exclusively by this Signal.
            let _ = unsafe { FindCloseChangeNotification(HANDLE(self.0 as _)) };
        }
    }
}

/// Remembers the user file's modification time, to reload only after a change.
#[derive(Default)]
pub struct Watch {
    path: Option<PathBuf>,
    seen: Option<Option<(SystemTime, u64)>>,
    #[cfg(windows)]
    signal: Option<changes::Signal>,
    spelling: Option<super::spelling::Node>,
}

impl Watch {
    /// Forgets the seen stamp, so the next call re-reads the file. Used when
    /// applying the terms failed: the retry must not wait for the file to
    /// change again.
    pub fn forget(&mut self) {
        self.seen = None;
    }

    /// The user's terms when the file changed since the last call (or on the
    /// first call), otherwise `None`. A missing file counts as empty.
    pub fn changed_terms(&mut self, path: Option<&Path>) -> Option<Vec<String>> {
        let same_file = self.path.as_deref() == path;
        #[cfg(windows)]
        {
            if same_file
                && self.seen.is_some()
                && self.signal.as_ref().is_some_and(changes::Signal::unchanged)
            {
                return None;
            }
            self.signal = path.and_then(changes::Signal::new);
        }
        let modified = path
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok().map(|time| (time, m.len())));
        if same_file && self.seen == Some(modified) {
            return None;
        }
        let text = match path.map(std::fs::read_to_string) {
            Some(Ok(text)) => text,
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                // Retry a locked or partially written file even without another signal.
                self.forget();
                return None;
            }
            _ => String::new(),
        };
        self.path = path.map(Path::to_owned);
        self.seen = Some(modified);
        let mut terms = parse(&text);
        self.spelling = Some(super::spelling::Node::build(&terms));
        terms.retain(|term| !term.contains("=>"));
        Some(terms)
    }

    pub fn format(&self, text: String) -> String {
        match &self.spelling {
            Some(spelling) => spelling.format(text),
            None => text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_spellings_and_aliases_stay_out_of_acoustic_search() {
        let path = std::env::temp_dir().join(format!("tdt-alias-{}.txt", std::process::id()));
        std::fs::write(&path, "GitHUB\nsee plus => C++").unwrap();
        let mut watch = Watch::default();
        assert_eq!(watch.changed_terms(Some(&path)).unwrap(), ["GitHUB"]);
        assert_eq!(watch.format("git hub see plus".into()), "GitHUB C++");
        std::fs::remove_file(&path).unwrap();
        assert!(watch.changed_terms(Some(&path)).unwrap().is_empty());
        assert_eq!(watch.format("git hub see plus".into()), "GitHub see plus");
    }

    #[test]
    fn unchanged_file_is_reapplied_after_an_engine_reload() {
        let path = std::env::temp_dir().join(format!("tdt-reload-{}.txt", std::process::id()));
        std::fs::write(&path, "Example").unwrap();
        let mut watch = Watch::default();
        assert_eq!(watch.changed_terms(Some(&path)).unwrap(), ["Example"]);
        #[cfg(windows)]
        assert!(watch.signal.is_some());
        assert!(watch.changed_terms(Some(&path)).is_none());
        watch.forget();
        assert_eq!(watch.changed_terms(Some(&path)).unwrap(), ["Example"]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn disabling_and_reenabling_restores_unchanged_terms() {
        let path = std::env::temp_dir().join(format!("tdt-terms-{}.txt", std::process::id()));
        std::fs::write(&path, "# test\nExample").unwrap();
        let mut watch = Watch::default();
        let terms = watch.changed_terms(Some(&path)).unwrap();
        assert_eq!(terms, ["Example"]);
        assert_eq!(watch.changed_terms(None), Some(vec![]));
        assert_eq!(watch.changed_terms(None), None);
        assert_eq!(watch.changed_terms(Some(&path)), Some(terms));
        std::fs::remove_file(path).unwrap();
    }
}
