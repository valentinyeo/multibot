use std::sync::OnceLock;

pub const CHANGELOG: &str = include_str!(concat!(env!("OUT_DIR"), "/generated_changelog.md"));

#[cfg(test)]
#[path = "../changelog_generator.rs"]
mod generator;

#[derive(Debug, PartialEq, Eq)]
pub struct ReleaseEntry<'a> {
    pub title: &'a str,
    pub bullets: Vec<&'a str>,
}

/// The changelog uses `##` release headings and single-line `-` bullets.
pub fn parse_changelog(markdown: &str) -> Vec<ReleaseEntry<'_>> {
    let mut entries: Vec<ReleaseEntry<'_>> = Vec::new();
    for line in markdown.lines().map(str::trim_start) {
        if let Some(title) = line.strip_prefix("## ") {
            entries.push(ReleaseEntry {
                title: title.trim(),
                bullets: Vec::new(),
            });
        } else if let Some(bullet) = line.strip_prefix("- ") {
            if let Some(entry) = entries.last_mut() {
                let bullet = bullet.trim();
                if !bullet.is_empty() {
                    entry.bullets.push(bullet);
                }
            }
        }
    }
    entries.retain(|entry| !entry.title.is_empty() && !entry.bullets.is_empty());
    entries
}

pub fn releases() -> &'static [ReleaseEntry<'static>] {
    static RELEASES: OnceLock<Vec<ReleaseEntry<'static>>> = OnceLock::new();
    RELEASES.get_or_init(|| parse_changelog(CHANGELOG))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_changelog_has_release_history_and_nonempty_bullets() {
        let entries = parse_changelog(include_str!("../../../CHANGELOG.md"));
        assert!(!entries.is_empty());
        assert_eq!(entries[0].title, "Unreleased");
        for version in 46..=55 {
            let title = format!("v0.1.{version}");
            assert!(entries.iter().any(|entry| entry.title == title));
        }
        for entry in entries {
            assert!(!entry.title.is_empty());
            assert!(!entry.bullets.is_empty());
            assert!(entry.bullets.iter().all(|bullet| !bullet.trim().is_empty()));
        }
    }

    #[test]
    fn embedded_changelog_has_release_history_and_nonempty_bullets() {
        let entries = releases();
        assert!(!entries.is_empty());
        for entry in entries {
            assert!(!entry.title.is_empty());
            assert!(!entry.bullets.is_empty());
            assert!(entry.bullets.iter().all(|bullet| !bullet.trim().is_empty()));
        }
    }

    #[test]
    fn cleans_user_facing_subjects_and_skips_maintenance() {
        for (subject, expected) in [
            (
                "feat(desktop): add Rooms sidebar (#49)",
                "Add Rooms sidebar",
            ),
            (
                "fix(queue): make Force Send interrupt (#50)",
                "Make Force Send interrupt",
            ),
            ("fix(chat): keep draft (MBRU-123) (#51)", "Keep draft"),
            ("perf: reduce idle memory", "Reduce idle memory"),
            ("refactor(core)!: simplify sessions", "Simplify sessions"),
            ("feat: über fast search", "Über fast search"),
            (
                "fix: preserve (useful context)",
                "Preserve (useful context)",
            ),
        ] {
            assert_eq!(generator::clean_subject(subject).as_deref(), Some(expected));
        }
        for subject in [
            "chore: update dependencies",
            "ci(build): fix workflow",
            "test: cover sidebar",
            "docs: explain releases",
            "Merge pull request #51",
            "Revert \"feat: add sidebar\"",
            "unprefixed maintenance",
            "feat: ",
            "fix: (#51)",
        ] {
            assert_eq!(generator::clean_subject(subject), None, "{subject}");
        }
    }

    #[test]
    fn generates_tag_ranges_newest_first_and_skips_empty_releases() {
        let markdown = generator::generate_changelog(
            &["v0.1.347", "v0.1.346", "v0.1.345", "v0.1.344"],
            Some("0.1.348"),
            |range| {
                Some(match range {
                    "v0.1.347..HEAD" => "feat(desktop): add Rooms sidebar (#49)\nfeat: add Rooms sidebar (MBRU-308)\nci: build",
                    "v0.1.346..v0.1.347" => "fix(queue): make Force Send interrupt (#50)",
                    "v0.1.345..v0.1.346" => "chore: rebuild\ndocs: notes",
                    "v0.1.344..v0.1.345" => "perf: reduce idle memory",
                    "v0.1.344" => "refactor: simplify sessions",
                    _ => panic!("unexpected range {range}"),
                }.to_string())
            },
        ).unwrap();
        assert_eq!(markdown, "# Changelog\n\n## v0.1.348\n- Add Rooms sidebar\n\n## v0.1.347\n- Make Force Send interrupt\n\n## v0.1.345\n- Reduce idle memory\n\n## v0.1.344\n- Simplify sessions\n\n");
        let entries = parse_changelog(&markdown);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].bullets, ["Add Rooms sidebar"]);
        assert_eq!(entries[1].title, "v0.1.347");
    }

    #[test]
    fn labels_unreleased_and_preview_builds_without_duplicate_tagged_sections() {
        for (version, title) in [
            (None, "Unreleased"),
            (Some(""), "Unreleased"),
            (Some("0.1.348-pr.51"), "v0.1.348 (preview)"),
            (Some("v0.1.348"), "v0.1.348"),
        ] {
            let markdown = generator::generate_changelog(&["v0.1.347"], version, |_| {
                Some("fix: keep drafts".to_string())
            })
            .unwrap();
            let entries = parse_changelog(&markdown);
            assert_eq!(entries[0].title, title);
            assert_eq!(entries[1].bullets, ["Keep drafts"]);
        }
        let markdown = generator::generate_changelog(&["v0.1.347"], Some("0.1.347"), |range| {
            Some(
                if range.ends_with("..HEAD") {
                    ""
                } else {
                    "fix: keep drafts"
                }
                .to_string(),
            )
        })
        .unwrap();
        let entries = parse_changelog(&markdown);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "v0.1.347");
    }

    #[test]
    fn limits_history_with_an_extra_tag_as_the_oldest_lower_boundary() {
        let tags: Vec<_> = (1..=42).rev().map(|n| format!("v0.1.{n}")).collect();
        let tags: Vec<_> = tags.iter().map(String::as_str).collect();
        let mut ranges = Vec::new();
        let markdown = generator::generate_changelog(&tags, None, |range| {
            ranges.push(range.to_string());
            Some("feat: add search".to_string())
        })
        .unwrap();
        assert_eq!(ranges.len(), 41);
        assert_eq!(ranges.last().unwrap(), "v0.1.2..v0.1.3");
        let entries = parse_changelog(&markdown);
        assert_eq!(entries.len(), 41);
        assert_eq!(entries.last().unwrap().title, "v0.1.3");
    }

    #[test]
    fn missing_or_empty_git_history_requests_the_archive_fallback() {
        assert!(generator::generate_changelog(&[], None, |_| panic!("no tags")).is_none());
        assert!(generator::generate_changelog(&["v0.1.347"], None, |_| None).is_none());
        assert!(generator::generate_changelog(&["v0.1.347"], None, |_| {
            Some("ci: rebuild\nchore: release".to_string())
        })
        .is_none());
        assert!(generator::generate_changelog(&["v0.1.347"], None, |range| {
            (range == "v0.1.347..HEAD").then(|| "feat: add search".to_string())
        })
        .is_none());
    }

    #[test]
    fn only_stable_release_tags_belong_in_history() {
        assert!(generator::is_release_tag("v0.1.347"));
        for tag in ["v0.1.348-pr.51", "v0.1.348-beta", "v0.1.", "v0.2.0"] {
            assert!(!generator::is_release_tag(tag));
        }
    }

    #[test]
    fn parses_release_sections_in_order_without_preamble_or_empty_entries() {
        let entries = parse_changelog(
            "# Changelog\r\n- Preamble\r\n\r\n## Unreleased\r\n- Offline notes\r\n\
             ## v1.2.0\n\n- First change\n- Second change\n## Empty\n- \n## \n- Orphan\n",
        );
        assert_eq!(
            entries,
            vec![
                ReleaseEntry {
                    title: "Unreleased",
                    bullets: vec!["Offline notes"],
                },
                ReleaseEntry {
                    title: "v1.2.0",
                    bullets: vec!["First change", "Second change"],
                },
            ]
        );
        assert!(parse_changelog("").is_empty());
    }
}
