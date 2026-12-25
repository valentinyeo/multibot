//! `multibotd feedback <summary> [--detail <text>] [--board <id>]`.
//!
//! Every Multibot fault report takes the same two steps, in this order:
//!
//! 1. Append one JSONL line to `~/.multibot/feedback.jsonl`. This happens on every host, so
//!    a report is never lost because a token or the CLI is missing.
//! 2. When this host has the `hypertask` CLI and a board token, file the report straight onto
//!    the Multi Bot board (`Todo`), then attach `--detail` as a comment.
//!
//! A token is never printed, never logged, and never passed in argv: it travels only in
//! `HYPERTASKS_JWT_TOKEN`.

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Multi Bot Rust board. Reports land in its `Todo` column.
pub const DEFAULT_BOARD: &str = "14063";
const MAX_SUMMARY_CHARS: usize = 120;
const MAX_DETAIL_BYTES: usize = 8 * 1024;
/// Hypertask's writer guard rejects long sentences, so nothing we compose runs past this.
const MAX_SENTENCE_WORDS: usize = 12;
/// Where an agent token may live, in the order we look for it.
const TOKEN_FILES: [&str; 2] = [
    ".config/hypertask-agents/credentials/sessions/multi-bot-rust-lead-agent-token",
    ".config/hypertask-agents/credentials/sessions/multi-bot-agent-token",
];

const USAGE: &str = "multibotd feedback <summary> [--detail <text>] [--board <id>]

Records the report in ~/.multibot/feedback.jsonl and files it on the Multi Bot board.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackRequest {
    pub summary: String,
    pub detail: Option<String>,
    pub board: String,
}

/// Everything the report needs about this machine, resolved once so tests can pass their own.
#[derive(Debug, Clone)]
pub struct FeedbackEnv {
    pub home: PathBuf,
    pub hostname: String,
    pub version: String,
    pub session_id: Option<String>,
    /// `None` when this host has no `hypertask` CLI to file with.
    pub hypertask: Option<PathBuf>,
    /// `None` when this host holds no board token. The value is never printed.
    pub token: Option<String>,
}

impl FeedbackEnv {
    fn from_process(home: PathBuf) -> Self {
        Self {
            hypertask: find_hypertask(),
            token: read_board_token(&home),
            hostname: read_hostname(),
            version: multibot_proto::build_version().to_string(),
            session_id: std::env::var("MULTIBOT_SESSION_ID")
                .ok()
                .filter(|id| !id.trim().is_empty()),
            home,
        }
    }
}

/// Parses the argv tail after `feedback`. `Ok(None)` means "print usage and succeed".
pub fn parse_args(args: &[String]) -> Result<Option<FeedbackRequest>> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(None);
    }
    let mut summary: Vec<String> = Vec::new();
    let mut detail: Option<String> = None;
    let mut board = DEFAULT_BOARD.to_string();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--detail" => {
                let value: &String = iter.next().context("--detail needs a value")?;
                detail = Some(value.clone());
            }
            "--board" => {
                let value = iter.next().context("--board needs a board id")?;
                ensure!(is_board_id(value), "Invalid board id: {value}");
                board = value.to_string();
            }
            flag if flag.starts_with("--") => bail!("Unknown feedback option: {flag}"),
            word => summary.push(word.to_string()),
        }
    }
    let summary = summary.join(" ");
    let summary = summary.trim();
    ensure!(!summary.is_empty(), "A feedback summary is required");
    ensure!(
        summary.chars().count() <= MAX_SUMMARY_CHARS,
        "Keep the feedback summary to {MAX_SUMMARY_CHARS} characters or fewer"
    );
    ensure!(
        !summary.chars().any(char::is_control),
        "The feedback summary cannot contain control characters"
    );
    if let Some(detail) = detail.as_ref() {
        ensure!(
            detail.len() <= MAX_DETAIL_BYTES,
            "Keep --detail to {MAX_DETAIL_BYTES} bytes or fewer"
        );
    }
    Ok(Some(FeedbackRequest {
        summary: summary.to_string(),
        detail,
        board,
    }))
}

fn is_board_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 12 && value.chars().all(|c| c.is_ascii_digit())
}

