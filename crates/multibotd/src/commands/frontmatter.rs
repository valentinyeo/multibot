use super::*;

pub(super) struct Frontmatter {
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) user_invocable: Option<String>,
    pub(super) body: String,
}

pub(super) fn parse_frontmatter(raw: &str) -> Frontmatter {
    let normalized = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n");
    if !normalized.starts_with("---\n") {
        return Frontmatter {
            name: None,
            description: None,
            user_invocable: None,
            body: normalized,
        };
    }

    let rest = &normalized[4..];
    let (header, body) = if let Some(after_dash) = rest.strip_prefix("---") {
        let after_ws = after_dash.trim_start_matches([' ', '\t']);
        if let Some(after_nl) = after_ws.strip_prefix('\n') {
            ("", after_nl.to_string())
        } else if after_ws.is_empty() {
            ("", String::new())
        } else if let Some(close_idx) = rest.find("\n---") {
            let after_close = &rest[close_idx + 4..];
            let body = after_close
                .trim_start_matches([' ', '\t'])
                .strip_prefix('\n')
                .unwrap_or(after_close)
                .to_string();
            (&rest[..close_idx], body)
        } else {
            return Frontmatter {
                name: None,
                description: None,
                user_invocable: None,
                body: normalized,
            };
        }
    } else if let Some(close_idx) = rest.find("\n---") {
        let after_close = &rest[close_idx + 4..];
        let body = after_close
            .trim_start_matches([' ', '\t'])
            .strip_prefix('\n')
            .unwrap_or(after_close)
            .to_string();
        (&rest[..close_idx], body)
    } else {
        return Frontmatter {
            name: None,
            description: None,
            user_invocable: None,
            body: normalized,
        };
    };

    let mut fields: HashMap<String, String> = HashMap::new();
    let mut active_key: Option<String> = None;

    for line in header.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if is_indented {
            if let Some(ref k) = active_key {
                let piece = line.trim();
                if !piece.is_empty() {
                    let entry = fields.entry(k.clone()).or_default();
                    if !entry.is_empty() {
                        entry.push(' ');
                    }
                    entry.push_str(piece);
                }
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let raw_val = v.trim();
            let block_indicator = strip_inline_yaml_comment(raw_val);
            if matches!(block_indicator, ">" | "|" | ">-" | "|-") {
                fields.insert(key.clone(), String::new());
                active_key = Some(key);
            } else {
                let unquoted = parse_yaml_scalar(raw_val);
                fields.insert(key.clone(), unquoted);
                active_key = Some(key);
            }
        } else {
            active_key = None;
        }
    }

    let clean = |k: &str| {
        fields
            .get(k)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
    };

    Frontmatter {
        name: clean("name"),
        description: clean("description"),
        user_invocable: clean("user-invocable"),
        body,
    }
}

pub(super) fn strip_inline_yaml_comment(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.starts_with('#') {
        return "";
    }
    let bytes = trimmed.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] == b'#' && matches!(bytes[i - 1], b' ' | b'\t') {
            return trimmed[..i].trim_end();
        }
    }
    trimmed
}

pub(super) fn parse_yaml_scalar(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(quote) = trimmed.chars().next().filter(|&c| c == '"' || c == '\'') {
        // Find matching closing quote (respecting \" escape for double quotes)
        let mut escaped = false;
        for (idx, ch) in trimmed.char_indices().skip(1) {
            if quote == '"' && ch == '\\' && !escaped {
                escaped = true;
                continue;
            }
            if ch == quote && !escaped {
                let remainder = trimmed[idx + ch.len_utf8()..].trim();
                if remainder.is_empty() || remainder.starts_with('#') {
                    return trimmed[1..idx].to_string();
                }
            }
            escaped = false;
        }
        return trimmed.to_string();
    }
    strip_inline_yaml_comment(trimmed).to_string()
}

pub(super) fn clean_cmd_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches(['/', '$']).trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(super) fn first_body_line(body: &str) -> String {
    body.lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

pub(super) fn cap_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        if idx + ch.len_utf8() > max_bytes {
            break;
        }
        end = idx + ch.len_utf8();
    }
    s[..end].to_string()
}
