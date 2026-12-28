pub fn format_latency_ms(latency_ms: u64) -> String {
    if latency_ms == 0 {
        "<1 ms".to_string()
    } else if latency_ms < 1000 {
        format!("{latency_ms} ms")
    } else {
        format!("{:.1} s", latency_ms as f32 / 1e3)
    }
}

/// `YYYY-MM-DD HH:MM:SS` as a person says it: `Today 12:04`, `Dec 22, 12:04`.
pub fn short_time(timestamp: &str, now: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parts = || {
        let (date, time) = timestamp.split_once(' ')?;
        let time = time.get(..5)?;
        if now.starts_with(date) {
            return Some(format!("Today {time}"));
        }
        let mut date = date.split('-').skip(1);
        let month: usize = date.next()?.parse().ok()?;
        let day: u8 = date.next()?.parse().ok()?;
        Some(format!(
            "{} {day}, {time}",
            MONTHS.get(month.checked_sub(1)?)?
        ))
    };
    parts().unwrap_or_else(|| timestamp.to_string())
}

/// Apple Silicon reports the same chip name for the CPU and the GPU.
/// Keep the backend from Trit so both Stats and Settings identify Metal.
pub fn adapter_name(adapter: &str) -> String {
    let mut fields = adapter.split(',').map(str::trim);
    let name = fields.next().unwrap_or_default();
    match fields.next() {
        Some("Metal") => format!("Metal GPU ({name})"),
        _ => name.strip_prefix("NVIDIA ").unwrap_or(name).to_string(),
    }
}

/// `31262` as `31,262`.
pub fn format_count(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn format_duration(secs: f32) -> String {
    let total = secs.max(0.0) as u64;
    if total < 60 {
        format!("{total}s")
    } else if total < 3600 {
        format!("{}m {:02}s", total / 60, total % 60)
    } else {
        format!("{}h {:02}m", total / 3600, (total % 3600) / 60)
    }
}

pub fn clip_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut clipped: String = trimmed.chars().take(max_chars - 1).collect();
    clipped.push('…');
    clipped
}

/// The overlay has room for one short sentence. Details shows the full message.
pub fn first_sentence(text: &str) -> &str {
    let trimmed = text.trim();
    trimmed
        .match_indices(['.', '!', '?'])
        .find(|(end, _)| trimmed[end + 1..].starts_with(char::is_whitespace))
        .map_or(trimmed, |(end, _)| &trimmed[..end])
}

#[cfg(test)]
mod tests {
    use super::{adapter_name, format_latency_ms};

    #[test]
    fn apple_gpu_labels_keep_the_metal_backend() {
        for adapter in [
            "Apple M5 Pro, Metal, f16 (native Metal 4 tensor ops)",
            "Apple M5 Pro, Metal, f16 (native Metal 3 simdgroup_matrix)",
        ] {
            assert_eq!(adapter_name(adapter), "Metal GPU (Apple M5 Pro)");
        }
        assert_eq!(
            adapter_name("NVIDIA GeForce RTX 4090, CUDA sm_89, f16+i8 TC"),
            "GeForce RTX 4090"
        );
        assert_eq!(
            adapter_name("Radeon RX 7900, Vulkan, f16"),
            "Radeon RX 7900"
        );
        assert_eq!(adapter_name("Some GPU"), "Some GPU");
    }

    #[test]
    fn submillisecond_wait_does_not_claim_instant_delivery() {
        assert_eq!(format_latency_ms(0), "<1 ms");
        assert_eq!(format_latency_ms(1), "1 ms");
        assert_eq!(format_latency_ms(999), "999 ms");
        assert_eq!(format_latency_ms(1500), "1.5 s");
    }
}
