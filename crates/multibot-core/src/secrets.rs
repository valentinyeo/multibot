//! Finds API keys and `NAME=value` secrets in pasted text and parses `/secret`.
//!
//! Everything here is pure. The desktop holds what it finds in memory only and hands it to the
//! host with `ClientRequest::StageSecrets`.

use multibot_proto::{SecretInput, StagedSecretRef, is_valid_op_ref, is_valid_secret_name};
use std::fmt;

pub const SECRET_COMMAND_USAGE: &str =
    "Use /secret NAME=value, or /secret NAME op://vault/item/field for 1Password.";

const MASK: &str = "••••";
const MIN_SECRET_CHARS: usize = 8;

/// Key prefix, the name a bare key gets, and the fewest characters after the prefix.
/// The first matching prefix decides, so longer prefixes come before shorter ones.
const KEY_PATTERNS: &[(&str, &str, usize)] = &[
    ("sk-ant-", "ANTHROPIC_API_KEY", 20),
    ("sk-proj-", "OPENAI_API_KEY", 20),
    ("sk-or-", "OPENROUTER_API_KEY", 20),
    ("sk-", "OPENAI_API_KEY", 21),
    ("github_pat_", "GITHUB_TOKEN", 20),
    ("ghp_", "GITHUB_TOKEN", 20),
    ("gho_", "GITHUB_TOKEN", 20),
    ("ghu_", "GITHUB_TOKEN", 20),
    ("ghs_", "GITHUB_TOKEN", 20),
    ("xoxb-", "SLACK_TOKEN", 10),
    ("xoxp-", "SLACK_TOKEN", 10),
    ("xoxa-", "SLACK_TOKEN", 10),
    ("xapp-", "SLACK_TOKEN", 10),
    ("AIza", "GOOGLE_API_KEY", 30),
    ("AKIA", "AWS_ACCESS_KEY_ID", 16),
    ("sk_live_", "STRIPE_SECRET_KEY", 16),
    ("rk_live_", "STRIPE_RESTRICTED_KEY", 16),
    ("whsec_", "STRIPE_WEBHOOK_SECRET", 16),
];

const BENIGN_NAMES: &[&str] = &[
    "NODE_ENV", "PORT", "HOST", "TZ", "LANG", "PWD", "HOME", "PATH", "SHELL", "USER",
];
/// Endings that mark a name part as secret on their own, so `accessToken` counts too.
const SECRET_ENDINGS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PASSPHRASE",
    "APIKEY",
    "CREDENTIAL",
    "CREDENTIALS",
];
/// Name parts that mean a secret only next to another part, such as `DB_PASS`.
const SECRET_PARTS: &[&str] = &["KEY", "PAT", "PASS", "PWD", "AUTH", "DSN"];
/// Name parts whose values look random without being secret.
const IDENTIFIER_PARTS: &[&str] = &[
    "SHA", "HASH", "DIGEST", "CHECKSUM", "COMMIT", "ID", "UUID", "VERSION", "TAG",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedSecretKind {
    RawKey,
    EnvAssignment,
    OnePasswordRef,
}

/// `value` is the raw secret, or the `op://` reference for `OnePasswordRef`.
#[derive(Clone, PartialEq, Eq)]
pub struct DetectedSecret {
    pub name: String,
    pub value: String,
    pub kind: DetectedSecretKind,
}

impl fmt::Debug for DetectedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DetectedSecret")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("kind", &self.kind)
            .finish()
    }
}

impl DetectedSecret {
    /// What a chip shows: `NAME ••••1234`, or `NAME (1Password)`.
    pub fn masked_label(&self) -> String {
        match self.kind {
            DetectedSecretKind::OnePasswordRef => format!("{} (1Password)", self.name),
            _ => format!("{} {}", self.name, mask_secret_value(&self.value)),
        }
    }

    /// The text to put back when the user keeps it raw.
    pub fn raw_text(&self) -> String {
        match self.kind {
            DetectedSecretKind::EnvAssignment => format!("{}={}", self.name, self.value),
            _ => self.value.clone(),
        }
    }

    pub fn to_input(&self) -> SecretInput {
        let is_ref = self.kind == DetectedSecretKind::OnePasswordRef;
        SecretInput {
            name: self.name.clone(),
            value: (!is_ref).then(|| self.value.clone()),
            op_ref: is_ref.then(|| self.value.clone()),
        }
    }
}

