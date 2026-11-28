pub fn clean_inbox_preview(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for line in text.lines() {
        let mut line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            continue;
        }
        while let Some(quote) = line.strip_prefix('>') {
            line = quote.trim_start();
        }
        line = line.trim_start_matches('#').trim_start();
        while let Some(start) = line.find('[') {
            plain.push_str(&line[..start]);
            line = &line[start..];
            if let Some(label_end) = line.find("](") {
                let url_start = label_end + 2;
                let mut depth = 1;
                let url_end = line[url_start..].char_indices().find_map(|(i, ch)| {
                    match ch {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    (depth == 0).then_some(url_start + i)
                });
                if let Some(end) = url_end {
                    plain.push_str(&line[1..label_end]);
                    line = &line[end + 1..];
                    continue;
                }
            }
            plain.push('[');
            line = &line[1..];
        }
        plain.push_str(line);
        plain.push(' ');
    }
    plain
        .replace(['`', '*'], "")
        .replace("__", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn format_relative_age(timestamp_ms: i64, now_ms: i64) -> String {
    if timestamp_ms <= 0 || now_ms <= timestamp_ms {
        return "now".to_string();
    }
    let diff_secs = (now_ms - timestamp_ms) / 1000;
    if diff_secs < 60 {
        "now".to_string()
    } else if diff_secs < 3600 {
        format!("{}m", diff_secs / 60)
    } else if diff_secs < 86_400 {
        format!("{}h", diff_secs / 3600)
    } else {
        format!("{}d", diff_secs / 86_400)
    }
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
