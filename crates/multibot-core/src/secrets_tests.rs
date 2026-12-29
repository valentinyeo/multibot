use super::*;

/// Built from parts so secret scanners never mistake these fixtures for live keys.
fn key(prefix: &str, suffix: &str) -> String {
    format!("{prefix}{suffix}")
}

const BODY: &str = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6";

fn found(text: &str) -> Vec<(String, String)> {
    detect_pasted_secrets(text)
        .secrets
        .into_iter()
        .map(|s| (s.name, s.value))
        .collect()
}

#[test]
fn every_known_key_shape_is_taken_out_of_the_text() {
    let aws = key("AK", "IAQ7Z2M4N8P1R5T9V3");
    let google = key("AI", &format!("za{BODY}xyz"));
    let jwt = [
        key("ey", "JhbGciOiJIUzI1NiJ9"),
        key("ey", "JzdWIiOiIxMjM0NTY3ODkwIn0"),
        "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9P".to_string(),
    ]
    .join(".");
    for (value, name) in [
        (
            key("sk-", &format!("ant-api03-{BODY}")),
            "ANTHROPIC_API_KEY",
        ),
        (key("sk-", &format!("proj-{BODY}")), "OPENAI_API_KEY"),
        (key("sk-", BODY), "OPENAI_API_KEY"),
        (key("gh", &format!("p_{BODY}")), "GITHUB_TOKEN"),
        (key("gh", &format!("o_{BODY}")), "GITHUB_TOKEN"),
        (key("gh", &format!("u_{BODY}")), "GITHUB_TOKEN"),
        (key("gh", &format!("s_{BODY}")), "GITHUB_TOKEN"),
        (key("github_", &format!("pat_{BODY}")), "GITHUB_TOKEN"),
        (key("xo", &format!("xb-{BODY}")), "SLACK_TOKEN"),
        (key("xo", &format!("xp-{BODY}")), "SLACK_TOKEN"),
        (key("xo", &format!("xa-{BODY}")), "SLACK_TOKEN"),
        (key("xa", &format!("pp-{BODY}")), "SLACK_TOKEN"),
        (google, "GOOGLE_API_KEY"),
        (aws, "AWS_ACCESS_KEY_ID"),
        (key("sk_", &format!("live_{BODY}")), "STRIPE_SECRET_KEY"),
        (key("rk_", &format!("live_{BODY}")), "STRIPE_RESTRICTED_KEY"),
        (key("wh", &format!("sec_{BODY}")), "STRIPE_WEBHOOK_SECRET"),
        (jwt, "JWT_TOKEN"),
    ] {
        let alone = detect_pasted_secrets(&value);
        assert_eq!(alone.cleaned_text, "", "{name}");
        assert_eq!(alone.secrets.len(), 1, "{name}");
        assert_eq!(alone.secrets[0].name, name);
        assert_eq!(alone.secrets[0].value, value);
        assert_eq!(alone.secrets[0].kind, DetectedSecretKind::RawKey);

        let sentence = detect_pasted_secrets(&format!("Use {value}, then deploy."));
        assert_eq!(sentence.cleaned_text, format!("Use {name}, then deploy."));
    }
}

#[test]
fn an_env_block_keeps_only_its_harmless_lines() {
    let openai = key("sk-", &format!("proj-{BODY}"));
    let database = key("postgres://app:", "hunter22@db/prod");
    let text = format!(
        "# prod\nNODE_ENV=production\nPORT=3000\nVITE_API_TOKEN={BODY}\nNEXT_PUBLIC_KEY={BODY}\n\
         export OPENAI_API_KEY={openai}\nDB_PASSWORD=\"correct horse battery\"\n\
         DATABASE_URL={database}\nSTRIPE_KEY=op://prod/stripe/key\n"
    );
    let scan = detect_pasted_secrets(&text);
    assert_eq!(
        scan.cleaned_text,
        format!(
            "# prod\nNODE_ENV=production\nPORT=3000\nVITE_API_TOKEN={BODY}\nNEXT_PUBLIC_KEY={BODY}\n"
        )
    );
    let secrets: Vec<_> = scan
        .secrets
        .iter()
        .map(|s| (s.name.as_str(), s.value.as_str(), s.kind))
        .collect();
    assert_eq!(
        secrets,
        [
            (
                "OPENAI_API_KEY",
                openai.as_str(),
                DetectedSecretKind::EnvAssignment
            ),
            (
                "DB_PASSWORD",
                "correct horse battery",
                DetectedSecretKind::EnvAssignment
            ),
            (
                "DATABASE_URL",
                database.as_str(),
                DetectedSecretKind::EnvAssignment
            ),
            (
                "STRIPE_KEY",
                "op://prod/stripe/key",
                DetectedSecretKind::OnePasswordRef
            ),
        ]
    );
}

