use super::*;
use crate::rooms::{RoomStore, RoomTurn};
#[cfg(unix)]
use crate::peers::{PeerRegistry, PeerRpcRequest, call_peer};
use std::io::{Read, Seek, SeekFrom};

/// How long one room reply may wait on the host that owns the room.
#[cfg(unix)]
const ROOM_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct RoomCapture {
    pub(super) turn: RoomTurn,
    text: String,
    failed: bool,
    // Pi writes its own transcript. Read only bytes added by this reserved turn.
    pi_source: Option<(PathBuf, u64)>,
}

impl ProcessManager {
    /// Runs a room turn for the member the turn names, which always lives on this host.
    pub(crate) async fn send_room_prompt(
        self: &Arc<Self>,
        turn: RoomTurn,
        cwd: Option<&str>,
        text: &str,
    ) -> Result<(String, Option<String>)> {
        let session_id = turn.member.session_id.clone();
        self.send_room_prompt_for_session(&session_id, turn, cwd, text)
            .await
    }

    /// Runs one room turn against `target_session_id`.
    ///
    /// A cross-server member keeps its `"<host>:<session id>"` member id in `turn.member`, so the
    /// reply still matches the room over there, while the prompt goes to this host's bare id.
    pub(crate) async fn send_room_prompt_for_session(
        self: &Arc<Self>,
        target_session_id: &str,
        turn: RoomTurn,
        cwd: Option<&str>,
        text: &str,
    ) -> Result<(String, Option<String>)> {
        let agent = turn.member.agent;
        self.send_prompt(target_session_id, agent, cwd, text, None, Some(turn))
            .await
    }

    /// Posts a finished room reply into the room this host owns.
    pub(crate) fn complete_room_reply(&self, turn: &RoomTurn, text: &str) -> Result<()> {
        if let Some(message) = RoomStore::new(&self.home).complete(turn, text)? {
            let _ = self.out_tx.send(ServerEvent::RoomMessageAppend {
                room_id: message.room_id.clone(),
                message,
            });
        }
        Ok(())
    }

    pub(super) fn reserve_room_turn(
        &self,
        state: &mut ProcessState,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        turn: Option<RoomTurn>,
    ) {
        state.room_turns.remove(session_id);
        if let Some(turn) = turn {
            let pi_source = (agent == AgentKind::Pi).then(|| {
                let path = self.resolve_session_source_path(session_id, agent, cwd);
                let offset = std::fs::metadata(&path).map_or(0, |m| m.len());
                (path, offset)
            });
            state.room_turns.insert(
                session_id.into(),
                RoomCapture {
                    turn,
                    text: String::new(),
                    failed: false,
                    pi_source,
                },
            );
        }
    }

    pub(super) fn has_room_turn(&self, session_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .room_turns
            .contains_key(session_id)
    }

    pub(super) fn room_text(&self, session_id: &str, pid: u32, text: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .is_some_and(|p| p.pid == pid && !p.interrupted)
            && let Some(capture) = state.room_turns.get_mut(session_id)
        {
            if text.len() <= 64 * 1024 {
                capture.text = text.into();
            } else {
                capture.failed = true;
            }
        }
    }

