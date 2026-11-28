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
        ("[unfinished](url", "[unfinished](url"),
        ("", ""),
        (" \n```rust\n```\n~~~\n~~~\n#\n> **__** ` ` *", ""),
    ] {
        assert_eq!(clean_inbox_preview(raw), expected, "preview {raw:?}");
    }
}
