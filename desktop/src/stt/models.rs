use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const HF_BASE: &str = "https://huggingface.co";

#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub name: &'static str,
    pub sha256: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub size_label: &'static str,
    pub size_bytes: u64,
    pub hf_repo: &'static str,
    /// The repository revision the checksums belong to.
    pub revision: &'static str,
    pub dir_name: &'static str,
    pub files: &'static [ModelFile],
    /// How Trit holds the weights: the fastest choice that keeps the
    /// model's accuracy (see the model's notes).
    pub precision: trit::Precision,
    /// Digital quiet that the model gets after the audio of each read that
    /// ends a take. Parakeet Unified English writes a word about 0.3 s after
    /// the word ends: it learned to stream with right context. A take that
    /// ends at its last word then loses that word, and a one-word take can
    /// give no text.
    pub end_quiet_samples: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DownloadPhase {
    Idle,
    Downloading {
        id: String,
        progress: DownloadProgress,
    },
    Ready {
        id: String,
    },
    Failed {
        id: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadProgress {
    pub done: u64,
    pub total: u64,
    pub file: String,
    pub file_index: usize,
    pub file_count: usize,
}

impl DownloadProgress {
    /// No byte yet, at the first file of `spec`.
    pub fn start(spec: &ModelSpec) -> Self {
        Self {
            done: 0,
            total: spec.size_bytes.max(1),
            file: spec.files.first().map_or("", |file| file.name).to_string(),
            file_index: 1,
            file_count: spec.files.len().max(1),
        }
    }
}

pub const DEFAULT_MODEL_ID: &str = "cohere-transcribe-2.0-nano";
const V3_ID: &str = "parakeet-tdt-0.6b-v3";
const COHERE_ID: &str = "cohere-transcribe-2-q8";

/// NVIDIA Parakeet Unified English 0.6B (RNNT) in ggml's Q8_0, the file
/// that Hex ships (handy-computer, pinned below). Trit reads the GGUF file
/// and holds it as int8: on the 456 English test clips (Trit, CPU) 177 word
/// errors (Ultra 205, Redux 301) at 40 ms a clip (Ultra 36 ms); with the
/// stored Q8_0 kernel 178 errors at 52 ms. 731 MB on disk. No word comes out
/// of silence or noise. It replaces Parakeet Ultra.
pub const UNIFIED_ID: &str = "parakeet-unified-en";

const UNIFIED_FILES: &[ModelFile] = &[ModelFile {
    name: "parakeet-unified-en-0.6b-Q8_0.gguf",
    sha256: "4B50B6DD862BF6E346929AAF4F5EAACEC003BFA3F56462D6C874B41EF2F38795",
}];

const COHERE_FILES: &[ModelFile] = &[ModelFile {
    name: "cohere-transcribe-2.0-Q8_0.gguf",
    sha256: "5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca",
}];

// Trit's Parakeet v3 benchmark loads NVIDIA's checkpoint with Auto. This
// quantizes the encoder to int8 while preserving the decoder's mixed precision.
const V3_FILES: &[ModelFile] = &[
    ModelFile {
        name: "config.json",
        sha256: "E747B85E1BDFD300C8B8AC63BAC8DD5221F8FE9BC275B48D06C735FCD6971B6E",
    },
    ModelFile {
        name: "model.safetensors",
        sha256: "3A2026366188C8C68598EDBBFF92F8D11590A08E0AE2E6775544E7B07D6A5E11",
    },
    ModelFile {
        name: "tokenizer.json",
        sha256: "BD321B096832A3F270BD3B2A88823957920F1A5C5ADA71114A26EA729D0CBE91",
    },
];

const NANO_FILES: &[ModelFile] = &[ModelFile {
    name: "cohere-transcribe-2.0-nano-Q8_0.gguf",
    sha256: "2AFB16BCE03E75F2C25AEFC3DBC0EABA8734A98A6DDB3BBA50147D6B6FCBCD89",
}];

pub const CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: DEFAULT_MODEL_ID,
        label: "Cohere Nano",
        size_label: "503 MB",
        size_bytes: 527_797_280,
        hf_repo: "handy-computer/cohere-transcribe-2.0-nano-gguf",
        revision: "e964315c3683c5c767418452ccce0819f455ac11",
        dir_name: "cohere-transcribe-2.0-nano-q8_0",
        files: NANO_FILES,
        precision: trit::Precision::Auto,
        end_quiet_samples: 0,
    },
    ModelSpec {
        id: "whisper-large-v3-turbo",
        label: "Whisper large-v3-turbo",
        size_label: "1.5 GB",
        size_bytes: 1_620_540_229,
        hf_repo: "openai/whisper-large-v3-turbo",
        revision: "41f01f3fe87f28c78e2fbf8b568835947dd65ed9",
        dir_name: "whisper-large-v3-turbo",
        files: &[
            ModelFile {
                name: "config.json",
                sha256: "C5B526B3E3CD64CD8940DABB45E8BA726629E22D8ED389C29B552F9140DAF04A",
            },
            ModelFile {
                name: "generation_config.json",
                sha256: "CCE11BFE3AAA6AE9E072EA2637CAAEC8795E68D9B67E655A5AF16EE509681A4C",
            },
            ModelFile {
                name: "tokenizer.json",
                sha256: "297B13372AC43916285644FB9687ADD3CC62EE2A1ADB60DA3DC25CC94C1871FD",
            },
            ModelFile {
                name: "model.safetensors",
                sha256: "542566A422AE4F3FD23F1BA11ADD198FCA01BBF82E66E6A2857B3F608B1EB9D1",
            },
        ],
        precision: trit::Precision::Auto,
        end_quiet_samples: 0,
    },
    ModelSpec {
        id: V3_ID,
        label: "Parakeet TDT v3 INT8",
        size_label: "2.51 GB",
        size_bytes: 2_509_472_233,
        hf_repo: "nvidia/parakeet-tdt-0.6b-v3",
        revision: "541d1f99c6b0c3cd0b11a95167540bb8edefd82b",
        dir_name: V3_ID,
        files: V3_FILES,
        precision: trit::Precision::Auto,
        end_quiet_samples: 0,
    },
    ModelSpec {
        id: UNIFIED_ID,
        label: "Parakeet Unified English",
        size_label: "731 MB",
        size_bytes: 731_357_568,
        hf_repo: "handy-computer/parakeet-unified-en-0.6b-gguf",
        revision: "7e948f21b7bdbac698d3318db9d350f1096f3b6c",
        // Not the name of the retired ONNX folders, which hold a config.json.
        dir_name: "parakeet-unified-en-gguf",
        files: UNIFIED_FILES,
        // Auto would run the stored Q8_0; Trit's own int8 is faster (40 ms
        // against 52 ms a clip) with one error fewer on the test clips.
        precision: trit::Precision::Int8,
        // 309 short LibriSpeech phrases that end 60 ms after the last word:
        // 52 to 27 errors in 1,489 words, 7 to 0 takes with no text. The long
        // sets stayed the same: clean 56 to 56, other 102 to 101, tech 18 to 16.
        end_quiet_samples: 480 * crate::SAMPLE_RATE / 1000,
    },
    ModelSpec {
        id: COHERE_ID,
        label: "Cohere Transcribe 2 Q8",
        size_label: "2.35 GB",
        size_bytes: 2_352_361_856,
        hf_repo: "Glimpse-Dictation/Cohere-Transcribe-2.0-gguf",
        revision: "7218fde3c8766bdbc0bea5e1f9c34af6c76d1d85",
        dir_name: COHERE_ID,
        files: COHERE_FILES,
        precision: trit::Precision::Auto,
        end_quiet_samples: 0,
    },
    ModelSpec {
        id: "parakeet-tdt-0.6b-v3-q8_0",
        label: "Parakeet TDT v3 Q8_0",
        size_label: "740 MB",
        size_bytes: 739_508_576,
        hf_repo: "handy-computer/parakeet-tdt-0.6b-v3-gguf",
        revision: "d8d8c32cb2017c57e5307767343e97870f8a7f53",
        dir_name: "parakeet-tdt-0.6b-v3-q8_0",
        files: &[ModelFile {
            name: "parakeet-tdt-0.6b-v3-Q8_0.gguf",
            sha256: "5859F77944EFCD8EAFA23A6350731960B2B55B2203DF51F319665C807D802CC7",
        }],
        // Keep the original Q8_0 groups and scales on either device.
        precision: trit::Precision::Auto,
        end_quiet_samples: 0,
    },
];