/// `cleaned_text` is the pasted text with every secret taken out. Lines that held nothing else
/// are gone, and a secret inside a sentence is replaced by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretPasteScan {
    pub cleaned_text: String,
    pub secrets: Vec<DetectedSecret>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSlashCommand {
    Stage(DetectedSecret),
    /// It is a `/secret` command, but not a usable one. It may still hold a secret, so it must
    /// not be sent.
    Invalid,
}

/// Shows the last four characters at most, and none of a secret shorter than eight.
pub fn mask_secret_value(value: &str) -> String {
    let count = value.chars().count();
    if count < MIN_SECRET_CHARS {
        return MASK.to_string();
    }
    let tail: String = value.chars().skip(count - 4).collect();
    format!("{MASK}{tail}")
}

/// The line an agent reads instead of the secret.
pub fn staged_secret_prompt_line(reference: &StagedSecretRef) -> String {
    format!(
        "[Secret {} stored privately at {} (expires in 24h) — read from that file instead of printing it]",
        reference.name, reference.path
    )
}

pub fn detect_pasted_secrets(text: &str) -> SecretPasteScan {
    let mut secrets: Vec<DetectedSecret> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let hits = scan_line(line);
        if hits.is_empty() {
            lines.push(line.to_string());
            continue;
        }
        let mut replaced = String::new();
        let mut remainder = String::new();
        let mut last = 0;
        for hit in hits {
            let name = add_unique(&mut secrets, hit.secret);
            replaced.push_str(&line[last..hit.start]);
            remainder.push_str(&line[last..hit.start]);
            replaced.push_str(&name);
            last = hit.end;
        }
        replaced.push_str(&line[last..]);
        remainder.push_str(&line[last..]);
        let remainder = remainder.trim();
        let remainder = remainder.strip_prefix("export").unwrap_or(remainder);
        if remainder.chars().any(char::is_alphanumeric) {
            lines.push(replaced);
        }
    }
    let cleaned_text = if secrets.is_empty() {
        text.to_string()
    } else {
        let joined = lines.join("\n");
        if joined.trim().is_empty() {
            String::new()
        } else {
            joined
        }
    };
    SecretPasteScan {
        cleaned_text,
        secrets,
    }
}

/// `None` means the text is not a `/secret` command at all.
pub fn parse_secret_slash_command(text: &str) -> Option<SecretSlashCommand> {
    let args = text.trim().strip_prefix("/secret")?;
    // `/secrets` and `/secret/path` are something else.
    if args
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | ':'))
    {
        return None;
    }
    Some(
        parse_secret_args(args.trim())
            .map_or(SecretSlashCommand::Invalid, SecretSlashCommand::Stage),
    )
}

fn parse_secret_args(args: &str) -> Option<DetectedSecret> {
    if is_valid_op_ref(args) {
        return Some(DetectedSecret {
            name: op_ref_name(args),
            value: args.to_string(),
            kind: DetectedSecretKind::OnePasswordRef,
        });
    }
    let args = args.strip_prefix("export ").map_or(args, str::trim_start);
    if let Some((name, value)) = args.split_once('=')
        && is_valid_secret_name(name.trim_end())
    {
        let value = value.trim();
        // Text after the first line is probably a message, unless the value clearly spans lines.
        if value.contains('\n') && !value.starts_with(['"', '\'']) && !value.starts_with("-----") {
            return None;
        }
        let value = unquote(value);
        let kind = if is_valid_op_ref(value) {
            DetectedSecretKind::OnePasswordRef
        } else if value.trim().is_empty() || value.starts_with("op://") {
            return None;
        } else {
            DetectedSecretKind::EnvAssignment
        };
        return Some(DetectedSecret {
            name: name.trim_end().to_string(),
            value: value.to_string(),
            kind,
        });
    }
    let (name, reference) = args.split_once(char::is_whitespace)?;
    let reference = reference.trim();
    (is_valid_secret_name(name) && is_valid_op_ref(reference)).then(|| DetectedSecret {
        name: name.to_string(),
        value: reference.to_string(),
        kind: DetectedSecretKind::OnePasswordRef,
    })
}

struct Hit {
    start: usize,
    end: usize,
    secret: DetectedSecret,
}

