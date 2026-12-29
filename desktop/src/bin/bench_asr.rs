//! Speech benchmark: latency after release and word error rate.
//!
//! `cargo run --release --bin bench-asr -- [--dir PATH] [--realtime] [--repeat N] [--gap SECONDS] [--native] [--whole] [--chunk-ms N]`
//!
//! Each `clip.wav` may have a `clip.txt` reference transcript next to it.
//! `--realtime` feeds audio at speaking pace, so latency is the wait a user
//! has after the key is released. Without it, all audio arrives at once.
//! `--gap` waits this long before each clip. Real takes come after idle time:
//! the memory goes back to the system after 5 s, and the cores sleep.
//! `--native` runs TDT's Rust engine on each whole clip instead of the app path.
//! `--model ID` selects a catalog entry for either path. Native defaults to the app model.
//! `--device cpu|gpu` selects the same backend as Settings.
//! `--no-dictionary` disables saved terms for the app path.
//! `--whole` keeps the quiet after the last word. Noise-only and quiet-speech
//! clips are under the trim level, so the trim would cut them to 150 ms.
//! `--chunk-ms` sets the length of the chunks that the app path gets (100 ms
//! by default). The capture of the app gives one chunk for each device packet
//! of about 10 ms, and a longer chunk when its thread is late. The text of a
//! clip must be the same for each chunk length.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use trit::{BiasWeights, Trit};
use voice_stt_desktop::resample::Resampler;
use voice_stt_desktop::stt::models::{find_dir, ModelSpec, CATALOG};
use voice_stt_desktop::stt::{LiveAudio, StopTimes, SttEngine, TakeOptions};
use voice_stt_desktop::SAMPLE_RATE;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The length of one chunk when `--chunk-ms` does not give one.
const CHUNK_MS: u64 = 100;
/// The app stops recording after 150 ms of quiet, so a take never ends in
/// more silence than this. Speech synthesis leaves about 800 ms.
const KEPT_TRAILING_QUIET: usize = 150 * SAMPLE_RATE / 1000;
/// Frames under this level count as the quiet after the last word.
const TRAILING_QUIET_DB: f32 = -45.0;

struct Clip {
    name: String,
    samples: Vec<f32>,
    duration_secs: f32,
    reference: Option<String>,
}

struct Options {
    model: Option<&'static ModelSpec>,
    device: trit::Device,
    use_dictionary: bool,
    dir: PathBuf,
    realtime: bool,
    native: bool,
    audit_dictionary: bool,
    whole: bool,
    repeat: usize,
    gap: Duration,
    chunk_ms: u64,
}

fn parse_options() -> Options {
    let mut options = Options {
        model: None,
        device: std::env::var("TRIT_DEVICE").map_or(trit::Device::Cpu, |d| {
            trit::Device::parse(&d.to_ascii_lowercase()).expect("Invalid TRIT_DEVICE")
        }),
        use_dictionary: true,
        dir: std::env::var_os("LOCALAPPDATA").map_or_else(
            || std::env::temp_dir().join("tdt-bench-audio"),
            |l| PathBuf::from(l).join("Temp").join("tdt-bench-audio"),
        ),
        realtime: false,
        native: false,
        audit_dictionary: false,
        whole: false,
        repeat: 1,
        gap: Duration::ZERO,
        chunk_ms: CHUNK_MS,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--model" => {
                let name = args.next().expect("--model needs a catalog id");
                options.model = Some(
                    voice_stt_desktop::stt::models::by_id(&name)
                        .unwrap_or_else(|| panic!("Unknown model {name}")),
                );
            }
            "--device" => {
                let name = args.next().expect("--device needs cpu or gpu");
                options.device = trit::Device::parse(&name).expect("Invalid device");
            }
            "--dir" => options.dir = args.next().map(PathBuf::from).unwrap_or(options.dir),
            "--realtime" => options.realtime = true,
            "--native" => options.native = true,
            "--audit-dictionary" => {
                options.native = true;
                options.whole = true;
                options.audit_dictionary = true;
            }
            "--no-dictionary" => options.use_dictionary = false,
            "--whole" => options.whole = true,
            "--gap" => {
                let seconds = args.next().and_then(|gap| gap.parse().ok()).unwrap_or(0);
                options.gap = Duration::from_secs(seconds);
            }
            "--chunk-ms" => {
                options.chunk_ms = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(CHUNK_MS)
                    .max(1);
            }
            "--repeat" => {
                options.repeat = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(1)
                    .max(1);
            }
            other => eprintln!("ignored argument {other}"),
        }
    }
    options
}

