//! Frozen UI states for visual capture. Active only when `TDT_PREVIEW_STATE` is set.

use crate::config::{AppStats, HistoryItem};

/// True when invoked with Rune's headless rendering/inspection CLI flags.
pub fn is_headless_cli() -> bool {
    std::env::args().any(|arg| {
        matches!(
            arg.as_str(),
            "--snap"
                | "--tree"
                | "--script"
                | "--list-scenes"
                | "--list-windows"
                | "--trace"
                | "--strip"
                | "--video"
                | "--html"
                | "--desktop"
                | "--frames"
                | "--first-pixels"
        )
    })
}

pub fn requested() -> Option<String> {
    std::env::var("TDT_PREVIEW_STATE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The day of the takes in `fixture_stats`.
pub const FIXTURE_DAY: &str = "2026-10-06";
/// The GPU of the preview states, as Trit names it.
pub const FIXTURE_GPU: &str = "NVIDIA GeForce RTX 4090, CUDA sm_89, f16+i8 TC";

pub fn fixture_stats(count: usize) -> AppStats {
    // Real dictations, so captures of the panel show TDT in use. The first
    // runs past the four lines the latest row shows, for the expand control.
    const TEXTS: [&str; 8] = [
        "Hi Sam, thanks for the notes from today. I moved the design review to Thursday at 3 PM so the whole team can join. Can you send the updated mockups before then? I also put the open questions about the onboarding flow in the shared doc, so we can go through them first.",
        "Restart the Kubernetes pod, then check the PostgreSQL logs.",
        "Remind me to book the flight to Berlin before Friday.",
        "The build passes now. I will merge the pull request after lunch.",
        "Order more coffee for the office, the dark roast.",
        "Move the standup to 9:30 tomorrow.",
        "Send the invoice to Dana and copy the finance team.",
        "Call the dentist on Monday morning.",
    ];
    // Trit transcription times like those of real dictations of these lengths
    // (9 to 35 ms for short ones, about 170 ms for 40 words).
    const LATENCIES: [u64; 8] = [164, 27, 19, 22, 18, 15, 21, 14];
    // Seconds of speech in each of the texts.
    const SPEECH: [f32; 8] = [15.8, 3.9, 3.1, 4.2, 3.4, 2.2, 3.3, 2.1];
    let history = (0..count)
        .map(|index| HistoryItem {
            text: TEXTS[index % TEXTS.len()].to_string(),
            latency_ms: LATENCIES[index % LATENCIES.len()],
            transcription_ms: None,
            trit_ms: Some(LATENCIES[index % LATENCIES.len()]),
            timestamp: format!("{FIXTURE_DAY} 12:{:02}:00", 59 - index * 7),
            read_secs: SPEECH[index % SPEECH.len()],
            read_ms: SPEECH[index % SPEECH.len()] * 1.2 + 9.0,
            said: (index == 2).then(|| {
                "Remind me to book the flight to Rome, no wait, to Berlin before Friday.".into()
            }),
        })
        .collect();
    AppStats {
        total_words: count * 7_815,
        total_seconds: count as f32 * 3_168.0,
        total_transcriptions: count * 404,
        last_latency_ms: 180,
        history,
    }
}