/// The full catalog also resolves older preferences and explicit benchmark IDs.
pub fn picker_models() -> impl Iterator<Item = &'static ModelSpec> {
    CATALOG
        .iter()
        .filter(|model| model.id != "parakeet-tdt-0.6b-v3-q8_0")
}

/// Ids of models TDT no longer offers, and the model that replaces each.
/// Any other unknown id resolves to `DEFAULT`.
const REPLACED: &[(&str, &str)] = &[("parakeet-ultra", UNIFIED_ID)];

pub const DEFAULT: &ModelSpec = &CATALOG[0];

pub fn by_id(id: &str) -> Option<&'static ModelSpec> {
    CATALOG.iter().find(|spec| spec.id == id.trim())
}

/// A known id, else its replacement (Parakeet Ultra: Unified English), else
/// the default for new installs.
pub fn resolve(id: &str) -> &'static ModelSpec {
    by_id(id)
        .or_else(|| {
            REPLACED
                .iter()
                .find(|(old, _)| *old == id.trim())
                .and_then(|(_, new)| by_id(new))
        })
        .unwrap_or(DEFAULT)
}

impl ModelSpec {
    pub fn load_options(&self, device: trit::Device) -> trit::LoadOptions {
        trit::LoadOptions {
            device,
            precision: self.precision,
            cache: true,
        }
    }