fn load_clips(dir: &Path, whole: bool) -> Vec<Clip> {
    // Recursive: nested bench folders hold grouped clips and must not be
    // silently skipped.
    let mut clips = Vec::new();
    load_clips_into(dir, whole, &mut clips);
    clips.sort_by(|a, b| a.name.cmp(&b.name));
    clips
}

fn load_clips_into(dir: &Path, whole: bool, clips: &mut Vec<Clip>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            load_clips_into(&path, whole, clips);
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("wav") {
            continue;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if let Some(mut samples) = pcm16_wav(&path) {
            if !whole {
                trim_trailing_quiet(&mut samples);
            }
            let duration_secs = samples.len() as f32 / SAMPLE_RATE as f32;
            let reference = std::fs::read_to_string(path.with_extension("txt")).ok();
            clips.push(Clip {
                name,
                samples,
                duration_secs,
                reference,
            });
        }
    }
}

/// Cut the silence after the last word down to what the app's tail keeps.
fn trim_trailing_quiet(samples: &mut Vec<f32>) {
    let frame = SAMPLE_RATE / 100;
    let mut end = samples.len();
    while end >= frame {
        let window = &samples[end - frame..end];
        let power = window.iter().map(|s| s * s).sum::<f32>() / frame as f32;
        if 10.0 * (power + 1e-12).log10() >= TRAILING_QUIET_DB {
            break;
        }
        end -= frame;
    }
    samples.truncate((end + KEPT_TRAILING_QUIET).min(samples.len()));
}

/// Lowercase words with punctuation removed, so WER counts words, not style.
fn normalize_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            word.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect()
}

/// Words as written, with case and punctuation, to catch formatting damage.
fn raw_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

/// Word-level edit distance: substitutions, insertions, and deletions.
fn word_errors(reference: &[String], hypothesis: &[String]) -> usize {
    let mut previous: Vec<usize> = (0..=hypothesis.len()).collect();
    for (i, ref_word) in reference.iter().enumerate() {
        let mut current = vec![i + 1; hypothesis.len() + 1];
        for (j, hyp_word) in hypothesis.iter().enumerate() {
            let substitution = previous[j] + usize::from(ref_word != hyp_word);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        previous = current;
    }
    previous[hypothesis.len()]
}

fn feed(clip: &Clip, realtime: bool, chunk_ms: u64) -> crossbeam_channel::Receiver<LiveAudio> {
    let (tx, rx) = crossbeam_channel::unbounded();
    let samples = clip.samples.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        for (index, chunk) in samples
            .chunks(chunk_ms as usize * SAMPLE_RATE / 1000)
            .enumerate()
        {
            if realtime {
                let due = started + Duration::from_millis(chunk_ms * (index as u64 + 1));
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            let _ = tx.send(LiveAudio::Chunk(chunk.to_vec()));
        }
        let _ = tx.send(LiveAudio::Finish(StopTimes::now()));
    });
    rx
}

fn bench_model(spec: &ModelSpec, clips: &[Clip], options: &Options) {
    println!("\nModel: {} ({})", spec.label, spec.id);
    let Some(model_dir) = find_dir(spec, None) else {
        if options.model.is_some() {
            eprintln!("Model {} is missing.", spec.id);
            std::process::exit(1);
        }
        println!("Skipped: model directory not found.");
        return;
    };
    // The folder is the first one of the search that holds the model: a
    // `models` folder in the current folder comes before the installed one.
    println!("Folder: {}", model_dir.display());

    let t0 = Instant::now();
    let engine = SttEngine::new(&model_dir, spec, options.device);
    if let Err(e) = engine.prepare() {
        eprintln!("Failed to prepare engine: {e}");
        std::process::exit(1);
    }
    if engine.device() != options.device {
        // The app goes on with the CPU. A result of the bench would be wrong.
        eprintln!("The GPU did not load the model.");
        std::process::exit(1);
    }
    println!("Init: {} ms", t0.elapsed().as_millis());
    let take_options = TakeOptions {
        use_dictionary: options.use_dictionary,
    };

    for run in 1..=options.repeat {
        let mut latencies = Vec::new();
        let mut busy = Duration::ZERO;
        let mut audio = 0.0_f64;
        let mut speeds = Vec::new();
        let mut errors = 0;
        let mut format_errors = 0;
        let mut reference_words = 0;
        // Takes over one window that fell back to one run of the whole take.
        let mut whole_runs = 0;
        for clip in clips {
            std::thread::sleep(options.gap);
            let rx = feed(clip, options.realtime, options.chunk_ms);
            let started = Instant::now();
            match engine.transcribe(&rx, take_options) {
                Ok(res) => {
                    busy += started.elapsed();
                    audio += f64::from(clip.duration_secs);
                    let latency_ms = res.latency(res.transcribed).total_ms();
                    latencies.push(latency_ms);
                    speeds.push(res.speed());
                    whole_runs += usize::from(res.diagnostics.whole_again);
                    println!("Trit clip={} trit_ms={}", clip.name, res.transcription_ms());
                    let mut note = String::new();
                    if let Some(reference) = &clip.reference {
                        let (e, f, w) = score(reference, &res.text);
                        errors += e;
                        format_errors += f;
                        reference_words += w;
                        note = format!(" {e}/{w} errors");
                    }
                    print_clip(clip, latency_ms, &note, res.text.trim());
                }
                Err(e) => println!("[{:.2}s] {} -> Error: {e}", clip.duration_secs, clip.name),
            }
        }
        latencies.sort_unstable();
        speeds.sort_by(f32::total_cmp);
        println!(
            "Speed run={run} speed_p50={:.0}",
            speeds.get(speeds.len() / 2).copied().unwrap_or(0.0)
        );
        if !options.realtime && latencies.len() == clips.len() {
            println!(
                "App run={run} wall_ms={:.3} realtime_x={:.2}",
                busy.as_secs_f64() * 1e3,
                audio / busy.as_secs_f64()
            );
        }
        let p50 = latencies.get(latencies.len() / 2).copied().unwrap_or(0);
        let total: u64 = latencies.iter().sum();
        let wer = if reference_words == 0 {
            f64::NAN
        } else {
            100.0 * errors as f64 / reference_words as f64
        };
        println!(
            "SUMMARY run={run} realtime={} clips={} latency_p50_ms={p50} latency_total_ms={total} wer_pct={wer:.2} errors={errors} format_errors={format_errors} words={reference_words} whole_runs={whole_runs}",
            options.realtime,
            latencies.len()
        );
    }

    engine.release();
}

