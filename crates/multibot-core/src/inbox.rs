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
            let Some(label_end) = line.find(']') else {
                // A capped preview cut the link label short: keep the label text only.
                line = &line[1..];
                continue;
            };
            if line[label_end..].starts_with("](") {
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
                plain.push_str(&line[1..label_end]);
                if let Some(end) = url_end {
                    line = &line[end + 1..];
                    continue;
                }
                // The daemon caps previews mid-URL: drop the dangling URL, keep the cut mark.
                if line.ends_with('…') {
                    plain.push('…');
                }
                line = "";
                break;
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

/// Inbox preview text: [`clean_inbox_preview`] plus home-directory paths shortened to
/// their last folder or file name, so rows read `multibot` instead of
/// `/home/valentin/projects/multibot`.
pub fn inbox_preview_text(text: &str) -> String {
    clean_inbox_preview(text)
        .split(' ')
        .map(shorten_home_path_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Last folder or file name of `path` (`/home/me/projects/multibot/` -> `multibot`).
pub fn path_leaf(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|leaf| !leaf.is_empty())
        .unwrap_or(path)
}

/// Home-directory (`/home/…`, `/Users/…`, `~/…`) or Windows drive paths.
fn is_local_path(word: &str) -> bool {
    if ["/home/", "/root/", "/Users/", "~/"]
        .iter()
        .any(|prefix| word.starts_with(prefix))
    {
        return true;
    }
    let bytes = word.as_bytes();
    bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn shorten_home_path_word(word: &str) -> String {
    let core = word.trim_start_matches(['(', '[', '<', '"', '\'']);
    let prefix = &word[..word.len() - core.len()];
    let path = core.trim_end_matches([
        ')', ']', '>', '"', '\'', ',', '.', ';', ':', '!', '?', '…',
    ]);
    let suffix = &core[path.len()..];
    if is_local_path(path) {
        format!("{prefix}{}{suffix}", path_leaf(path))
    } else {
        word.to_string()
    }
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