    pub fn dir_in(&self, root: &Path) -> PathBuf {
        root.join(self.dir_name)
    }

    pub fn is_installed_in(&self, dir: &Path) -> bool {
        self.files.iter().all(|file| dir.join(file.name).is_file())
    }

    pub fn require_installed(&self, dir: &Path) -> Result<(), String> {
        for file in self.files {
            let path = dir.join(file.name);
            if !path.is_file() {
                return Err(format!(
                    "{} is missing {} at {}",
                    self.label,
                    file.name,
                    path.display()
                ));
            }
        }
        Ok(())
    }
}

pub fn find_dir(spec: &ModelSpec, override_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = override_dir {
        if spec.is_installed_in(dir) {
            return Some(canonicalize_or_clone(dir));
        }
    }

    if let Some(dir) = std::env::var_os("VOICE_STT_MODEL_DIR") {
        let dir = PathBuf::from(dir);
        if spec.is_installed_in(&dir) {
            return Some(canonicalize_or_clone(&dir));
        }
    }

    for root in model_roots() {
        let dir = spec.dir_in(&root);
        if spec.is_installed_in(&dir) {
            return Some(canonicalize_or_clone(&dir));
        }
    }

    None
}

pub fn install_dir(spec: &ModelSpec) -> PathBuf {
    if let Some(existing) = find_dir(spec, None) {
        return existing;
    }
    spec.dir_in(&preferred_root())
}

pub fn format_mb(bytes: u64) -> String {
    format!("{} MB", (bytes + 512 * 1024) / (1024 * 1024))
}

pub fn percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        0
    } else {
        done.saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0)
            .min(100) as u8
    }
}

/// The name of a model file without its type, as the download shows it.
pub fn file_label(name: &str) -> &str {
    name.trim_end_matches(".safetensors")
        .trim_end_matches(".json")
}

pub fn download(
    spec: &ModelSpec,
    dest_dir: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<(), String> {
    fs::create_dir_all(dest_dir)
        .map_err(|error| format!("Could not create model folder: {error}"))?;

    let total = spec.size_bytes.max(1);
    let file_count = spec.files.len().max(1);
    let mut done = 0u64;

    for (index, file) in spec.files.iter().enumerate() {
        let file_index = index + 1;
        if file.sha256.is_empty() {
            return Err(format!(
                "Model file {} has no checksum; refusing an unverified download",
                file.name
            ));
        }
        on_progress(DownloadProgress {
            done,
            total,
            file: file.name.to_string(),
            file_index,
            file_count,
        });
        let dest = dest_dir.join(file.name);
        if dest.is_file() && file_sha256(&dest)?.eq_ignore_ascii_case(file.sha256) {
            done = (done + file_len(&dest)).min(total);
            on_progress(DownloadProgress {
                done,
                total,
                file: file.name.to_string(),
                file_index,
                file_count,
            });
            continue;
        }

        let url = format!(
            "{HF_BASE}/{}/resolve/{}/{}?download=true",
            spec.hf_repo, spec.revision, file.name
        );
        download_file(&url, &dest, file.sha256, &mut |chunk| {
            done = (done + chunk).min(total);
            on_progress(DownloadProgress {
                done,
                total,
                file: file.name.to_string(),
                file_index,
                file_count,
            });
        })?;
    }

    spec.require_installed(dest_dir)?;
    let last = spec.files.last().map_or("", |file| file.name);
    on_progress(DownloadProgress {
        done: total,
        total,
        file: last.to_string(),
        file_index: file_count,
        file_count,
    });
    Ok(())
}

/// A try that failed and added no bytes. This many in sequence stop the download.
const DOWNLOAD_TRIES: u32 = 3;

fn download_file(
    url: &str,
    dest: &Path,
    expected_sha: &str,
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let partial = dest.with_file_name(format!(
        "{}.download",
        dest.file_name().unwrap_or_default().to_string_lossy()
    ));
    // The bytes of this file that `on_chunk` has had.
    let mut reported = 0u64;
    let mut failed = 0;
    loop {
        let before = file_len(&partial);
        let error =
            match download_file_once(url, dest, &partial, expected_sha, &mut reported, on_chunk) {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
        crate::log::note(&format!("A try of the model download failed: {error}"));
        // A try that added bytes is progress: the next one continues from there.
        failed = if file_len(&partial) > before {
            0
        } else {
            failed + 1
        };
        if failed >= DOWNLOAD_TRIES {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(500 * u64::from(failed + 1)));
    }
}

/// One request. It continues the partial file of an earlier try when the
/// server agrees, and starts at zero when not. A partial file with other
/// content fails the checksum, and the next try then starts at zero.
fn download_file_once(
    url: &str,
    dest: &Path,
    partial: &Path,
    expected_sha: &str,
    reported: &mut u64,
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let have = file_len(partial);
    let mut request = model_download_agent()
        .get(url)
        .header("Accept", "application/octet-stream");
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let response = match request.call() {
        Ok(response) => response,
        // The partial file is as long as the file, or longer.
        Err(ureq::Error::StatusCode(416)) => {
            let _ = fs::remove_file(partial);
            return Err("Download failed: the server could not continue the file".to_string());
        }
        Err(error) => return Err(format!("Download failed: {error}")),
    };
    let continues = have > 0
        && response.status() == 206
        && response
            .headers()
            .get("Content-Range")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|range| range.trim().starts_with(&format!("bytes {have}-")));

    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut file = if continues {
        hash_file_into(partial, &mut hasher)?;
        written = have;
        fs::OpenOptions::new().append(true).open(partial)
    } else {
        File::create(partial)
    }
    .map_err(|error| format!("Could not write model file: {error}"))?;
    // After a start at zero, the bytes of the earlier try are not reported again.
    let mut report = |written: u64, reported: &mut u64| {
        if written > *reported {
            on_chunk(written - *reported);
            *reported = written;
        }
    };
    report(written, &mut *reported);

    let mut reader = response.into_body().into_reader();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buf)
            .map_err(|error| format!("Download failed: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        file.write_all(&buf[..read])
            .map_err(|error| format!("Could not write model file: {error}"))?;
        written += read as u64;
        report(written, &mut *reported);
    }
    drop(file);

    let actual = crate::sha256_hex(hasher);
    if !actual.eq_ignore_ascii_case(expected_sha) {
        let _ = fs::remove_file(partial);
        return Err(format!(
            "SHA256 mismatch for {}",
            dest.file_name().unwrap_or_default().to_string_lossy()
        ));
    }

    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(partial, dest).map_err(|error| format!("Could not finalize model file: {error}"))?;
    Ok(())
}

fn hash_file_into(path: &Path, hasher: &mut Sha256) -> Result<(), String> {
    let mut file =
        File::open(path).map_err(|error| format!("Could not read model file: {error}"))?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|error| format!("Could not read model file: {error}"))?;
        if read == 0 {
            return Ok(());
        }
        hasher.update(&buf[..read]);
    }
}

