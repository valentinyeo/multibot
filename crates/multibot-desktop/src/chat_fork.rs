use crate::app::MultibotView;
use crate::chat_view::confirmed_turn_is_active;
use crate::state::SharedAppStore;
use gpui_kit::Context;
use multibot_core::workspaces::canonical_session_key;
use multibot_proto::{
    AgentKind, ChatMessage, ClientRequest, HandoverContext, MessageRole, SessionSummary,
};
use std::collections::HashSet;

/// The fork this window asked for. Every window hears about a new fork, only this one opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingFork {
    pub host: String,
    pub source_id: String,
}

/// Reads `/fork` and `/fork <title>`. The inner `None` lets the daemon name the fork.
pub(crate) fn fork_title_from_input(input: &str) -> Option<Option<String>> {
    let rest = input.trim().strip_prefix("/fork")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let title = rest.trim();
    Some((!title.is_empty()).then(|| title.to_string()))
}

/// What a fork carries over: the conversation up to its last finished reply.
///
/// `unsent` names messages only this window knows about. `busy` means a turn is running, whose
/// partial reply is not a finished one.
fn fork_context(messages: &[ChatMessage], unsent: &HashSet<&str>, busy: bool) -> HandoverContext {
    let confirmed: Vec<ChatMessage> = messages
        .iter()
        .filter(|message| !unsent.contains(message.id.as_str()))
        .cloned()
        .collect();
    // With an unsent message around, the running turn may be that one instead.
    let last_turn_is_running = busy
        && (confirmed.len() == messages.len() || confirmed_turn_is_active(&confirmed, true));
    let finished = confirmed
        .iter()
        .rposition(|message| message.role == MessageRole::User)
        .filter(|_| last_turn_is_running)
        .map(|start| &confirmed[..start])
        .filter(|earlier| {
            earlier
                .iter()
                .any(|message| message.role == MessageRole::Assistant)
        })
        .unwrap_or(&confirmed);
    HandoverContext::from_messages_up_to_last_assistant(finished)
}

impl MultibotView {
    /// Asks the daemon for a second chat that continues the open one. Returns whether it was sent.
    pub(crate) fn fork_selected_session(
        &mut self,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let sent = self.send_fork_request(title);
        self.notice = Some(match sent {
            Ok(()) => "Forking chat…".into(),
            Err(refusal) => refusal.into(),
        });
        cx.notify();
        sent.is_ok()
    }

    fn send_fork_request(&mut self, title: Option<String>) -> Result<(), &'static str> {
        let mut session = self
            .selection
            .selected_session
            .clone()
            .ok_or("Open an agent chat before forking it.")?;
        if session.agent == AgentKind::Shell {
            return Err("Shell sessions cannot be forked.");
        }
        let host = self.active_session_host().to_string();
        let key = self.session_key_for(&session);
        let busy = self.is_session_turn_busy(&key, &session, &host);
        let context = {
            let unsent: HashSet<&str> = self
                .history
                .pending_sent_messages
                .get(&key)
                .into_iter()
                .flatten()
                .map(|sent| sent.message.id.as_str())
                .chain(self.chat_state.failed_sends.keys().map(String::as_str))
                .collect();
            fork_context(&self.history.messages, &unsent, busy)
        };
        if context.turns.is_empty() {
            return Err("This chat has no messages to fork yet.");
        }
        let store = &self.sidebar_state.workspace_store;
        session.title = store.effective_title(&key, &session.title).to_string();
        session.workspace = store
            .workspace_by_id(&store.effective_workspace_id(&key))
            .map(|workspace| workspace.name.clone());
        let options = self
            .chat_state
            .composer_options
            .get(&key)
            .filter(|options| !options.is_default())
            .cloned();
        let source_id = session.id.clone();
        let request = ClientRequest::ForkSession {
            session,
            context,
            title,
            options,
        };
        if !self
            .active_session_tx()
            .is_some_and(|tx| tx.send(request).is_ok())
        {
            return Err("Reconnect before forking this chat.");
        }
        self.chat_state.pending_fork = Some(PendingFork { host, source_id });
        Ok(())
    }

    /// Lists a new fork beside its source, and opens it in the window that asked for it.
    pub(crate) fn apply_session_forked(
        &mut self,
        host: &str,
        source_id: String,
        session: SessionSummary,
        cx: &mut Context<Self>,
    ) {
        let source_key = canonical_session_key(host, session.agent, &source_id);
        let fork_key = canonical_session_key(host, session.agent, &session.id);
        if let Some(options) = self.chat_state.composer_options.get(&source_key).cloned() {
            self.chat_state.composer_options.insert(fork_key.clone(), options);
        }
        self.sidebar_state
            .workspace_store
            .copy_session_workspace(&source_key, &fork_key);
        if cx.has_global::<SharedAppStore>() {
            cx.global_mut::<SharedAppStore>()
                .apply_session_forked(host, &source_id, &session);
            self.sync_from_shared_store(cx);
        } else if !self
            .connection
            .sessions
            .iter()
            .any(|known| known.id == session.id && known.agent == session.agent)
        {
            self.connection.sessions.insert(0, session.clone());
        }
        let requested = PendingFork {
            host: host.to_string(),
            source_id,
        };
        if self.chat_state.pending_fork.as_ref() == Some(&requested) {
            self.chat_state.pending_fork = None;
            self.open_session_on_host(requested.host, session, false, cx);
            self.notice = Some("Forked chat — original session untouched.".into());
        }
        self.persist_workspace_store_if_enabled();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, role: MessageRole) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            role,
            text: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn only_a_whole_fork_command_is_a_fork() {
        for (input, expected) in [
            ("/fork", Some(None)),
            ("/fork  ", Some(None)),
            ("/fork Try Sonnet ", Some(Some("Try Sonnet".to_string()))),
            ("/forked chat", None),
            ("fork", None),
            ("please /fork", None),
        ] {
            assert_eq!(fork_title_from_input(input), expected, "{input:?}");
        }
    }

    #[test]
    fn fork_context_ends_at_the_last_finished_reply() {
        use MessageRole::{Assistant, User};
        let ask = message("ask", User);
        let answer = message("answer", Assistant);
        let next = message("next", User);
        let partial = message("partial", Assistant);
        let unsent = message("unsent", User);
        for (messages, busy, expected) in [
            (vec![&ask, &answer], false, vec!["ask", "answer"]),
            (vec![&ask, &answer, &next], false, vec!["ask", "answer"]),
            (vec![&ask, &answer, &unsent], false, vec!["ask", "answer"]),
            // The turn the unsent message starts is running; the reply above it is finished.
            (vec![&ask, &answer, &unsent], true, vec!["ask", "answer"]),
            (
                vec![&ask, &answer, &next, &partial],
                true,
                vec!["ask", "answer"],
            ),
            (
                vec![&ask, &answer, &next, &partial],
                false,
                vec!["ask", "answer", "next", "partial"],
            ),
            // Nothing is finished yet, so the fork takes what there is.
            (vec![&ask], true, vec!["ask"]),
            (vec![&ask, &partial], true, vec!["ask", "partial"]),
            (vec![&unsent], true, vec![]),
        ] {
            let messages: Vec<_> = messages.into_iter().cloned().collect();
            let context = fork_context(&messages, &HashSet::from(["unsent"]), busy);
            let texts: Vec<_> = context.turns.iter().map(|t| t.text.as_str()).collect();
            assert_eq!(texts, expected, "busy={busy}");
        }
    }
}