/// One line for each clip. `bench/accuracy.py` and `bench/terms.py` read
/// this format (`LINE` in `accuracy.py`): change both together.
fn print_clip(clip: &Clip, ms: impl std::fmt::Display, note: &str, text: &str) {
    println!(
        "[{:.2}s] {} -> {ms} ms{note}: {text:?}",
        clip.duration_secs, clip.name
    );
}

/// Scores one transcript; returns (word errors, format errors, reference words).
fn score(reference: &str, text: &str) -> (usize, usize, usize) {
    let format = word_errors(&raw_words(reference), &raw_words(text));
    let reference = normalize_words(reference);
    (
        word_errors(&reference, &normalize_words(text)),
        format,
        reference.len(),
    )
}

fn bench_native(clips: &[Clip], options: &Options) {
    let spec = options
        .model
        .unwrap_or(voice_stt_desktop::stt::models::DEFAULT);
    let Some(model_dir) = find_dir(spec, None) else {
        if options.model.is_some() {
            eprintln!("Model {} is missing.", spec.id);
            std::process::exit(1);
        }
        println!("Skipped: model directory not found.");
        return;
    };
    let started = Instant::now();
    let load = spec.load_options(options.device);
    let engine = match Trit::load_reporting(&model_dir, &load, None) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("Failed to load the native engine: {e}");
            std::process::exit(1);
        }
    };
    println!(
        "\nNative engine. Init: {} ms",
        started.elapsed().as_millis()
    );
    println!("Folder: {}", model_dir.display());
    if options.audit_dictionary {
        // One decode per clip. Use a missing file so the audit never reads personal terms.
        let mut dictionary = voice_stt_desktop::stt::dictionary::Watch::default();
        let path = options.dir.join(".audit-empty-dictionary");
        assert!(!path.exists());
        assert!(dictionary.changed_terms(Some(&path)).unwrap().is_empty());
        if engine.uses_gpu() {
            println!("Speech backend: {}", trit::gpu_path());
        } else {
            println!("Speech backend: CPU");
        }
        for clip in clips {
            let start = Instant::now();
            let raw = engine.transcribe_with(&clip.samples, &trit::Options::language("en"));
            let decode = start.elapsed();
            let input = raw.clone();
            let start = Instant::now();
            assert!(dictionary.changed_terms(Some(&path)).is_none());
            let refresh = start.elapsed();
            let start = Instant::now();
            let formatted = dictionary.format(input);
            let format = start.elapsed();
            let row = serde_json::json!({
                "clip": clip.name, "seconds": clip.duration_secs,
                "decode_ns": decode.as_nanos(), "refresh_ns": refresh.as_nanos(),
                "format_ns": format.as_nanos(), "raw": raw, "formatted": formatted,
            });
            println!("AUDIT {row}");
        }
        return;
    }
    // TDT_DICTIONARY: one term per line. TDT_BIAS: "start,cont,margin[,min_start,min_prefix]"
    // (Canary, Moonshine).
    if let Some(path) = std::env::var_os("TDT_DICTIONARY").filter(|_| options.use_dictionary) {
        let terms: Vec<String> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        let mut weights = BiasWeights::default();
        if let Ok(spec) = std::env::var("TDT_BIAS") {
            let values: Vec<f32> = spec
                .split(',')
                .filter_map(|v| v.trim().parse().ok())
                .collect();
            if let [start, cont, margin, rest @ ..] = values.as_slice() {
                weights = BiasWeights {
                    start: *start,
                    cont: *cont,
                    margin: *margin,
                    min_start: rest.first().map_or(weights.min_start, |v| *v as usize),
                    min_prefix: rest.get(1).map_or(weights.min_prefix, |v| *v as usize),
                    ..weights
                };
            }
        }
        // TDT_TERMS: the spelling distance of the sound check of Parakeet TDT.
        if let Some(distance) = std::env::var("TDT_TERMS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
        {
            weights.distance = distance;
        }
        let skipped = engine.set_dictionary(&terms, weights);
        println!(
            "Dictionary: {} terms, {weights:?}, skipped {skipped:?}",
            terms.len() - skipped.len()
        );
    }
    whole_clips(clips, options, "native", |samples| {
        engine.transcribe_with(samples, &trit::Options::language("en"))
    });
}