/// The CLI entry point. Always exits 0 for a report that was recorded locally.
pub fn cli(args: &[String]) -> Result<()> {
    let Some(request) = parse_args(args)? else {
        println!("{USAGE}");
        return Ok(());
    };

    let home = dirs::home_dir().context("No home directory")?;
    let env = FeedbackEnv::from_process(home);
    let outcome = run(&request, &env)?;
    println!("{}", outcome.message);
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub message: String,
}

/// Records the report, then tries to file it. `run` holds no process-global state.
pub fn run(request: &FeedbackRequest, env: &FeedbackEnv) -> Result<Outcome> {
    let entry = record_locally(request, env)?;
    let Some((binary, token)) = env.hypertask.as_ref().zip(env.token.as_ref()) else {
        return Ok(Outcome {
            message: format!(
                "Recorded Multibot feedback in {} (no Hypertask board token on this host)",
                feedback_log(&env.home).display()
            ),
        });
    };
    match file_on_board(request, &entry, env, binary, token) {
        Ok(url) => Ok(Outcome { message: url }),
        // The line on disk is the record of truth, so a board fault never loses a report.
        Err(err) => Ok(Outcome {
            message: format!(
                "Recorded Multibot feedback in {} (board filing failed: {})",
                feedback_log(&env.home).display(),
                one_line(&err.to_string())
            ),
        }),
    }
}

pub fn feedback_log(home: &Path) -> PathBuf {
    home.join(".multibot").join("feedback.jsonl")
}

/// Appends one JSONL entry. This must succeed for the report to count as recorded.
fn record_locally(request: &FeedbackRequest, env: &FeedbackEnv) -> Result<Value> {
    let entry = json!({
        "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "hostname": env.hostname,
        "session_id": env.session_id,
        "version": env.version,
        "board": request.board,
        "summary": request.summary,
        "detail": request.detail,
    });
    append_json_line(&feedback_log(&env.home), &entry)?;
    Ok(entry)
}

/// Appends a single JSON line with one write, so a reader never sees half an entry.
fn append_json_line(path: &Path, entry: &Value) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(entry)?;
    line.push('\n');
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(line.as_bytes())?;
    file.flush()?;
    Ok(())
}

/// Files the report on the board and returns its URL.
fn file_on_board(
    request: &FeedbackRequest,
    entry: &Value,
    env: &FeedbackEnv,
    binary: &Path,
    token: &str,
) -> Result<String> {
    let description = description_html(request, entry, env);
    let output = hypertask(binary, token)
        .args([
            "--json",
            "task",
            "create",
            "--project",
            &request.board,
            "--section",
            "Todo",
            "--title",
            &request.summary,
            "--description",
            &description,
        ])
        .output()
        .context("run hypertask task create")?;
    ensure!(
        output.status.success(),
        "hypertask task create failed: {}",
        one_line(&String::from_utf8_lossy(&output.stderr))
    );
    let created: Value = serde_json::from_slice(&output.stdout)
        .context("parse hypertask task create output as JSON")?;
    let index = find_ticket_index(&created).context("hypertask did not return a ticket index")?;
    let ticket = find_ticket_key(&created);
    if let Some(detail) = request.detail.as_ref() {
        // A comment failure must not hide the ticket that already exists.
        let _ = comment_on_ticket(binary, token, &created, &detail_comment(detail, entry, env));
    }
    let _ = ticket;
    Ok(format!(
        "https://app.hypertask.ai/detail/project-{}/{}",
        request.board, index
    ))
}

fn comment_on_ticket(binary: &Path, token: &str, created: &Value, text: &str) -> Result<()> {
    let reference = find_ticket_key(created)
        .or_else(|| find_ticket_index(created).map(|index| index.to_string()))
        .context("no ticket reference for the detail comment")?;
    let output = hypertask(binary, token)
        .args(["comment", "add", &reference, "--text", text])
        .output()
        .context("run hypertask comment add")?;
    ensure!(
        output.status.success(),
        "hypertask comment add failed: {}",
        one_line(&String::from_utf8_lossy(&output.stderr))
    );
    Ok(())
}

fn hypertask(binary: &Path, token: &str) -> Command {
    let mut command = Command::new(binary);
    crate::process::platform::apply_no_window_std(&mut command);
    // The token rides the environment, never argv, so it cannot leak into a process list.
    command.env("HYPERTASKS_JWT_TOKEN", token);
    command
}

