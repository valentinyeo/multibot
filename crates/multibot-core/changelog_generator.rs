use std::collections::HashSet;

pub fn clean_subject(subject: &str) -> Option<String> {
    let (prefix, mut text) = subject.trim().split_once(':')?;
    let kind = prefix.split('(').next()?.trim_end_matches('!');
    if !matches!(kind, "feat" | "fix" | "perf" | "refactor") {
        return None;
    }
    text = text.trim();
    while let Some((body, suffix)) = text.rsplit_once('(') {
        if !body.is_empty() && !body.ends_with(' ') {
            break;
        }
        let Some(id) = suffix.strip_suffix(')') else {
            break;
        };
        let number = id.strip_prefix('#').or_else(|| id.strip_prefix("MBRU-"));
        if !number.is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())) {
            break;
        }
        text = body.trim_end();
    }
    let mut chars = text.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

pub fn is_release_tag(tag: &str) -> bool {
    tag.strip_prefix("v0.1.")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

pub fn generate_changelog(
    tags: &[&str],
    version: Option<&str>,
    mut subjects: impl FnMut(&str) -> Option<String>,
) -> Option<String> {
    let newest = tags.first()?;
    let current_title = version
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(|version| {
            let version = version.trim_start_matches('v');
            match version.split_once("-pr.") {
                Some((version, _)) => format!("v{version} (preview)"),
                None => format!("v{version}"),
            }
        })
        .unwrap_or_else(|| "Unreleased".to_string());
    let mut markdown = String::from("# Changelog\n\n");
    let mut sections = 0;
    for (index, title) in std::iter::once(current_title.as_str())
        .chain(tags.iter().take(40).copied())
        .enumerate()
    {
        let range = if index == 0 {
            format!("{newest}..HEAD")
        } else if let Some(previous) = tags.get(index) {
            format!("{previous}..{}", tags[index - 1])
        } else {
            tags[index - 1].to_string()
        };
        let log = subjects(&range)?;
        let mut seen = HashSet::new();
        let bullets: Vec<_> = log
            .lines()
            .filter_map(clean_subject)
            .filter(|bullet| seen.insert(bullet.clone()))
            .collect();
        if bullets.is_empty() {
            continue;
        }
        markdown.push_str(&format!("## {title}\n"));
        for bullet in bullets {
            markdown.push_str(&format!("- {bullet}\n"));
        }
        markdown.push('\n');
        sections += 1;
    }
    (sections > 0).then_some(markdown)
}