    pub(super) fn room_output(&self, session_id: &str, pid: u32, value: &serde_json::Value) {
        if !self.has_room_turn(session_id) {
            return;
        }
        if stream::output_error(value).is_some() {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid)
                && let Some(capture) = state.room_turns.get_mut(session_id)
            {
                capture.failed = true;
            }
        }
        if let Some(text) = final_text(value) {
            self.room_text(session_id, pid, text);
        }
    }

    pub(super) async fn read_room_output(
        &self,
        session_id: &str,
        pid: u32,
        stdout: tokio::process::ChildStdout,
    ) -> Option<String> {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        let mut last_error = None;
        while stream::read_bounded_line(&mut reader, &mut line).await {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) {
                self.room_output(session_id, pid, &value);
                if let Some(error) = stream::output_error(&value) {
                    last_error = Some(error);
                }
            }
        }
        last_error
    }

    pub(super) fn room_agy_output(&self, session_id: &str, pid: u32, out: &AgyStreamOutput) {
        match out {
            AgyStreamOutput::AssistantMessage(message) => {
                self.room_text(session_id, pid, &message.text)
            }
            AgyStreamOutput::TurnEnded {
                fallback_message: Some(message),
                ..
            } => self.room_text(session_id, pid, &message.text),
            _ => {}
        }
    }

    pub(super) fn finish_room_turn(&self, session_id: &str, pid: u32, success: bool) {
        let capture = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(process) = state.active.get(session_id).and_then(ActiveSlot::running) else {
                return;
            };
            if process.pid != pid {
                return;
            }
            let success = success && !process.interrupted;
            let capture = state.room_turns.remove(session_id);
            if !success {
                return;
            }
            capture
        };
        let Some(mut capture) = capture else {
            return;
        };
        if capture.failed {
            return;
        }
        if let Some((path, offset)) = capture.pi_source {
            let read = (|| -> Result<String> {
                let mut file = std::fs::File::open(path)?;
                file.seek(SeekFrom::Start(offset))?;
                // Fail closed rather than publish a truncated turn or grow the daemon unboundedly.
                let mut bytes = Vec::new();
                file.take(512 * 1024 + 1).read_to_end(&mut bytes)?;
                ensure_room_tail(&bytes)?;
                let mut stop_reason = None;
                for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
                    let value: serde_json::Value = serde_json::from_slice(line)?;
                    if value["message"]["role"] == "assistant" {
                        stop_reason = value["message"]["stopReason"].as_str().map(str::to_string);
                    }
                }
                if matches!(
                    stop_reason.as_deref(),
                    Some("error" | "aborted" | "toolUse")
                ) {
                    return Err(anyhow!("Pi room turn did not finish successfully"));
                }
                let parsed =
                    crate::providers::provider_for(AgentKind::Pi).parse_slice(&bytes, offset);
                Ok(parsed
                    .messages
                    .into_iter()
                    .rev()
                    .find(|m| {
                        m.role == multibot_proto::MessageRole::Assistant
                            && !m.text.trim().is_empty()
                    })
                    .map(|m| m.text)
                    .unwrap_or_default())
            })();
            match read {
                Ok(text) => capture.text = text,
                Err(error) => {
                    eprintln!("Room reply collection failed: {error:#}");
                    return;
                }
            }
        }
        if capture.text.trim().is_empty() {
            return;
        }
        if let Some(origin) = capture.turn.reply_to_peer.clone() {
            // This daemon ran the turn for a room another VPS owns, so the reply travels back.
            forward_room_reply(&self.home, &origin, capture.turn, capture.text);
        } else if let Err(error) = self.complete_room_reply(&capture.turn, &capture.text) {
            let _ = self.out_tx.send(ServerEvent::Error {
                code: "room_reply_failed".into(),
                message: error.to_string(),
            });
        }
    }
}

/// Sends one finished room reply to the host that owns the room. Detached, so a slow or down
/// peer host never holds this turn's output loop open.
#[cfg(unix)]
#[cold]
#[inline(never)]
fn forward_room_reply(home: &Path, origin: &str, turn: RoomTurn, text: String) {
    let home = home.to_path_buf();
    let origin = origin.to_string();
    tokio::spawn(async move {
        let registry = PeerRegistry::load(&home);
        let Some(peer) = registry.find_peer(&origin) else {
            eprintln!("Room reply dropped: unknown server {origin}");
            return;
        };
        let request = PeerRpcRequest::RoomReply { turn, text };
        if let Err(error) = call_peer(peer, &request, ROOM_REPLY_TIMEOUT).await {
            eprintln!("Room reply to {origin} failed: {error:#}");
        }
    });
}

#[cfg(not(unix))]
fn forward_room_reply(_home: &Path, origin: &str, _turn: RoomTurn, _text: String) {
    eprintln!("Room reply to {origin} dropped: cross-server rooms need SSH");
}

#[cfg(test)]
#[path = "rooms_tests.rs"]
mod tests;

fn ensure_room_tail(bytes: &[u8]) -> Result<()> {
    if bytes.len() > 512 * 1024 || (!bytes.is_empty() && bytes.last() != Some(&b'\n')) {
        return Err(anyhow!("Incomplete or oversized Pi room turn"));
    }
    Ok(())
}

pub(super) fn final_text(value: &serde_json::Value) -> Option<&str> {
    match value["type"].as_str() {
        Some("result") if value["is_error"] != true => value["result"]
            .as_str()
            .filter(|text| !text.trim().eq_ignore_ascii_case("No response requested.")),
        Some("item.completed")
            if value["item"]["type"] == "agent_message"
                && value["item"]["phase"] != "commentary" =>
        {
            value["item"]["text"].as_str()
        }
        _ => None,
    }
}