/// A plain-English report the board's writing guard accepts.
///
/// Every sentence stays at or under twelve words, and the detail never carries a token.
fn description_html(request: &FeedbackRequest, entry: &Value, env: &FeedbackEnv) -> String {
    let blocks = [
        format!("Problem: {}.", short_summary(&request.summary)),
        "Fix: Multibot should fix this reported problem.".to_string(),
        "Decision: Nobody has decided how to fix this yet.".to_string(),
        "Done when: The reported problem no longer happens in Multibot.".to_string(),
        "Risk: This report describes a gap, not a regression.".to_string(),
        report_origin(entry, env),
    ];
    bust_long_sentences(&blocks)
        .into_iter()
        .map(|block| format!("<p>{}</p>", escape_html(&block)))
        .collect()
}

fn detail_comment(detail: &str, entry: &Value, env: &FeedbackEnv) -> String {
    let blocks = [
        format!("Detail: {}.", sentence(detail)),
        String::from("The detail above is the reporter's own words."),
        report_origin(entry, env),
    ];
    bust_long_sentences(&blocks)
        .into_iter()
        .map(|block| format!("<p>{}</p>", escape_html(&block)))
        .collect()
}

fn report_origin(entry: &Value, env: &FeedbackEnv) -> String {
    let session = entry
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(|id| format!(" from Multibot session {id} "))
        .unwrap_or_else(|| " ".to_string());
    format!(
        "Reported{session}on host {} by Multibot version {}.",
        one_line(&env.hostname),
        one_line(&env.version)
    )
}