fn scan_line(line: &str) -> Vec<Hit> {
    let bytes = line.as_bytes();
    let mut hits = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let previous = at.checked_sub(1).map(|i| bytes[i]);
        if !line.is_char_boundary(at) || previous.is_some_and(is_word_byte) {
            at += 1;
            continue;
        }
        if previous
            .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'`' | b'('))
            && let Some(assignment) = assignment_at(line, at)
        {
            match classify(&assignment) {
                Verdict::Secret(kind) => {
                    hits.push(Hit {
                        start: at,
                        end: assignment.end,
                        secret: DetectedSecret {
                            name: assignment.name.to_string(),
                            value: assignment.value.to_string(),
                            kind,
                        },
                    });
                    at = assignment.end;
                    continue;
                }
                Verdict::Benign => {
                    at = assignment.end;
                    continue;
                }
                // A known key may still sit inside the value.
                Verdict::Unknown => {}
            }
        }
        if let Some((len, name, kind)) = known_secret(&line[at..]) {
            hits.push(Hit {
                start: at,
                end: at + len,
                secret: DetectedSecret {
                    name,
                    value: line[at..at + len].to_string(),
                    kind,
                },
            });
            at += len;
            continue;
        }
        at += 1;
    }
    hits
}

struct Assignment<'a> {
    name: &'a str,
    value: &'a str,
    /// Byte offset just past the value, closing quote included.
    end: usize,
    /// Nothing but `export` shares the line with it.
    whole_line: bool,
}

fn assignment_at(line: &str, at: usize) -> Option<Assignment<'_>> {
    let rest = &line[at..];
    let name_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let name = &rest[..name_len];
    if !is_valid_secret_name(name) || name.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let raw = rest[name_len..].strip_prefix('=')?;
    let value_start = at + name_len + 1;
    let quoted = raw
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\''))
        .and_then(|quote| raw[1..].find(quote).map(|len| &raw[1..1 + len]));
    let (value, end) = match quoted {
        Some(value) => (value, value_start + value.len() + 2),
        None => {
            let word = raw.split(char::is_whitespace).next().unwrap_or_default();
            let value = word.trim_end_matches(['"', '\'', '`', ',', ';']);
            // Keeps `getValue(req)` whole, so it still reads as code.
            let value = if value.contains('(') {
                value
            } else {
                value.trim_end_matches(')')
            };
            (value, value_start + value.len())
        }
    };
    let before = line[..at].trim();
    Some(Assignment {
        name,
        value,
        end,
        whole_line: (before.is_empty() || before == "export") && line[end..].trim().is_empty(),
    })
}

enum Verdict {
    Secret(DetectedSecretKind),
    Benign,
    Unknown,
}

fn classify(assignment: &Assignment<'_>) -> Verdict {
    let Assignment { name, value, .. } = *assignment;
    let secret = Verdict::Secret(DetectedSecretKind::EnvAssignment);
    let parts: Vec<String> = name.split('_').map(str::to_ascii_uppercase).collect();
    if is_public_name(name, &parts) || is_placeholder(value) {
        return Verdict::Benign;
    }
    if let Some((len, _, kind)) = known_secret(value)
        && len == value.len()
    {
        return match kind {
            DetectedSecretKind::OnePasswordRef => Verdict::Secret(kind),
            _ => secret,
        };
    }
    if has_url_password(value) {
        return secret;
    }
    if is_code_or_path(value) {
        return Verdict::Unknown;
    }
    let random = looks_random(value);
    let env_style = !name.bytes().any(|b| b.is_ascii_lowercase());
    let named = parts
        .iter()
        .any(|part| SECRET_ENDINGS.iter().any(|ending| part.ends_with(ending)))
        || (parts.len() > 1 && has_part(&parts, SECRET_PARTS));
    // Lowercase names are common in code, so they need a line of their own or a random value.
    if named && (env_style || assignment.whole_line || random) {
        return secret;
    }
    if env_style && random && !has_part(&parts, IDENTIFIER_PARTS) {
        return secret;
    }
    Verdict::Unknown
}

fn has_part(parts: &[String], wanted: &[&str]) -> bool {
    parts.iter().any(|part| wanted.contains(&part.as_str()))
}

fn is_public_name(name: &str, parts: &[String]) -> bool {
    name.starts_with("VITE_")
        || BENIGN_NAMES.contains(&name)
        || has_part(parts, &["PUBLIC", "PUBLISHABLE"])
}

fn is_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.chars().count() < MIN_SECRET_CHARS
        || value.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || value.chars().all(|c| Some(c) == value.chars().next())
        || [
            "your_",
            "your-",
            "<",
            "example",
            "xxx",
            "changeme",
            "change_me",
            "change-me",
        ]
        .iter()
        .any(|start| lower.starts_with(start))
        || [
            "your_", "your-", "_here", "-here", "...", "***", "•", "xxxxxx",
        ]
        .iter()
        .any(|inside| lower.contains(inside))
        || lower.ends_with("example")
        || matches!(lower.as_str(), "undefined" | "placeholder" | "disabled")
}