#[test]
fn values_named_as_public_are_left_alone() {
    let stripe = key("pk_", &format!("test_{BODY}"));
    for (name, value) in [
        ("PUBLIC_TOKEN", BODY),
        ("NUXT_PUBLIC_API_KEY", BODY),
        ("REACT_APP_PUBLIC_SECRET", BODY),
        ("STRIPE_PUBLISHABLE_KEY", stripe.as_str()),
    ] {
        let text = [name, value].join("=");
        let scan = detect_pasted_secrets(&text);
        assert!(scan.secrets.is_empty(), "{name}: {:?}", scan.secrets);
        assert_eq!(scan.cleaned_text, text);
    }
}

#[test]
fn placeholders_and_code_are_left_alone() {
    for text in [
        "HOST=server-with-a-long-name.internal",
        "PATH=/usr/local/bin:/usr/bin",
        "API_KEY=changeme",
        "API_KEY=your_key_here",
        "API_KEY=<paste-key-here>",
        "API_KEY=xxxxxxxxxxxx",
        "API_TOKEN=true",
        "API_TOKEN=false",
        "API_TOKEN=1234567890",
        "API_TOKEN=short1",
        "OPENAI_API_KEY=sk-...",
        "OPENAI_API_KEY=${OPENAI_API_KEY}",
        "SSH_KEY_PATH=/home/me/.ssh/id_ed25519",
        "AUTH_URL=https://auth.internal/login",
        "GIT_COMMIT=9f8e7d6c5b4a39281706f5e4d3c2b1a098765432",
        "const token = await getToken();",
        "token=getTokenFromRequest(req)",
        "SESSION_TOKEN=getTokenFromRequest(req)",
        "task-management-system-for-teams-2026",
        "the sk-loading-indicator-wrapper-element class",
        "Read op://not-a-reference please",
        "Just a normal sentence, with nothing in it.",
        "",
    ] {
        let scan = detect_pasted_secrets(text);
        assert!(scan.secrets.is_empty(), "{text}: {:?}", scan.secrets);
        assert_eq!(scan.cleaned_text, text);
    }
}

