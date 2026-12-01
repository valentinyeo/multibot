#![cfg(unix)]

use multibot_proto::{ClientRequest, RoomSenderKind, ServerEvent, decode_line, encode_line};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

struct Daemon {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}
impl Daemon {
    fn start(home: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
            .arg("--stdio")
            .env("HOME", home)
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("TMUX_TMPDIR", home)
            .env_remove("TMUX")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            input,
            output,
        }
    }
    async fn request(&mut self, request: ClientRequest) -> ServerEvent {
        self.input
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
        self.input.flush().await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), self.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        decode_line(&line).unwrap()
    }
    async fn stop(mut self) {
        drop(self.input);
        assert!(
            tokio::time::timeout(Duration::from_secs(10), self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

#[tokio::test]
async fn room_wire_crud_messages_and_history_survive_daemon_restart() {
    let home = std::env::temp_dir().join(format!("multibot-room-wire-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mut daemon = Daemon::start(&home);
    assert!(
        matches!(daemon.request(ClientRequest::ListRooms).await, ServerEvent::Rooms { rooms } if rooms.is_empty())
    );
    let created = daemon
        .request(ClientRequest::CreateRoom {
            name: "Planning".into(),
            member_session_ids: Vec::new(),
        })
        .await;
    let ServerEvent::RoomCreated { room } = created else {
        panic!("{created:?}");
    };
    let posted = daemon
        .request(ClientRequest::SendRoomMessage {
            room_id: room.id.clone(),
            text: "Remember this".into(),
        })
        .await;
    let ServerEvent::RoomMessageAppend { message, .. } = posted else {
        panic!("{posted:?}");
    };
    assert_eq!(message.sender_kind, RoomSenderKind::Human);
    assert_eq!(message.seq, 1);
    assert!(message.targets.is_empty());
    daemon.stop().await;

    let mut daemon = Daemon::start(&home);
    assert!(matches!(daemon.request(ClientRequest::ListRooms).await,
        ServerEvent::Rooms { rooms } if rooms.len() == 1 && rooms[0].message_count == 1));
    assert_eq!(
        daemon
            .request(ClientRequest::GetRoomHistory {
                room_id: room.id.clone(),
                limit: Some(10)
            })
            .await,
        ServerEvent::RoomHistory {
            room_id: room.id.clone(),
            messages: vec![message]
        }
    );
    assert!(
        matches!(daemon.request(ClientRequest::UpdateRoomMembers { room_id: room.id.clone(), name: Some("Renamed".into()), member_session_ids: Vec::new() }).await,
        ServerEvent::RoomUpdated { room } if room.name == "Renamed")
    );
    assert!(
        matches!(daemon.request(ClientRequest::GetRoomHistory { room_id: "../outside".into(), limit: None }).await,
        ServerEvent::Error { code, .. } if code == "room_request_failed")
    );
    assert_eq!(
        daemon
            .request(ClientRequest::DeleteRoom {
                room_id: room.id.clone()
            })
            .await,
        ServerEvent::RoomDeleted { room_id: room.id }
    );
    assert!(
        matches!(daemon.request(ClientRequest::ListRooms).await, ServerEvent::Rooms { rooms } if rooms.is_empty())
    );
    daemon.stop().await;
    std::fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn room_requests_are_ordered_and_flushed_when_stdin_closes() {
    let home = std::env::temp_dir().join(format!("multibot-room-eof-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .env("HOME", &home)
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in [
        ClientRequest::CreateRoom {
            name: "Ordered".into(),
            member_session_ids: Vec::new(),
        },
        ClientRequest::ListRooms,
    ] {
        stdin
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
    }
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    let events: Vec<ServerEvent> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| decode_line(line).unwrap())
        .collect();
    assert!(
        matches!(&events[..], [ServerEvent::RoomCreated { .. }, ServerEvent::Rooms { rooms }] if rooms.len() == 1 && rooms[0].name == "Ordered")
    );
    std::fs::remove_dir_all(home).unwrap();
}