/// `scheme://user:password@host`.
fn has_url_password(value: &str) -> bool {
    value
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .and_then(|authority| authority.rsplit_once('@'))
        .and_then(|(user, _)| user.split_once(':'))
        .is_some_and(|(_, password)| !password.is_empty() && !password.starts_with(['$', '<', '{']))
}

fn is_code_or_path(value: &str) -> bool {
    value.starts_with(['$', '<', '{', '%', '(', '~'])
        || value.starts_with("./")
        || value.starts_with("../")
        || (value.starts_with('/') && longest_run(value) < 16)
        || value.contains("://")
        || value.contains(":\\")
        || value.contains("process.env")
        || value.contains("os.environ")
        || value.contains("import.meta")
        || (value.contains('(') && value.ends_with(')'))
}

/// Long, one unbroken run, with digits and both letter cases, as generated keys are.
fn looks_random(value: &str) -> bool {
    value.len() >= 20
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'=' | b'_' | b'-'))
        && value.bytes().any(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b.is_ascii_lowercase())
        && value.bytes().any(|b| b.is_ascii_uppercase())
        && longest_run(value) >= 16
}

fn longest_run(value: &str) -> usize {
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::len)
        .max()
        .unwrap_or(0)
}

/// A provider key, token or 1Password reference at the start of `text`: its length, name and kind.
fn known_secret(text: &str) -> Option<(usize, String, DetectedSecretKind)> {
    if text.starts_with("op://") {
        let len = text
            .bytes()
            .take_while(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b':' | b'/' | b'-' | b'_' | b'.')
            })
            .count();
        let reference = text[..len].trim_end_matches('.');
        return is_valid_op_ref(reference).then(|| {
            (
                reference.len(),
                op_ref_name(reference),
                DetectedSecretKind::OnePasswordRef,
            )
        });
    }
    if let Some(len) = jwt_len(text) {
        return Some((len, "JWT_TOKEN".into(), DetectedSecretKind::RawKey));
    }
    let (prefix, name, min) = KEY_PATTERNS
        .iter()
        .find(|(prefix, _, _)| text.starts_with(prefix))?;
    let len = text.bytes().take_while(|b| is_word_byte(*b)).count();
    let suffix = &text[prefix.len()..len];
    let has = |test: fn(&u8) -> bool| suffix.as_bytes().iter().any(test);
    // Words such as `sk-loading-indicator-placeholder` are not keys.
    let key_like = has(u8::is_ascii_digit)
        || (*prefix != "sk-" && has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase));
    let valid = suffix.len() >= *min
        && key_like
        && !is_placeholder(suffix)
        && (*prefix != "AKIA" || (suffix.len() == 16 && !has(u8::is_ascii_lowercase)));
    valid.then(|| (len, (*name).to_string(), DetectedSecretKind::RawKey))
}

/// Three base64url parts, the first a JSON object.
fn jwt_len(text: &str) -> Option<usize> {
    if !text.starts_with("eyJ") {
        return None;
    }
    let mut len = 0;
    for index in 0..3 {
        if index > 0 {
            if text.as_bytes().get(len) != Some(&b'.') {
                return None;
            }
            len += 1;
        }
        let part = text[len..].bytes().take_while(|b| is_word_byte(*b)).count();
        if part < 10 {
            return None;
        }
        len += part;
    }
    Some(len)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// `op://Private/stripe/api-key` becomes `STRIPE_API_KEY`.
fn op_ref_name(reference: &str) -> String {
    let parts: Vec<&str> = reference.rsplit('/').take(2).collect();
    parts
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join("_")
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase(),
            _ => '_',
        })
        .take(64)
        .collect()
}

/// Adds `secret`, renaming it when another value already has its name. Returns the final name.
fn add_unique(secrets: &mut Vec<DetectedSecret>, mut secret: DetectedSecret) -> String {
    let base: String = secret.name.chars().take(60).collect();
    let mut number = 1;
    while let Some(existing) = secrets.iter().find(|s| s.name == secret.name) {
        if existing.value == secret.value {
            return secret.name;
        }
        number += 1;
        secret.name = format!("{base}_{number}");
    }
    let name = secret.name.clone();
    secrets.push(secret);
    name
}

fn unquote(value: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
