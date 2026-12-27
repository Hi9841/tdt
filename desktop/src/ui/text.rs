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

/// The adapter of Trit (`NVIDIA GeForce RTX 4090, CUDA sm_89, f16+i8 TC`)
/// without the maker and the technical part.
pub fn adapter_name(adapter: &str) -> String {
    let name = adapter.split(',').next().unwrap_or(adapter).trim();
    name.strip_prefix("NVIDIA ").unwrap_or(name).to_string()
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

/// The whole words at the end of `text` that `max_chars` characters hold, and
/// at least the last one.
pub fn last_words(text: &str, max_chars: usize) -> &str {
    let mut start = text.len();
    for word in text.split_whitespace().rev() {
        let at = word.as_ptr() as usize - text.as_ptr() as usize;
        if start < text.len() && text[at..].chars().count() > max_chars {
            break;
        }
        start = at;
    }
    &text[start..]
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
    use super::format_latency_ms;

    #[test]
    fn submillisecond_wait_does_not_claim_instant_delivery() {
        assert_eq!(format_latency_ms(0), "<1 ms");
        assert_eq!(format_latency_ms(1), "1 ms");
        assert_eq!(format_latency_ms(999), "999 ms");
        assert_eq!(format_latency_ms(1500), "1.5 s");
    }
}