#[test]
fn secrets_inside_commands_urls_and_json_are_found() {
    let google = key("AI", &format!("za{BODY}xyz"));
    let anthropic = key("sk-", &format!("ant-{BODY}"));
    assert_eq!(
        found(&format!("curl https://api.test/v1?key={google}")),
        vec![("GOOGLE_API_KEY".to_string(), google)]
    );
    assert_eq!(
        found(&format!(r#"{{"apiKey":"{anthropic}"}}"#)),
        vec![("ANTHROPIC_API_KEY".to_string(), anthropic)]
    );
    let command = detect_pasted_secrets("DEPLOY_TOKEN=s3cretvalue ./deploy.sh");
    assert_eq!(command.cleaned_text, "DEPLOY_TOKEN ./deploy.sh");
    assert_eq!(command.secrets[0].value, "s3cretvalue");
}

#[test]
fn two_values_with_one_name_stay_apart_and_repeats_collapse() {
    let first = key("sk-", &format!("proj-1{BODY}"));
    let second = key("sk-", &format!("proj-2{BODY}"));
    let scan = detect_pasted_secrets(&format!("a {first} b {second} c {first}"));
    assert_eq!(
        scan.cleaned_text,
        "a OPENAI_API_KEY b OPENAI_API_KEY_2 c OPENAI_API_KEY"
    );
    assert_eq!(scan.secrets.len(), 2);
}

#[test]
fn unicode_and_windows_line_ends_survive() {
    let scan = detect_pasted_secrets("Grüße 🚀\r\nAPI_KEY=s3cretvalue\r\nweiter");
    assert_eq!(scan.cleaned_text, "Grüße 🚀\r\nweiter");
    assert_eq!(scan.secrets[0].value, "s3cretvalue");
}

#[test]
fn masks_show_four_characters_at_most_and_hide_short_secrets() {
    assert_eq!(mask_secret_value("abcdefgh1234"), "••••1234");
    assert_eq!(mask_secret_value("12345678"), "••••5678");
    for short in ["", "1", "1234", "1234567"] {
        assert_eq!(mask_secret_value(short), "••••");
    }
    assert_eq!(mask_secret_value("ééééüüüü"), "••••üüüü");
}

#[test]
fn debug_output_hides_the_value() {
    let scan = detect_pasted_secrets("API_KEY=s3cretvalue");
    assert!(!format!("{scan:?}").contains("s3cretvalue"));
}

fn staged(text: &str) -> DetectedSecret {
    match parse_secret_slash_command(text) {
        Some(SecretSlashCommand::Stage(secret)) => secret,
        other => panic!("{text}: {other:?}"),
    }
}

#[test]
fn secret_command_accepts_values_and_1password_references() {
    for (text, name, value, label) in [
        ("/secret API_KEY=abc", "API_KEY", "abc", "API_KEY ••••"),
        (
            "  /secret DB = \"my pass word\" ",
            "DB",
            "my pass word",
            "DB ••••word",
        ),
        (
            "/secret STRIPE op://prod/stripe/key",
            "STRIPE",
            "op://prod/stripe/key",
            "STRIPE (1Password)",
        ),
        (
            "/secret STRIPE=op://prod/stripe/key",
            "STRIPE",
            "op://prod/stripe/key",
            "STRIPE (1Password)",
        ),
        (
            "/secret op://prod/stripe/api-key",
            "STRIPE_API_KEY",
            "op://prod/stripe/api-key",
            "STRIPE_API_KEY (1Password)",
        ),
    ] {
        let secret = staged(text);
        assert_eq!(
            (secret.name.as_str(), secret.value.as_str()),
            (name, value),
            "{text}"
        );
        assert_eq!(secret.masked_label(), label);
        let input = secret.to_input();
        assert_ne!(input.value.is_some(), input.op_ref.is_some(), "{text}");
    }
    let pem = staged("/secret SSH=-----BEGIN KEY-----\nabc\n-----END KEY-----");
    assert!(pem.value.ends_with("-----END KEY-----"));
}

#[test]
fn malformed_secret_commands_are_flagged_instead_of_passed_through() {
    for text in [
        "/secret",
        "/secret ",
        "/secret abc123",
        "/secret NAME value",
        "/secret NAME=",
        "/secret NAME=\"\"",
        "/secret bad name=value",
        "/secret NAME op://vault/item with space/field",
        "/secret NAME=op://vault/item",
        "/secret NAME=value\nplease deploy",
        "/secret=NAME",
    ] {
        assert_eq!(
            parse_secret_slash_command(text),
            Some(SecretSlashCommand::Invalid),
            "{text}"
        );
    }
    for text in [
        "/secrets",
        "/secret-scan now",
        "/secret/file",
        "say /secret A=b",
        "",
    ] {
        assert_eq!(parse_secret_slash_command(text), None, "{text}");
    }
}

#[test]
fn prompt_line_names_the_file_and_never_a_value() {
    let line = staged_secret_prompt_line(&StagedSecretRef {
        name: "API_KEY".into(),
        path: "/home/u/.multibot/secrets/API_KEY-1.secret".into(),
        expires_at_ms: 1,
    });
    assert_eq!(
        line,
        "[Secret API_KEY stored privately at /home/u/.multibot/secrets/API_KEY-1.secret (expires in 24h) — read from that file instead of printing it]"
    );
}
