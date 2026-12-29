use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_HOME: AtomicU64 = AtomicU64::new(1);

fn temp_home() -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "multibotd-secrets-{}-{}",
        std::process::id(),
        NEXT_HOME.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&home).unwrap();
    home
}

fn plain(name: &str, value: &str) -> SecretInput {
    SecretInput {
        name: name.into(),
        value: Some(value.into()),
        op_ref: None,
    }
}

fn from_op(name: &str, op_ref: &str) -> SecretInput {
    SecretInput {
        name: name.into(),
        value: None,
        op_ref: Some(op_ref.into()),
    }
}

#[tokio::test]
async fn each_secret_gets_its_own_private_file() {
    let home = temp_home();
    let references = stage(
        home.clone(),
        None,
        vec![plain("SAME", "first"), plain("SAME", "second")],
    )
    .await
    .unwrap();
    assert_eq!(references.len(), 2);
    assert_ne!(references[0].path, references[1].path);
    for (reference, value) in references.iter().zip(["first", "second"]) {
        let path = Path::new(&reference.path);
        assert!(path.starts_with(home.join(SECRETS_DIR)));
        assert_eq!(fs::read_to_string(path).unwrap(), value);
        assert!(reference.expires_at_ms > now_ms() as u64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
    }
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn only_files_older_than_a_day_are_swept() {
    let home = temp_home();
    let dir = home.join(SECRETS_DIR);
    fs::create_dir_all(&dir).unwrap();
    for (name, hours) in [("old.secret", 25), ("fresh.secret", 23)] {
        let file = fs::File::create(dir.join(name)).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
            .unwrap();
    }
    stage(home.clone(), None, vec![plain("A", "value")])
        .await
        .unwrap();
    assert!(!dir.join("old.secret").exists());
    assert!(dir.join("fresh.secret").exists());
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn bad_input_stores_nothing_and_never_echoes_the_value() {
    let home = temp_home();
    let both = SecretInput {
        op_ref: Some("op://v/i/f".into()),
        ..plain("BOTH", "hidden-value")
    };
    let neither = SecretInput {
        value: None,
        ..plain("NEITHER", "")
    };
    for bad in [
        plain("../escape", "hidden-value"),
        plain("a b", "hidden-value"),
        plain("EMPTY", ""),
        from_op("REF", "op://vault/item/$(touch pwned)"),
        from_op("REF", "op://vault/item"),
        both,
        neither,
    ] {
        let error = stage(home.clone(), None, vec![plain("GOOD", "hidden-value"), bad])
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains("hidden-value"), "{error:#}");
    }
    assert!(stage(home.clone(), None, Vec::new()).await.is_err());
    assert!(!home.join(SECRETS_DIR).exists());
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn a_missing_1password_cli_says_what_to_do() {
    let home = temp_home();
    let error = stage(home.clone(), None, vec![from_op("KEY", "op://v/i/f")])
        .await
        .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.starts_with("KEY: "), "{message}");
    assert!(message.contains("not installed"), "{message}");
    assert!(!home.join(SECRETS_DIR).exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn op_errors_become_one_clear_line() {
    assert!(op_failure("[ERROR] account is not signed in").contains("op signin"));
    assert!(op_failure("[ERROR] No accounts configured").contains("op signin"));
    assert_eq!(
        op_failure("\n[ERROR] item not found\nmore"),
        "1Password could not read this reference: [ERROR] item not found"
    );
}