pub(super) fn file_sha256(path: &Path) -> Result<String, String> {
    let mut hasher = Sha256::new();
    hash_file_into(path, &mut hasher)?;
    Ok(crate::sha256_hex(hasher))
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |meta| meta.len())
}

/// The HTTP agent for model downloads. The read limit is for one read, not
/// for the file: a connection that gives no bytes for this long fails, and
/// the next try continues the file.
fn model_download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .timeout_per_write(Some(Duration::from_secs(60)))
        .user_agent(format!(
            "TDT/{} (+https://github.com/Hi9841/tdt)",
            env!("CARGO_PKG_VERSION")
        ))
        .build()
        .into()
}

fn preferred_root() -> PathBuf {
    for root in model_roots() {
        if root.is_dir() {
            return root;
        }
    }
    crate::data_dir().map_or_else(|| PathBuf::from("models"), |dir| dir.join("models"))
}

fn model_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("models"));
        roots.push(cwd.join("../models"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("models"));
            roots.push(dir.join("../models"));
            roots.push(dir.join("../../models"));
            roots.push(dir.join("../../../models"));
        }
    }
    if let Some(dir) = crate::data_dir() {
        roots.push(dir.join("models"));
    }
    roots
}

fn canonicalize_or_clone(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_limits_choices_without_breaking_saved_ids() {
        assert_eq!(
            picker_models().map(|spec| spec.id).collect::<Vec<_>>(),
            [
                DEFAULT_MODEL_ID,
                "whisper-large-v3-turbo",
                V3_ID,
                UNIFIED_ID,
                COHERE_ID
            ]
        );
        assert_eq!(DEFAULT.id, DEFAULT_MODEL_ID);
        assert_eq!(resolve("unknown").id, DEFAULT_MODEL_ID);
        for id in [COHERE_ID, "parakeet-tdt-0.6b-v3-q8_0"] {
            assert_eq!(resolve(id).id, id);
        }
    }

    #[test]
    fn resolve_retired_models() {
        assert!(by_id("parakeet-redux").is_none());
        assert_eq!(resolve("parakeet-redux").id, DEFAULT_MODEL_ID);
        assert_eq!(resolve(UNIFIED_ID).id, UNIFIED_ID);
        assert_eq!(resolve("parakeet-ultra").id, UNIFIED_ID);
    }
}
