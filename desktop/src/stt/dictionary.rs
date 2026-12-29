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

/// Remembers the user file's modification time, to reload only after a change.
#[derive(Default)]
pub struct Watch {
    seen: Option<Option<SystemTime>>,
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
        let modified = path
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        if self.seen == Some(modified) {
            return None;
        }
        // Mark the file seen only after a successful read. A read that fails
        // while an editor saves (locked mid-write on Windows) keeps the old
        // terms: clearing the dictionary then would stick until the next
        // modification time change.
        let text = match path.and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => {
                self.seen = Some(modified);
                text
            }
            None if modified.is_none() => {
                // A missing file counts as empty, as before.
                self.seen = Some(modified);
                String::new()
            }
            None => {
                self.seen = None;
                return None;
            }
        };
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