/// Splits on sentence ends only, so a version such as `0.1.0` stays in one sentence.
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        let ends_sentence =
            matches!(ch, '.' | '!' | '?') && chars.peek().is_none_or(|next| next.is_whitespace());
        if ends_sentence {
            out.push(current.trim().to_string());
            current.clear();
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// Reflows every block so each sentence stays at twelve words or fewer.
fn bust_long_sentences(blocks: &[String]) -> Vec<String> {
    blocks
        .iter()
        .flat_map(|block| {
            split_sentences(block)
                .into_iter()
                .flat_map(|s| chunk_words(&s))
        })
        .filter(|block| !block.is_empty())
        .collect()
}

/// The words of one sentence, cut into runs of at most twelve.
///
/// A sentence short enough keeps its own words and its full stop. A long one is cut at a word
/// boundary, and only its final chunk closes the sentence.
fn chunk_words(sentence: &str) -> Vec<String> {
    let trimmed = sentence.trim();
    let closes = trimmed.ends_with(['.', '!', '?']);
    let body = trimmed.trim_end_matches(['.', '!', '?']);
    let words: Vec<&str> = body.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let runs: Vec<String> = words
        .chunks(MAX_SENTENCE_WORDS)
        .map(|run| run.join(" "))
        .collect();
    let last = runs.len() - 1;
    runs.into_iter()
        .enumerate()
        .map(|(index, run)| {
            if closes && index == last {
                format!("{run}.")
            } else {
                run
            }
        })
        .collect()
}

/// The summary held to the same twelve-word ceiling the board enforces.
///
/// A long summary is cut at a whole word rather than glued onto the next sentence, so the
/// Problem line still reads like something a person wrote. The full text stays in the log.
fn short_summary(summary: &str) -> String {
    let flat = sentence(summary);
    // The board counts the `Problem: ` label too, so the title itself gets one word less.
    let budget = MAX_SENTENCE_WORDS.saturating_sub(1);
    let mut words: Vec<&str> = flat.split_whitespace().collect();
    if words.len() <= budget {
        return flat;
    }
    words.truncate(budget);
    // Never end the title on a word that dangles, such as `and` or `for`.
    while words.last().is_some_and(|word| {
        DANGLING_WORDS.contains(
            &word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_ascii_lowercase()
                .as_str(),
        )
    }) {
        words.pop();
    }
    words.join(" ")
}

/// Words that cannot end a readable title.
const DANGLING_WORDS: [&str; 14] = [
    "a", "an", "and", "as", "at", "by", "for", "from", "in", "of", "on", "or", "the", "to",
];

/// Collapses a summary or detail into one sentence body with no trailing punctuation.
fn sentence(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.trim_end_matches(['.', '!', '?']).trim().to_string()
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Finds the board index of the created ticket in any of the JSON shapes Hypertask returns.
///
/// The ticket URL is built from the board index (`uniqueIndex`), never the internal task id.
fn find_ticket_index(value: &Value) -> Option<u64> {
    match value {
        Value::Object(map) => {
            for key in ["uniqueIndex", "board_index", "index", "position", "number"] {
                if let Some(n) = map.get(key).and_then(Value::as_u64) {
                    return Some(n);
                }
            }
            // `hypertask 0.2.68` returns no numeric index: the board number is the tail of
            // `ticketNumber` (`MBRU-245` -> 245) or of the detail link (`.../245`). A nested
            // task object is searched first, so a real `index` still wins.
            if let Some(n) = map.values().find_map(find_ticket_index) {
                return Some(n);
            }
            if let Some(n) = find_ticket_key(value).and_then(|key| trailing_digits(&key)) {
                return Some(n);
            }
            map.get("link").and_then(find_link_index)
        }
        Value::Array(items) => items.iter().find_map(find_ticket_index),
        _ => None,
    }
}

/// The board number at the end of a detail link, such as `.../detail/project-14063/245`.
fn find_link_index(value: &Value) -> Option<u64> {
    match value {
        Value::Object(map) => map
            .get("url")
            .and_then(Value::as_str)
            .and_then(trailing_digits)
            .or_else(|| map.values().find_map(find_link_index)),
        Value::Array(items) => items.iter().find_map(find_link_index),
        _ => None,
    }
}

/// The digits at the end of `MBRU-245` or of a detail URL.
fn trailing_digits(text: &str) -> Option<u64> {
    let trimmed = text.trim().trim_end_matches('/');
    let tail = match trimmed.rfind(|c: char| !c.is_ascii_digit()) {
        Some(index) => &trimmed[index + 1..],
        None => trimmed,
    };
    if tail.is_empty() {
        return None;
    }
    tail.parse().ok()
}

/// The ticket key (such as `MBRU-231`) of the created ticket, when the response carries it.
fn find_ticket_key(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if looks_like_ticket_key(text) => Some(text.clone()),
        Value::Object(map) => {
            for key in ["ticketNumber", "ticket_key", "identifier", "ticket", "key"] {
                if let Some(found) = map.get(key).and_then(find_ticket_key) {
                    return Some(found);
                }
            }
            map.values().find_map(find_ticket_key)
        }
        Value::Array(items) => items.iter().find_map(find_ticket_key),
        _ => None,
    }
}

fn looks_like_ticket_key(text: &str) -> bool {
    let trimmed = text.trim();
    let Some((letters, digits)) = trimmed.split_once('-') else {
        return false;
    };
    (3..=6).contains(&letters.len())
        && letters.chars().all(|c| c.is_ascii_uppercase())
        && !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `hypertask` CLI: an explicit override, then `PATH`, then the usual local install.
fn find_hypertask() -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("MULTIBOT_HYPERTASK_BIN") {
        let path = PathBuf::from(override_path);
        return path.is_file().then_some(path);
    }
    if let Some(path) = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("hypertask"))
            .find(|candidate| candidate.is_file())
    }) {
        return Some(path);
    }
    let local = dirs::home_dir()?.join(".local/bin/hypertask");
    local.is_file().then_some(local)
}

/// The board token: an explicit token file, then the environment, then the agent credential.
fn read_board_token(home: &Path) -> Option<String> {
    if let Some(path) = std::env::var_os("MULTIBOT_FEEDBACK_TOKEN_FILE") {
        let token = read_token_file(Path::new(&path))?;
        return Some(token);
    }
    if let Some(token) = std::env::var_os("HYPERTASKS_JWT_TOKEN")
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|token| !token.is_empty())
    {
        return Some(token);
    }
    TOKEN_FILES
        .iter()
        .find_map(|relative| read_token_file(&home.join(relative)))
}

fn read_token_file(path: &Path) -> Option<String> {
    let token = std::fs::read_to_string(path).ok()?;
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

fn read_hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "unknown-host".to_string())
}

#[cfg(test)]
#[path = "feedback_tests.rs"]
mod tests;
