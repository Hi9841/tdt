use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use voice_stt_desktop::stt::LiveTranscript;

fn config_dir() -> Option<PathBuf> {
    let new = directories::ProjectDirs::from("com", "tdt", "TDT")
        .map(|dirs| dirs.config_dir().to_path_buf());
    if let Some(new_dir) = &new {
        if !new_dir.join("config.json").exists() && !new_dir.join("stats.json").exists() {
            if let Some(old_dir) = directories::ProjectDirs::from("com", "voicestt", "VoiceSTT")
                .map(|dirs| dirs.config_dir().to_path_buf())
            {
                for name in ["config.json", "stats.json"] {
                    let old = old_dir.join(name);
                    let newer = new_dir.join(name);
                    if old.exists() && !newer.exists() {
                        let _ = fs::create_dir_all(new_dir);
                        let _ = fs::copy(&old, &newer);
                    }
                }
            }
        }
    }
    new
}

/// The file as a value, or `None` when there is no file. A file that TDT
/// cannot read is an error: the log has the cause, and a copy of a damaged
/// file is at the path that the error gives.
fn load_json<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
) -> Result<Option<T>, std::path::PathBuf> {
    if !path.exists() {
        return Ok(None);
    }
    let backup = path.with_extension("json.bak");
    let content = fs::read_to_string(path).map_err(|error| {
        voice_stt_desktop::log::note(&format!("Could not read {}: {error}", path.display()));
        backup.clone()
    })?;
    match serde_json::from_str(&content) {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            let _ = fs::copy(path, &backup);
            voice_stt_desktop::log::note(&format!(
                "Could not parse {} ({error}). A copy is at {}.",
                path.display(),
                backup.display()
            ));
            Err(backup)
        }
    }
}

/// One field of a JSON object, or `None` when it is missing or has the
/// wrong type. The caller substitutes the default, so one mistyped field
/// does not discard the rest of the file.
fn json_field<T: serde::de::DeserializeOwned>(
    object: &serde_json::Map<String, serde_json::Value>,
    name: &str,
) -> Option<T> {
    serde_json::from_value(object.get(name)?.clone()).ok()
}

/// The settings in `content`, each field on its own. `None` only when the
/// content is not a JSON object.
fn salvage_config(content: &str) -> Option<AppConfig> {
    let value: serde_json::Value = serde_json::from_str(content).ok()?;
    let object = value.as_object()?;
    let defaults = AppConfig::default();
    Some(AppConfig {
        auto_paste: json_field(object, "auto_paste").unwrap_or(defaults.auto_paste),
        remove_fillers: json_field(object, "remove_fillers").unwrap_or(defaults.remove_fillers),
        use_dictionary: json_field(object, "use_dictionary").unwrap_or(defaults.use_dictionary),
        show_pill: json_field(object, "show_pill").unwrap_or(defaults.show_pill),
        show_words: json_field(object, "show_words").unwrap_or(defaults.show_words),
        fix_corrections: json_field(object, "fix_corrections").unwrap_or(defaults.fix_corrections),
        check_updates: json_field(object, "check_updates").unwrap_or(defaults.check_updates),
        hotkey: json_field(object, "hotkey").unwrap_or(defaults.hotkey),
        #[cfg(target_os = "linux")]
        desktop_shortcut_enabled: json_field(object, "desktop_shortcut_enabled")
            .unwrap_or(defaults.desktop_shortcut_enabled),
        model_dir: json_field(object, "model_dir").unwrap_or(defaults.model_dir),
        model_id: json_field(object, "model_id").unwrap_or(defaults.model_id),
        use_gpu: json_field(object, "use_gpu").unwrap_or(defaults.use_gpu),
        save_takes: json_field(object, "save_takes").unwrap_or(defaults.save_takes),
    })
}

