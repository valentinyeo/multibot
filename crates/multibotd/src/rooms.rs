use anyhow::{Result, anyhow, ensure};
use multibot_proto::{
    AgentKind, RoomMember, RoomMessage, RoomSenderKind, RoomSummary, SessionSummary,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const MAX_TEXT: usize = 64 * 1024;
const MAX_MEMBERS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RoomTurn {
    pub room_id: String,
    pub parent_id: String,
    pub member: RoomMember,
}

#[derive(Clone)]
pub(crate) struct RoomStore {
    root: PathBuf,
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn stamp() -> u64 {
    crate::providers::now_ms().max(0) as u64
}

fn fresh_id() -> String {
    format!(
        "r-{}-{}-{}",
        stamp(),
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

fn private_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        #[cfg(unix)]
        let result = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)
        };
        #[cfg(not(unix))]
        let result = fs::create_dir(path);
        match result {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Unsafe rooms directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn open_private(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    ensure!(
        !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()),
        "Unsafe rooms file"
    );
    let file = opts.open(path)?;
    ensure!(file.metadata()?.is_file(), "Invalid rooms file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::fs::PermissionsExt;
        ensure!(file.metadata()?.nlink() == 1, "Hard-linked rooms file");
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

impl RoomStore {
    pub(crate) fn new(home: &Path) -> Self {
        Self {
            root: home.join(".multibot/rooms"),
        }
    }

    // A stable lock file serializes index replacement, log admission and deletion across daemons.
    fn locked<T>(&self, f: impl FnOnce(&mut Vec<RoomSummary>) -> Result<T>) -> Result<T> {
        private_dir(
            self.root
                .parent()
                .ok_or_else(|| anyhow!("Invalid rooms root"))?,
        )?;
        private_dir(&self.root)?;
        let lock = open_private(&self.root.join(".lock"))?;
        lock.lock()?;
        let index = open_private(&self.root.join("index.json"))?;
        let mut rooms = if index.metadata()?.len() == 0 {
            Vec::new()
        } else {
            serde_json::from_reader(index)?
        };
        f(&mut rooms)
    }

    fn save(&self, rooms: &[RoomSummary]) -> Result<()> {
        let tmp = self.root.join(format!(".index-{}.tmp", fresh_id()));
        let result = (|| -> Result<()> {
            let mut file = open_private(&tmp)?;
            serde_json::to_writer(&mut file, rooms)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&tmp, self.root.join("index.json"))?;
            #[cfg(unix)]
            File::open(&self.root)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    fn log_path(&self, id: &str) -> Result<PathBuf> {
        ensure!(valid_id(id), "Invalid room ID");
        Ok(self.root.join(format!("{id}.jsonl")))
    }

    fn scan(&self, id: &str, mut visit: impl FnMut(RoomMessage)) -> Result<u64> {
        let file = open_private(&self.log_path(id)?)?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut valid_end = 0;
        let mut seq = 0;
        loop {
            line.clear();
            let count = std::io::Read::take(&mut reader, (MAX_TEXT * 8) as u64)
                .read_until(b'\n', &mut line)?;
            if count == 0 {
                break;
            }
            // An interrupted append is not committed. The next writer truncates only this tail.
            if line.last() != Some(&b'\n') {
                ensure!(count < MAX_TEXT * 8, "Oversized room history record");
                break;
            }
            let message: RoomMessage = serde_json::from_slice(&line)?;
            ensure!(
                message.room_id == id && message.seq == seq + 1,
                "Corrupt room history"
            );
            seq = message.seq;
            valid_end += count as u64;
            visit(message);
        }
        Ok(valid_end)
    }

    fn history_locked(&self, id: &str, limit: usize) -> Result<Vec<RoomMessage>> {
        let mut tail: VecDeque<RoomMessage> = VecDeque::new();
        let mut bytes = 0;
        self.scan(id, |message| {
            if limit > 0 {
                bytes += message.text.len();
                tail.push_back(message);
                while tail.len() > limit || bytes > 512 * 1024 {
                    bytes -= tail.pop_front().unwrap().text.len();
                }
            }
        })?;
        Ok(tail.into_iter().collect())
    }

    fn summarize(&self, room: &mut RoomSummary) -> Result<()> {
        room.message_count = 0;
        room.last_preview = None;
        self.scan(&room.id, |message| {
            room.message_count += 1;
            room.updated_at_ms = room.updated_at_ms.max(message.timestamp_ms);
            room.last_preview = Some(message.text.chars().take(140).collect());
        })?;
        Ok(())
    }

    pub(crate) fn list(&self) -> Result<Vec<RoomSummary>> {
        self.locked(|rooms| {
            for room in rooms.iter_mut() {
                self.summarize(room)?;
            }
            rooms.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then(a.id.cmp(&b.id)));
            Ok(rooms.clone())
        })
    }

    pub(crate) fn edit(
        &self,
        id: Option<&str>,
        name: Option<&str>,
        ids: &[String],
        sessions: &[SessionSummary],
    ) -> Result<RoomSummary> {
        ensure!(ids.len() <= MAX_MEMBERS, "Too many room members");
        self.locked(|rooms| {
            let previous = match id {
                Some(id) => {
                    ensure!(valid_id(id), "Invalid room ID");
                    Some(
                        rooms
                            .iter()
                            .find(|r| r.id == id)
                            .ok_or_else(|| anyhow!("Room not found"))?
                            .clone(),
                    )
                }
                None => None,
            };
            let name = name
                .or_else(|| previous.as_ref().map(|r| r.name.as_str()))
                .unwrap_or("")
                .trim();
            ensure!(
                !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control),
                "Invalid room name"
            );
            let mut seen = HashSet::new();
            let mut aliases = HashSet::new();
            let mut members = Vec::new();
            for id in ids {
                ensure!(
                    valid_id(id) && seen.insert(id),
                    "Invalid or duplicate member ID"
                );
                // Keep unavailable existing members editable without silently dropping them.
                let old = previous
                    .as_ref()
                    .and_then(|r| r.members.iter().find(|m| m.session_id == *id));
                let session = sessions.iter().find(|s| s.id == *id);
                ensure!(
                    session.is_some() || old.is_some(),
                    "Unknown room member {id}"
                );
                let agent = session
                    .map(|s| s.agent)
                    .or_else(|| old.map(|m| m.agent))
                    .unwrap();
                ensure!(
                    agent != AgentKind::Shell,
                    "Shell sessions cannot join rooms"
                );
                let display_name = session
                    .map(|s| s.title.clone())
                    .unwrap_or_else(|| old.unwrap().display_name.clone());
                let base = old
                    .map(|m| m.alias.clone())
                    .unwrap_or_else(|| slug(&display_name));
                let mut alias = base.clone();
                let mut n = 2;
                while !aliases.insert(alias.clone()) {
                    alias = format!("{base}-{n}");
                    n += 1;
                }
                members.push(RoomMember {
                    session_id: id.clone(),
                    alias,
                    display_name,
                    agent,
                });
            }
            let mut room = RoomSummary {
                id: previous
                    .as_ref()
                    .map(|r| r.id.clone())
                    .unwrap_or_else(fresh_id),
                name: name.to_string(),
                members,
                updated_at_ms: stamp(),
                last_preview: None,
                message_count: 0,
            };
            self.summarize(&mut room)?;
            rooms.retain(|r| r.id != room.id);
            rooms.push(room.clone());
            self.save(rooms)?;
            Ok(room)
        })
    }

    pub(crate) fn delete(&self, id: &str) -> Result<()> {
        ensure!(valid_id(id), "Invalid room ID");
        self.locked(|rooms| {
            ensure!(rooms.iter().any(|r| r.id == id), "Room not found");
            rooms.retain(|r| r.id != id);
            // Remove authority first; a crash can leave an unreachable log, never a resurrected room.
            self.save(rooms)?;
            fs::remove_file(self.log_path(id)?)?;
            Ok(())
        })
    }

    pub(crate) fn history(&self, id: &str, limit: Option<usize>) -> Result<Vec<RoomMessage>> {
        ensure!(valid_id(id), "Invalid room ID");
        self.locked(|rooms| {
            ensure!(rooms.iter().any(|r| r.id == id), "Room not found");
            self.history_locked(id, limit.unwrap_or(200).min(1000))
        })
    }

    fn append(&self, mut message: RoomMessage) -> Result<RoomMessage> {
        let mut seq = 0;
        let end = self.scan(&message.room_id, |m| seq = m.seq)?;
        message.seq = seq
            .checked_add(1)
            .ok_or_else(|| anyhow!("Room sequence exhausted"))?;
        let mut file = open_private(&self.log_path(&message.room_id)?)?;
        file.set_len(end)?;
        file.seek(SeekFrom::Start(end))?;
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(message)
    }

    pub(crate) fn post(
        &self,
        id: &str,
        text: &str,
        active: &[SessionSummary],
    ) -> Result<(RoomMessage, Vec<(RoomTurn, String)>)> {
        ensure!(valid_id(id), "Invalid room ID");
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_TEXT && !text.contains('\0'),
            "Invalid room message"
        );
        self.locked(|rooms| {
            let room = rooms
                .iter()
                .find(|r| r.id == id)
                .ok_or_else(|| anyhow!("Room not found"))?;
            let mentioned = mentions(text, &room.members)?;
            let targets: Vec<_> = room
                .members
                .iter()
                .filter(|m| {
                    (mentioned.is_empty() || mentioned.contains(&m.session_id))
                        && active
                            .iter()
                            .any(|s| s.id == m.session_id && s.agent == m.agent && !s.archived)
                })
                .cloned()
                .collect();
            let history = self.history_locked(id, 1000)?;
            let message = self.append(RoomMessage {
                id: fresh_id(),
                room_id: id.into(),
                seq: 0,
                sender_kind: RoomSenderKind::Human,
                sender_session_id: None,
                sender_name: "You".into(),
                sender_agent: None,
                text: text.into(),
                targets: targets.iter().map(|m| m.session_id.clone()).collect(),
                timestamp_ms: stamp(),
            })?;
            let deliveries = targets
                .into_iter()
                .map(|member| {
                    let prompt = room_prompt(room, &history, &member.session_id, text);
                    (
                        RoomTurn {
                            room_id: id.into(),
                            parent_id: message.id.clone(),
                            member,
                        },
                        prompt,
                    )
                })
                .collect();
            Ok((message, deliveries))
        })
    }

    pub(crate) fn prompt(&self, turn: &RoomTurn) -> Result<String> {
        ensure!(
            valid_id(&turn.room_id) && valid_id(&turn.member.session_id),
            "Invalid room scope"
        );
        self.locked(|rooms| {
            let room = rooms.iter().find(|r| r.id == turn.room_id).ok_or_else(|| anyhow!("Room deleted before delivery"))?;
            ensure!(room.members.iter().any(|m| m.session_id == turn.member.session_id && m.agent == turn.member.agent), "Member removed before delivery");
            let reply_id = format!("{}-{}", turn.parent_id, turn.member.session_id);
            let mut parent = None;
            let mut completed = false;
            self.scan(&turn.room_id, |message| {
                completed |= message.id == reply_id;
                if message.id == turn.parent_id && message.sender_kind == RoomSenderKind::Human
                    && message.targets.contains(&turn.member.session_id) { parent = Some(message.text); }
            })?;
            ensure!(!completed, "Room turn already completed");
            let text = parent.ok_or_else(|| anyhow!("Invalid room parent"))?;
            let history = self.history_locked(&turn.room_id, 1000)?;
            Ok(room_prompt(room, &history, &turn.member.session_id, &text))
        })
    }

    pub(crate) fn complete(&self, turn: &RoomTurn, text: &str) -> Result<Option<RoomMessage>> {
        ensure!(
            valid_id(&turn.room_id) && valid_id(&turn.member.session_id),
            "Invalid room scope"
        );
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_TEXT,
            "Invalid room reply"
        );
        self.locked(|rooms| {
            let Some(room) = rooms.iter().find(|r| r.id == turn.room_id) else {
                return Ok(None);
            };
            if !room
                .members
                .iter()
                .any(|m| m.session_id == turn.member.session_id && m.agent == turn.member.agent)
            {
                return Ok(None);
            }
            let reply_id = format!("{}-{}", turn.parent_id, turn.member.session_id);
            let mut duplicate = false;
            let mut parent = false;
            self.scan(&turn.room_id, |m| {
                duplicate |= m.id == reply_id;
                parent |= m.id == turn.parent_id
                    && m.sender_kind == RoomSenderKind::Human
                    && m.targets.contains(&turn.member.session_id);
            })?;
            ensure!(parent, "Invalid room parent");
            if duplicate {
                return Ok(None);
            }
            self.append(RoomMessage {
                id: reply_id,
                room_id: turn.room_id.clone(),
                seq: 0,
                sender_kind: RoomSenderKind::Agent,
                sender_session_id: Some(turn.member.session_id.clone()),
                sender_name: turn.member.display_name.clone(),
                sender_agent: Some(turn.member.agent),
                text: text.into(),
                targets: Vec::new(),
                timestamp_ms: stamp(),
            })
            .map(Some)
        })
    }
}

fn slug(title: &str) -> String {
    let mut alias = String::new();
    for c in title.chars() {
        if alias.len() >= 40 {
            break;
        }
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            alias.push(c.to_ascii_lowercase());
        } else if !alias.is_empty() && !alias.ends_with('-') {
            alias.push('-');
        }
    }
    let alias = alias.trim_matches('-');
    if alias.is_empty() {
        "bot".into()
    } else {
        alias.into()
    }
}

fn mentions(text: &str, members: &[RoomMember]) -> Result<HashSet<String>> {
    let mut found = HashSet::new();
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().unwrap_or(' ');
        let count = trimmed.chars().take_while(|c| *c == marker).count();
        if matches!(marker, '`' | '~') && count >= 3 {
            match fence {
                None => fence = Some((marker, count)),
                Some((c, n)) if c == marker && count >= n => fence = None,
                _ => {}
            }
            continue;
        }
        if fence.is_some() || line.starts_with("    ") || line.starts_with('\t') {
            continue;
        }
        let mut inline = 0;
        let mut offset = 0;
        while offset < line.len() {
            let rest = &line[offset..];
            let c = rest.chars().next().unwrap();
            if c == '`' {
                let n = rest.bytes().take_while(|b| *b == b'`').count();
                if inline == 0 {
                    inline = n;
                } else if inline == n {
                    inline = 0;
                }
                offset += n;
                continue;
            }
            let prev = line[..offset].chars().next_back();
            if c == '@'
                && inline == 0
                && prev.is_none_or(|p| !p.is_alphanumeric() && !"_@.+-\\".contains(p))
            {
                let after = &rest[1..];
                // Explicit IDs disambiguate duplicate display names and never fall back to a name match.
                let explicit = after.find('{').and_then(|start| {
                    let name = &after[..start];
                    let end = after[start + 1..].find('}')? + start + 1;
                    let id = &after[start + 1..end];
                    // Any title works when the ID names a member: an `F2` rename has spaces.
                    let titled = name.len() <= 256
                        && name.trim() == name
                        && !name.contains(['@', '\n', '[', ']', '}'])
                        && members.iter().any(|m| m.session_id == id);
                    if name.is_empty()
                        || (!titled
                            && !members
                                .iter()
                                .any(|m| m.display_name.eq_ignore_ascii_case(name))
                            && !name
                                .chars()
                                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-')))
                    {
                        return None;
                    }
                    Some((id, end + 1))
                });
                if let Some((id, end)) = explicit {
                    if let Some(member) = members.iter().find(|m| m.session_id == id) {
                        found.insert(member.session_id.clone());
                    }
                    offset += 1 + end;
                    continue;
                }
                let mut matches: Vec<_> = members
                    .iter()
                    .filter_map(|m| {
                        [&m.alias, &m.display_name]
                            .into_iter()
                            .filter(|name| !name.is_empty())
                            .find_map(|name| {
                                let end = name.len();
                                after
                                    .get(..end)
                                    .filter(|head| head.eq_ignore_ascii_case(name))
                                    .filter(|_| {
                                        after[end..].chars().next().is_none_or(|c| {
                                            !c.is_alphanumeric()
                                                && c != '_'
                                                && c != '-'
                                                && c != '@'
                                                && c != '{'
                                        })
                                    })
                                    .map(|_| (m, end))
                            })
                    })
                    .collect();
                matches.sort_by_key(|(member, len)| {
                    (
                        std::cmp::Reverse(*len),
                        std::cmp::Reverse(after[..*len].eq_ignore_ascii_case(&member.alias)),
                    )
                });
                if let Some((member, len)) = matches.first() {
                    ensure!(
                        after[..*len].eq_ignore_ascii_case(&member.alias)
                            || matches.iter().filter(|(_, n)| n == len).count() == 1,
                        "Ambiguous room mention; use @Name{{session_id}}"
                    );
                    found.insert(member.session_id.clone());
                    offset += 1 + len;
                    continue;
                }
            }
            offset += c.len_utf8();
        }
    }
    Ok(found)
}

fn format_room_timestamp(timestamp_ms: u64) -> String {
    if timestamp_ms == 0 {
        return String::new();
    }
    i64::try_from(timestamp_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

fn room_prompt(room: &RoomSummary, history: &[RoomMessage], member: &str, text: &str) -> String {
    let since = history
        .iter()
        .rev()
        .find(|m| m.sender_session_id.as_deref() == Some(member))
        .map_or(0, |m| m.seq);
    let mut recent = Vec::new();
    let mut budget: usize = 8 * 1024;
    for message in history
        .iter()
        .rev()
        .filter(|m| m.seq > since && m.sender_kind == RoomSenderKind::Agent)
        .take(32)
    {
        let stamp = format_room_timestamp(message.timestamp_ms);
        let entry = if stamp.is_empty() {
            format!("{}: {}", message.sender_name, message.text)
        } else {
            format!("[{}] {}: {}", stamp, message.sender_name, message.text)
        };
        if entry.len() > budget {
            break;
        }
        budget -= entry.len();
        recent.push(entry);
    }
    recent.reverse();
    format!(
        "Room \"{}\" recent messages:\n{}\n\nNew human message:\n{}\n\nReply to the human. Do not send messages to other agents.",
        room.name,
        recent.join("\n\n"),
        text
    )
}

#[derive(Clone)]
pub(crate) struct Rooms {
    store: RoomStore,
    sessions: crate::sessions::Sessions,
    manager: std::sync::Arc<crate::process::ProcessManager>,
    events: tokio::sync::mpsc::UnboundedSender<multibot_proto::ServerEvent>,
}

impl Rooms {
    pub(crate) fn new(
        home: PathBuf,
        sessions: crate::sessions::Sessions,
        manager: std::sync::Arc<crate::process::ProcessManager>,
        events: tokio::sync::mpsc::UnboundedSender<multibot_proto::ServerEvent>,
    ) -> Self {
        Self {
            store: RoomStore::new(&home),
            sessions,
            manager,
            events,
        }
    }

    pub(crate) async fn handle(
        &self,
        request: multibot_proto::ClientRequest,
        reply: tokio::sync::mpsc::UnboundedSender<multibot_proto::ServerEvent>,
    ) {
        if let Err(error) = self.execute(request, &reply).await {
            let _ = reply.send(multibot_proto::ServerEvent::Error {
                code: "room_request_failed".into(),
                message: error.to_string(),
            });
        }
    }

    async fn execute(
        &self,
        request: multibot_proto::ClientRequest,
        reply: &tokio::sync::mpsc::UnboundedSender<multibot_proto::ServerEvent>,
    ) -> Result<()> {
        use multibot_proto::{ClientRequest, ServerEvent};
        let store = self.store.clone();
        let sessions = if matches!(
            &request,
            ClientRequest::CreateRoom { .. }
                | ClientRequest::UpdateRoomMembers { .. }
                | ClientRequest::SendRoomMessage { .. }
        ) {
            self.sessions.list().await?
        } else {
            Vec::new()
        };
        let (event, deliveries) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut deliveries = Vec::new();
            let event = match request {
                ClientRequest::ListRooms => ServerEvent::Rooms {
                    rooms: store.list()?,
                },
                ClientRequest::CreateRoom {
                    name,
                    member_session_ids,
                } => ServerEvent::RoomCreated {
                    room: store.edit(None, Some(&name), &member_session_ids, &sessions)?,
                },
                ClientRequest::UpdateRoomMembers {
                    room_id,
                    name,
                    member_session_ids,
                } => ServerEvent::RoomUpdated {
                    room: store.edit(
                        Some(&room_id),
                        name.as_deref(),
                        &member_session_ids,
                        &sessions,
                    )?,
                },
                ClientRequest::DeleteRoom { room_id } => {
                    store.delete(&room_id)?;
                    ServerEvent::RoomDeleted { room_id }
                }
                ClientRequest::GetRoomHistory { room_id, limit } => ServerEvent::RoomHistory {
                    messages: store.history(&room_id, limit)?,
                    room_id,
                },
                ClientRequest::SendRoomMessage { room_id, text } => {
                    let (message, turns) = store.post(&room_id, &text, &sessions)?;
                    deliveries = turns
                        .into_iter()
                        .map(|(turn, prompt)| {
                            let cwd = sessions
                                .iter()
                                .find(|s| s.id == turn.member.session_id)
                                .and_then(|s| s.cwd.clone());
                            (turn, prompt, cwd)
                        })
                        .collect();
                    ServerEvent::RoomMessageAppend { room_id, message }
                }
                _ => return Err(anyhow!("Not a room request")),
            };
            Ok((event, deliveries))
        })
        .await??;
        match &event {
            ServerEvent::Rooms { .. } | ServerEvent::RoomHistory { .. } => {
                let _ = reply.send(event);
            }
            _ => {
                let _ = self.events.send(event);
            }
        }
        for (turn, prompt, cwd) in deliveries {
            let member = turn.member.display_name.clone();
            if let Err(error) = self
                .manager
                .send_room_prompt(turn, cwd.as_deref(), &prompt)
                .await
            {
                let _ = reply.send(ServerEvent::Error {
                    code: "room_delivery_failed".into(),
                    message: format!("{member}: {error:#}"),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "rooms_tests.rs"]
mod tests;
