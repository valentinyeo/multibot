use super::*;

#[test]
fn inbox_preview_strips_markdown_and_collapses_whitespace() {
    for (raw, expected) in [
        (
            "**bold** and __strong__ with *italics*",
            "bold and strong with italics",
        ),
        ("Use `code` and ``more code``", "Use code and more code"),
        (
            "# heading\n## subheading\n> quote\n* bullet",
            "heading subheading quote bullet",
        ),
        (
            "Read [link](https://example.com) and [docs](https://example.com/docs)",
            "Read link and docs",
        ),
        (
            "```rust\nlet answer = 42;\n```\n~~~text\nready\n~~~",
            "let answer = 42; ready",
        ),
        ("  one\t two\n\n three\u{a0}four  ", "one two three four"),
        ("**Résumé** [文書](https://example.com)", "Résumé 文書"),
        ("[link](https://example.com/docs_(v2)) next", "link next"),
        ("> ## **Quoted heading**", "Quoted heading"),
        ("plain /srv/my_app and C#", "plain /srv/my_app and C#"),
        ("[unfinished](url", "unfinished"),
        (
            "Both gone: [Remove deprecated skills](https://github.com/inne-marketing/i…",
            "Both gone: Remove deprecated skills…",
        ),
        (
            "Still waiting on you on [Remove client data from histor…",
            "Still waiting on you on Remove client data from histor…",
        ),
        ("[a] and [b](https://example.com)", "[a] and b"),
        ("", ""),
        (" \n```rust\n```\n~~~\n~~~\n#\n> **__** ` ` *", ""),
    ] {
        assert_eq!(clean_inbox_preview(raw), expected, "preview {raw:?}");
    }
}

#[test]
fn inbox_preview_text_shows_folder_names_instead_of_local_paths() {
    for (raw, expected) in [
        ("/home/valentin/projects/multibot", "multibot"),
        ("/home/inne/projects/inne-cro/", "inne-cro"),
        (
            "Edited (/home/valentin/projects/multibot/crates/inbox.rs).",
            "Edited (inbox.rs).",
        ),
        ("cwd ~/projects/postbox-rs, ready", "cwd postbox-rs, ready"),
        ("/Users/val/code/app and C:\\Users\\val\\repo", "app and repo"),
        (
            "Read [the PR](https://github.com/org/repo/pull/208) in /root/work/api",
            "Read the PR in api",
        ),
        (
            "plain /srv/my_app and C# and /inne-mode",
            "plain /srv/my_app and C# and /inne-mode",
        ),
        ("https://example.com/home/page stays", "https://example.com/home/page stays"),
        ("", ""),
    ] {
        let shown = inbox_preview_text(raw);
        assert_eq!(shown, expected, "preview {raw:?}");
        assert!(!shown.contains("/home/"), "raw home path leaked: {shown:?}");
    }
}

#[test]
fn path_leaf_keeps_the_last_folder_name() {
    for (path, leaf) in [
        ("/home/valentin/projects/multibot/", "multibot"),
        ("C:\\projects\\postbox-rs\\", "postbox-rs"),
        ("multibot", "multibot"),
        ("/", "/"),
        ("~", "~"),
    ] {
        assert_eq!(path_leaf(path), leaf, "path {path:?}");
    }
}
