//! Operating system notifications for chats that need the user while they look elsewhere: a new
//! `[notify]` reply or an approval request. Clicking one opens its chat.

use crate::state::SharedAppStore;
#[cfg(windows)]
use crate::windows_tray::restore_window;
use gpui_kit::{App, SystemNotification, SystemNotificationResponse, WindowId};
use multibot_core::inbox::inbox_preview_text;
use multibot_core::workspaces::{canonical_session_key, canonical_session_key_str};
use multibot_proto::{EscalationSignal, PermissionPrompt, ServerEvent, SessionSummary};
use std::collections::{HashMap, HashSet};

/// Must equal the `AppUserModelID` of the shortcuts in `installer/multibot.iss`.
pub(crate) const APP_IDENTITY_ID: &str = "Multibot.Desktop";
pub(crate) const APP_IDENTITY_NAME: &str = "Multibot";
const TAG_PREFIX: &str = "multibot-session:";
const MAX_BODY_CHARS: usize = 160;
/// Stands in for the request id while only `waiting_for_permission` is known. Requests that
/// arrive next to it describe the same wait, so they stay quiet.
const WAITING: &str = "__waiting__";

/// The assistant turn a `[notify]` belongs to.
#[derive(Debug, PartialEq, Eq)]
enum NotifyMarker {
    Reply(String),
    /// Only for replies without an id. For transcripts without timestamps the daemon reports the
    /// file's modification time, which moves on every write.
    Time(Option<i64>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlertKind {
    Notify,
    Approval,
}

#[derive(Debug)]
struct PendingOpen {
    /// `None` lets any window take it.
    window: Option<WindowId>,
    session_key: String,
}

/// Every map is keyed by canonical session key unless noted.
#[derive(Debug, Default)]
pub(crate) struct SystemNotificationState {
    /// Hosts whose first session list on this connection arrived. What that list already holds
    /// is old news and never notifies.
    hydrated_hosts: HashSet<String>,
    seen_notify_turns: HashMap<String, NotifyMarker>,
    seen_permissions: HashMap<String, HashSet<String>>,
    /// Notifications on screen or in the notification center. A chat has at most one.
    posted: HashMap<String, AlertKind>,
    /// The chat each window shows. Windows on another surface have no entry.
    viewed_sessions: HashMap<WindowId, String>,
    pending_open: Option<PendingOpen>,
}

impl SystemNotificationState {
    /// The next session list from `host` is a first one again.
    pub(crate) fn forget_hydration(&mut self, host: &str) {
        self.hydrated_hosts.remove(host);
    }

    pub(crate) fn forget_window(&mut self, window: WindowId) {
        self.viewed_sessions.remove(&window);
    }

    /// Returns true for a turn not recorded before.
    fn record_notify(&mut self, key: &str, session: &SessionSummary) -> bool {
        let marker = match &session.last_assistant_id {
            Some(id) => NotifyMarker::Reply(id.clone()),
            None => NotifyMarker::Time(session.last_assistant_ms),
        };
        if self.seen_notify_turns.get(key) == Some(&marker) {
            return false;
        }
        self.seen_notify_turns.insert(key.to_string(), marker);
        true
    }

    /// Returns true when no request of this wait was recorded before.
    fn record_waiting(&mut self, key: &str) -> bool {
        if self.seen_permissions.contains_key(key) {
            return false;
        }
        self.seen_permissions
            .insert(key.to_string(), HashSet::from([WAITING.to_string()]));
        true
    }

    /// Returns true for a request that is new and not part of an already recorded wait.
    fn record_request(&mut self, key: &str, request_id: &str) -> bool {
        let seen = self.seen_permissions.entry(key.to_string()).or_default();
        seen.insert(request_id.to_string()) && !seen.contains(WAITING)
    }
}

/// Takes over the handler `gpui_kit::init` registered, so call it afterwards. That one only serves
/// gpui-component's own system notifications, which Multibot does not use.
pub(crate) fn install_response_handler(cx: &mut App) {
    cx.on_system_notification_response(|response, cx| {
        // The platform calls this outside an app update, where store changes reach no window.
        cx.spawn(async move |cx| cx.update(|cx| handle_response(&response, cx)))
            .detach();
    });
}

fn handle_response(response: &SystemNotificationResponse, cx: &mut App) {
    let Some(session_key) = response.tag.strip_prefix(TAG_PREFIX) else {
        return;
    };
    cx.dismiss_system_notification(&response.tag).detach();
    let window = restore_window(cx).map(|handle| handle.window_id());
    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    state.posted.remove(session_key);
    state.pending_open = Some(PendingOpen {
        window,
        session_key: session_key.to_string(),
    });
}

#[cfg(not(windows))]
fn restore_window(cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    let handle = cx
        .active_window()
        .or_else(|| cx.windows().into_iter().next())?;
    cx.activate(true);
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    Some(handle)
}

/// The chat a clicked notification wants this window to open.
pub(crate) fn take_pending_open(window: WindowId, cx: &mut App) -> Option<String> {
    cx.global::<SharedAppStore>()
        .system_notifications
        .pending_open
        .as_ref()
        .filter(|open| open.window.is_none_or(|target| target == window))?;
    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    state.pending_open.take().map(|open| open.session_key)
}

/// Records the chat `window` shows. Seeing it in the focused window dismisses its notification.
pub(crate) fn set_viewed_session(window: WindowId, session_key: Option<String>, cx: &mut App) {
    let state = &cx.global::<SharedAppStore>().system_notifications;
    if state.viewed_sessions.get(&window) != session_key.as_ref() {
        let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
        match &session_key {
            Some(key) => state.viewed_sessions.insert(window, key.clone()),
            None => state.viewed_sessions.remove(&window),
        };
    }
    if let Some(key) = session_key
        && is_viewing_in_foreground(&key, cx)
    {
        dismiss_for_session(&key, cx);
    }
}

pub(crate) fn dismiss_for_session(session_key: &str, cx: &mut App) {
    let state = &cx.global::<SharedAppStore>().system_notifications;
    if !state.posted.contains_key(session_key) {
        return;
    }
    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    state.posted.remove(session_key);
    cx.dismiss_system_notification(&notification_tag(session_key))
        .detach();
}

/// Windows reports no active window while another app has focus or Multibot is minimized or hidden.
fn is_viewing_in_foreground(session_key: &str, cx: &App) -> bool {
    cx.active_window().is_some_and(|active| {
        cx.global::<SharedAppStore>()
            .system_notifications
            .viewed_sessions
            .get(&active.window_id())
            .is_some_and(|viewed| viewed == session_key)
    })
}

/// Call this after the shared store applied `event`.
pub(crate) fn observe_server_event(host: &str, event: &ServerEvent, cx: &mut App) {
    match event {
        ServerEvent::Sessions { sessions } => {
            let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
            let first_list = state.hydrated_hosts.insert(host.to_string());
            for session in sessions {
                observe_session(host, session, first_list, cx);
            }
        }
        ServerEvent::SessionUpdated { session } => {
            let quiet = !is_hydrated(host, cx);
            observe_session(host, session, quiet, cx);
        }
        // A fork or a switched chat brings its old replies along under a new key.
        ServerEvent::SessionSpawned { session }
        | ServerEvent::SessionForked { session, .. }
        | ServerEvent::HarnessSwitched { session, .. } => observe_session(host, session, true, cx),
        ServerEvent::PermissionRequest { prompt } => observe_permission_request(host, prompt, cx),
        ServerEvent::PermissionResolved {
            session_id,
            request_id,
        } => observe_permission_resolved(host, session_id, request_id, cx),
        ServerEvent::SessionArchived {
            session_id,
            archived: true,
        } => {
            let state = &cx.global::<SharedAppStore>().system_notifications;
            let posted: Vec<String> = state
                .posted
                .keys()
                .filter(|key| is_session_on_host(key, host, session_id))
                .cloned()
                .collect();
            for key in posted {
                dismiss_for_session(&key, cx);
            }
        }
        _ => {}
    }
}

fn is_hydrated(host: &str, cx: &App) -> bool {
    cx.global::<SharedAppStore>()
        .system_notifications
        .hydrated_hosts
        .contains(host)
}

/// `quiet` records what the session asks for without notifying.
fn observe_session(host: &str, session: &SessionSummary, quiet: bool, cx: &mut App) {
    let key = canonical_session_key(host, session.agent, &session.id);
    let store = cx.global::<SharedAppStore>();
    // The open approval cards outrank a summary the daemon built before the request.
    let waiting = session.waiting_for_permission || store.pending_permissions.contains_key(&key);
    let approval_over =
        !waiting && store.system_notifications.posted.get(&key) == Some(&AlertKind::Approval);
    if session.archived || approval_over {
        dismiss_for_session(&key, cx);
    }
    // An archived chat that wakes up arrives again as active, and must still notify then.
    if session.archived && !quiet {
        return;
    }

    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    let new_wait = if waiting {
        state.record_waiting(&key)
    } else {
        state.seen_permissions.remove(&key);
        false
    };
    // While the agent works, its newest reply may not be the final one yet.
    let new_notify = session.escalation == Some(EscalationSignal::Notify)
        && (quiet || !session.working)
        && state.record_notify(&key, session);
    if quiet {
        return;
    }
    if new_wait {
        post(
            &key,
            AlertKind::Approval,
            &session.title,
            "Approval needed",
            cx,
        );
    } else if new_notify {
        let body = notify_body(session.last_assistant_preview.as_deref());
        post(&key, AlertKind::Notify, &session.title, &body, cx);
    }
}

fn observe_permission_request(host: &str, prompt: &PermissionPrompt, cx: &mut App) {
    let key = canonical_session_key(host, prompt.agent, &prompt.session_id);
    // The daemon repeats every open request after each session list.
    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    if !state.record_request(&key, &prompt.request_id) || !is_hydrated(host, cx) {
        return;
    }
    let title = cx
        .global::<SharedAppStore>()
        .host_sessions
        .iter()
        .find(|(host, session)| canonical_session_key(host, session.agent, &session.id) == key)
        .map_or_else(|| prompt.session_id.clone(), |(_, s)| s.title.clone());
    let subject = [prompt.summary.trim(), prompt.tool_name.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("Review required");
    let body = format!("Approval needed: {subject}");
    post(&key, AlertKind::Approval, &title, &body, cx);
}

fn observe_permission_resolved(host: &str, session_id: &str, request_id: &str, cx: &mut App) {
    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    let mut settled = Vec::new();
    state.seen_permissions.retain(|key, requests| {
        if !is_session_on_host(key, host, session_id) {
            return true;
        }
        requests.remove(request_id);
        requests.remove(WAITING);
        if requests.is_empty() {
            settled.push(key.clone());
        }
        !requests.is_empty()
    });
    settled.retain(|key| state.posted.get(key) == Some(&AlertKind::Approval));
    for key in settled {
        dismiss_for_session(&key, cx);
    }
}

/// Approval answers and archive events name no agent, so compare the key without its agent part.
fn is_session_on_host(key: &str, host: &str, session_id: &str) -> bool {
    key.split(':')
        .nth(1)
        .is_some_and(|agent| key == canonical_session_key_str(host, agent, session_id))
}

fn post(key: &str, kind: AlertKind, title: &str, body: &str, cx: &mut App) {
    let store = cx.global::<SharedAppStore>();
    let workspaces = &store.workspace_store;
    // The same chats the Inbox leaves out.
    let muted = workspaces.inbox_excluded.contains(key)
        || workspaces.session_meta.get(key).is_some_and(|m| m.muted);
    if muted || is_viewing_in_foreground(key, cx) {
        return;
    }
    let notification = SystemNotification {
        tag: notification_tag(key).into(),
        title: fit(workspaces.effective_title(key, title)).into(),
        body: fit(body).into(),
        actions: Vec::new(),
    };
    cx.show_system_notification(notification);
    let state = &mut cx.global_mut::<SharedAppStore>().system_notifications;
    state.posted.insert(key.to_string(), kind);
}

fn notification_tag(session_key: &str) -> String {
    format!("{TAG_PREFIX}{session_key}")
}

fn notify_body(preview: Option<&str>) -> String {
    const MARKER: &str = "[notify]";
    let text = preview.unwrap_or_default().trim();
    let text = match text.get(..MARKER.len()) {
        Some(start) if start.eq_ignore_ascii_case(MARKER) => &text[MARKER.len()..],
        _ => text,
    };
    let body = inbox_preview_text(text);
    if body.is_empty() {
        "Needs your attention".to_string()
    } else {
        body
    }
}

/// One line of at most `MAX_BODY_CHARS`. Windows rejects a notification with control characters.
fn fit(text: &str) -> String {
    let line = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() <= MAX_BODY_CHARS {
        return line;
    }
    let mut short: String = line.chars().take(MAX_BODY_CHARS - 1).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_body_drops_the_marker_and_markdown() {
        assert_eq!(
            notify_body(Some("[Notify] **Deploy** is `red`")),
            "Deploy is red"
        );
        assert_eq!(notify_body(Some("é [notify]")), "é [notify]");
        assert_eq!(notify_body(Some("[notify]")), "Needs your attention");
        assert_eq!(notify_body(None), "Needs your attention");
    }

    #[test]
    fn long_text_is_cut_on_a_character_and_control_characters_are_dropped() {
        assert_eq!(fit("git\u{1b} push\n origin"), "git push origin");
        assert_eq!(fit(&"é".repeat(MAX_BODY_CHARS)), "é".repeat(MAX_BODY_CHARS));
        let cut = fit(&"é".repeat(MAX_BODY_CHARS + 1));
        assert_eq!(cut.chars().count(), MAX_BODY_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn approval_answers_match_any_agent_but_only_their_own_host_and_session() {
        let key = canonical_session_key("VPS:22", multibot_proto::AgentKind::Codex, "a:b");
        assert!(is_session_on_host(&key, "vps:22", "a:b"));
        assert!(!is_session_on_host(&key, "other", "a:b"));
        assert!(!is_session_on_host(&key, "vps:22", "b"));
    }
}