/// Transcribes each whole clip in one call and reports latency and WER.
fn whole_clips(
    clips: &[Clip],
    options: &Options,
    label: &str,
    mut transcribe: impl FnMut(&[f32]) -> String,
) {
    let audio = clips
        .iter()
        .map(|c| f64::from(c.duration_secs))
        .sum::<f64>();
    if options.model.is_some() {
        transcribe(&clips[0].samples);
    }
    for run in 1..=options.repeat {
        let (mut errors, mut format_errors, mut words) = (0, 0, 0);
        let mut latencies = Vec::new();
        let mut busy = Duration::ZERO;
        for clip in clips {
            let started = Instant::now();
            let text = transcribe(&clip.samples);
            let elapsed = started.elapsed();
            busy += elapsed;
            latencies.push(elapsed);
            let mut note = String::new();
            if let Some(reference) = &clip.reference {
                let (e, f, w) = score(reference, &text);
                errors += e;
                format_errors += f;
                words += w;
                note = format!(" {e}/{w} errors");
            }
            let ms = format!("{:.1}", elapsed.as_secs_f64() * 1e3);
            print_clip(clip, ms, &note, &text);
        }
        latencies.sort_unstable();
        let total = busy.as_millis();
        println!(
            "Native run={run} wall_ms={:.3} realtime_x={:.2}",
            busy.as_secs_f64() * 1e3,
            audio / busy.as_secs_f64()
        );
        println!(
            "SUMMARY run={run} engine={label} clips={} latency_p50_ms={} latency_total_ms={total} wer_pct={:.2} errors={errors} format_errors={format_errors} words={words}",
            latencies.len(),
            latencies[latencies.len() / 2].as_millis(),
            100.0 * errors as f64 / words.max(1) as f64
        );
    }
}

fn main() {
    let options = parse_options();
    if let Ok(device) = std::env::var("TRIT_DEVICE") {
        if !device.eq_ignore_ascii_case(options.device.name()) {
            eprintln!("TRIT_DEVICE overrides the requested device. Set --device to match it.");
            std::process::exit(2);
        }
    }
    if options.device == trit::Device::Gpu {
        println!("GPU: {}", trit::gpu_adapter().expect("GPU unavailable"));
    }
    let clips = load_clips(&options.dir, options.whole);
    if clips.is_empty() {
        println!("No wav clips found in {}", options.dir.display());
        return;
    }

    println!(
        "Benchmarking {} clips from {}",
        clips.len(),
        options.dir.display()
    );
    if options.native {
        bench_native(&clips, &options);
        return;
    }
    for spec in options.model.map_or(CATALOG, std::slice::from_ref) {
        bench_model(spec, &clips, &options);
    }
}

/// PCM16 WAV as 16 kHz mono f32; None for any other format. Other rates go
/// through the app's capture resampler in 10 ms packets, as from a microphone.
fn pcm16_wav(path: &Path) -> Option<Vec<f32>> {
    let (mono, rate) = voice_stt_desktop::wav::decode_mono(&std::fs::read(path).ok()?)?;
    let Some(mut resampler) = Resampler::new(rate) else {
        return Some(mono);
    };
    let mut converted = Vec::new();
    for packet in mono.chunks((rate / 100) as usize) {
        resampler.process(packet, &mut converted);
    }
    Some(converted)
}