/// The stats in `content`, each field on its own. `None` only when the
/// content is not a JSON object.
fn salvage_stats(content: &str) -> Option<AppStats> {
    let value: serde_json::Value = serde_json::from_str(content).ok()?;
    let object = value.as_object()?;
    let defaults = AppStats::default();
    Some(AppStats {
        total_words: json_field(object, "total_words").unwrap_or(defaults.total_words),
        total_seconds: json_field(object, "total_seconds").unwrap_or(defaults.total_seconds),
        total_transcriptions: json_field(object, "total_transcriptions")
            .unwrap_or(defaults.total_transcriptions),
        last_latency_ms: json_field(object, "last_latency_ms").unwrap_or(defaults.last_latency_ms),
        history: json_field(object, "history").unwrap_or(defaults.history),
    })
}

/// Set when `config.json` was damaged and the settings went back to the
/// defaults. The pill shows it one time.
static RESET_NOTICE: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

/// The notice of a settings reset, one time.
pub fn take_reset_notice() -> Option<String> {
    RESET_NOTICE.lock().take()
}

fn write_json_atomic<T: Serialize>(
    path: &std::path::Path,
    value: &T,
) -> Result<(), std::io::Error> {
    static WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    let seq = WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
    let write_res = fs::write(&tmp, json).and_then(|()| fs::rename(&tmp, path));
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub auto_paste: bool,
    /// Drop "um", "uh", and similar sounds from transcripts.
    pub remove_fillers: bool,
    /// Apply saved spellings on the next take without modifying the dictionary file.
    pub use_dictionary: bool,
    /// Show the floating pill independently of the recording sounds.
    pub show_pill: bool,
    /// Show the words on the pill while the user talks.
    pub show_words: bool,
    /// Drop the words that the user takes back ("Friday, no wait, Thursday").
    pub fix_corrections: bool,
    /// Look for a new release at start, every hour, and when the panel opens.
    pub check_updates: bool,
    pub hotkey: String,
    #[cfg(target_os = "linux")]
    pub desktop_shortcut_enabled: bool,
    pub model_dir: Option<PathBuf>,
    pub model_id: String,
    /// Run speech inference on the GPU when enabled (`false` uses the CPU).
    pub use_gpu: bool,
    /// Keep each take's audio and text in `%LOCALAPPDATA%\TDT\takes` for testing.
    pub save_takes: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            auto_paste: cfg!(windows),
            remove_fillers: true,
            use_dictionary: true,
            show_pill: true,
            show_words: true,
            fix_corrections: true,
            check_updates: true,
            hotkey: crate::hotkey::HotkeyBinding::DEFAULT.display(),
            #[cfg(target_os = "linux")]
            desktop_shortcut_enabled: false,
            model_dir: None,
            model_id: voice_stt_desktop::stt::DEFAULT_MODEL_ID.to_string(),
            use_gpu: false,
            save_takes: false,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        match load_json(&path) {
            Ok(Some(config)) => {
                let mut config: AppConfig = config;
                config.sanitize();
                config
            }
            Ok(None) => Self::default(),
            Err(backup) => {
                // A file that parses as JSON but has a field of the wrong
                // type keeps its other settings: each field falls back on
                // its own. Only broken JSON resets everything.
                if let Ok(content) = fs::read_to_string(&path) {
                    if let Some(mut config) = salvage_config(&content) {
                        voice_stt_desktop::log::note(
                            "Some settings had the wrong type and use their defaults.",
                        );
                        config.sanitize();
                        return config;
                    }
                }
                *RESET_NOTICE.lock() = Some(format!(
                    "TDT could not read its settings file and uses the default settings. \
                     A copy of the old file is at {}.",
                    backup.display()
                ));
                Self::default()
            }
        }
    }

    /// Where the speech model runs.
    pub fn device(&self) -> trit::Device {
        if self.use_gpu {
            trit::Device::Gpu
        } else {
            trit::Device::Cpu
        }
    }

    fn sanitize(&mut self) {
        if self.hotkey.trim().is_empty() {
            self.hotkey = AppConfig::default().hotkey;
        }
        if self.model_id.trim().is_empty() {
            self.model_id = AppConfig::default().model_id;
        }
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                self.model_dir = None;
            }
        }
    }

    fn save(&self) -> Result<(), std::io::Error> {
        write_json_atomic(&Self::config_path(), self)
    }
}

/// The settings of this run. The UI changes them, and the threads of a take
/// read them. Each change goes to `config.json` first, so the app never runs
/// with a setting that the file does not hold.
#[derive(Clone)]
pub struct Settings {
    live: std::sync::Arc<parking_lot::Mutex<AppConfig>>,
    /// False for the preview captures: they never write the file.
    persist: bool,
}

static CONFIG_FILE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

impl Settings {
    pub fn new(config: AppConfig, persist: bool) -> Self {
        Self {
            live: std::sync::Arc::new(parking_lot::Mutex::new(config)),
            persist,
        }
    }

    /// Writes the settings of this run to the file.
    pub fn save(&self) -> Result<(), std::io::Error> {
        let _file = CONFIG_FILE_LOCK.lock();
        if self.persist {
            self.live.lock().save()?;
        }
        Ok(())
    }

    pub fn get<T>(&self, read: impl FnOnce(&AppConfig) -> T) -> T {
        read(&self.live.lock())
    }

    /// Applies `change` to the file, and then to this run. The file is read
    /// again first, so a change keeps the other values in the file. When the
    /// file cannot be written, this run keeps its settings.
    pub fn update(&self, change: impl Fn(&mut AppConfig)) -> Result<(), std::io::Error> {
        let _file = CONFIG_FILE_LOCK.lock();
        if self.persist {
            let mut file = AppConfig::load();
            change(&mut file);
            file.save()?;
        }
        change(&mut self.live.lock());
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryItem {
    pub text: String,
    /// Kept for older builds, which required this field and included delivery.
    pub latency_ms: u64,
    /// Absent on older entries whose transcription time cannot be recovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcription_ms: Option<u64>,
    pub timestamp: String,
    /// The speech of the last read of the take, and how long the model took
    /// for it. 0 for a take of TDT 0.9.35 or older.
    #[serde(default)]
    pub read_secs: f32,
    #[serde(default)]
    pub read_ms: f32,
    /// What the user said, when TDT took a self-correction out of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppStats {
    pub total_words: usize,
    pub total_seconds: f32,
    pub total_transcriptions: usize,
    pub last_latency_ms: u64,
    pub history: Vec<HistoryItem>,
}

/// What the last takes had, for the Stats page.
#[derive(Clone, Copy, Debug)]
pub struct RecentSpeed {
    /// Median stop-to-transcript time for entries with this measurement.
    pub wait_ms: u64,
    /// The number of takes behind these figures.
    pub takes: usize,
}

/// How many recent transcripts stay visible in the stats tab.
pub const MAX_HISTORY: usize = 10;

impl AppStats {
    pub fn stats_path() -> PathBuf {
        let base = config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("stats.json")
    }

    pub fn load() -> Self {
        let path = Self::stats_path();
        match load_json(&path) {
            Ok(Some(stats)) => stats,
            Err(_) => fs::read_to_string(&path)
                .ok()
                .and_then(|content| salvage_stats(&content))
                .unwrap_or_default(),
            _ => Self::default(),
        }
    }

    /// Adds a take to the totals and to History, in memory.
    pub fn record(&mut self, take: &LiveTranscript) {
        let latency_ms = take.transcription_ms();
        self.total_words += take.text.split_whitespace().count();
        self.total_seconds += take.duration_secs;
        self.total_transcriptions += 1;
        self.last_latency_ms = latency_ms;

        self.history.insert(
            0,
            HistoryItem {
                text: take.text.clone(),
                latency_ms,
                transcription_ms: Some(latency_ms),
                timestamp: crate::clock::local_hms(),
                read_secs: take.read_secs,
                read_ms: take.read_took.as_secs_f32() * 1e3,
                said: take.said.clone(),
            },
        );

        if self.history.len() > MAX_HISTORY {
            self.history.truncate(MAX_HISTORY);
        }
    }

    /// The figures of the takes in History that TDT measured, or `None`
    /// before the first one.
    pub fn recent_speed(&self) -> Option<RecentSpeed> {
        let mut waits: Vec<_> = self
            .history
            .iter()
            .filter_map(|item| item.transcription_ms)
            .collect();
        waits.sort_unstable();
        let takes = waits.len();
        Some(RecentSpeed {
            wait_ms: *waits.get(takes / 2)?,
            takes,
        })
    }

    /// Loads stats.json, applies `change`, and saves it, as one step. The
    /// transcribe thread records and the UI thread clears History: without
    /// the lock, one save could undo the other.
    pub fn update(change: impl FnOnce(&mut Self)) -> Self {
        static FILE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _file = FILE.lock();
        let mut stats = Self::load();
        change(&mut stats);
        let _ = stats.save();
        stats
    }

    pub fn save(&self) -> Result<(), std::io::Error> {
        write_json_atomic(&Self::stats_path(), self)
    }
}

#[cfg(test)]
mod tests {
    use super::AppConfig;

    #[test]
    fn old_delivery_times_are_not_transcription_measurements() {
        let mut stats: super::AppStats = serde_json::from_str(
            r#"{"history":[{"text":"Old","timestamp":"yesterday","latency_ms":900,"read_ms":30}]}"#,
        )
        .unwrap();
        assert!(stats.recent_speed().is_none());
        let mut new = stats.history[0].clone();
        new.transcription_ms = Some(70);
        stats.history.push(new);
        let measured = stats.recent_speed().unwrap();
        assert_eq!((measured.takes, measured.wait_ms), (1, 70));
    }

    #[test]
    fn default_use_gpu_is_false() {
        assert!(!AppConfig::default().use_gpu);
    }

    #[test]
    fn missing_use_gpu_field_defaults_to_false() {
        let json = r#"{
            "auto_paste": false,
            "remove_fillers": false,
            "check_updates": false,
            "hotkey": "Ctrl+Space",
            "model_id": "parakeet-redux"
        }"#;
        let parsed: AppConfig = serde_json::from_str(json).expect("deserialize config");
        assert!(!parsed.use_gpu);
        assert!(!parsed.auto_paste);
        assert_eq!(parsed.model_id, "parakeet-redux");
        assert!(parsed.use_dictionary);
        assert!(parsed.show_pill);
    }

    #[test]
    fn hidden_pill_survives_reload_and_salvage() {
        let text = r#"{"show_pill":false}"#;
        let saved =
            serde_json::to_string(&serde_json::from_str::<AppConfig>(text).unwrap()).unwrap();
        assert!(!serde_json::from_str::<AppConfig>(&saved).unwrap().show_pill);
        assert!(!super::salvage_config(&saved).unwrap().show_pill);
    }

    #[test]
    fn disabled_dictionary_survives_reload_and_salvage() {
        let config = AppConfig {
            use_dictionary: false,
            ..Default::default()
        };
        let text = serde_json::to_string(&config).unwrap();
        assert!(
            !serde_json::from_str::<AppConfig>(&text)
                .unwrap()
                .use_dictionary
        );
        assert!(!super::salvage_config(&text).unwrap().use_dictionary);
    }

    #[test]
    fn one_mistyped_field_keeps_the_other_settings() {
        let json = r#"{"auto_paste": false, "hotkey": "Ctrl+Space", "use_gpu": "yes"}"#;
        let config = super::salvage_config(json).expect("salvage config");
        assert!(!config.auto_paste);
        assert_eq!(config.hotkey, "Ctrl+Space");
        assert!(!config.use_gpu);
        assert!(config.remove_fillers);
    }

    #[test]
    fn broken_json_salvages_nothing() {
        assert!(super::salvage_config("{not json").is_none());
        assert!(super::salvage_stats("[1, 2]").is_none());
    }

    #[test]
    fn one_mistyped_field_keeps_the_other_stats() {
        let json = r#"{"total_words": 42, "total_seconds": "long", "last_latency_ms": 7}"#;
        let stats = super::salvage_stats(json).expect("salvage stats");
        assert_eq!(stats.total_words, 42);
        assert_eq!(stats.total_seconds, 0.0);
        assert_eq!(stats.last_latency_ms, 7);
    }

    #[test]
    fn use_gpu_true_round_trips_through_json() {
        let config = AppConfig {
            use_gpu: true,
            ..AppConfig::default()
        };
        let json = serde_json::to_string(&config).expect("serialize config");
        let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize config");
        assert!(parsed.use_gpu);
    }
}
