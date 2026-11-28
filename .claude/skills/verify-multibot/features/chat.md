# Chat, sidebar and inbox

Users quote selected text, switch workspace and manage chats without losing their draft.

## Sub-features

- `chat-quote`: selection becomes a quote and sends once with the reply.
- `workspace-switch`: palette and sidebar select the requested workspace.
- `inbox-lifecycle`: Done, hibernate, peek and wake preserve chat history.
- `keys`: canonical shortcuts preserve their documented actions.

## How to get to it (user POV)

- Select message text and use the selection action; right-click → Reply or Ctrl+K → Chat View: Reply to latest agent message.
- Choose a sidebar workspace, Alt+1..9, or Ctrl+K workspace search.
- Open Inbox with Alt+I, Ctrl+Shift+I or its button; Alt+E marks Done and Alt+H hibernates.
- Open F1 or Settings → shortcuts for the keyboard reference.

## Driving it with nextest

Preconditions: parent skill environment, disposable test settings; nextest installed.

- **Quote:** run `timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(message_navigation_scroll_menu_copy_reply_quote_and_focus) or test(highlighted_quotes_use_shortcut_and_pill_and_send_in_commentary_order)'`. Require correct quoted content, send order and restored focus.
- **Workspace:** run `timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(workspace_header_palette_filters_all_favorites_and_named_workspace)'`. Require the chosen workspace and matching rows.
- **Lifecycle:** run `timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(lifecycle_done_hibernate_modes_peek_reply_and_timer)'`. Require each lifecycle transition and timer wake.
- **Keys:** run `timeout 900 cargo nextest run -p multibot-keys --test-threads 2`. Require the canonical chord contract; compare native behavior with `docs/keyboard-shortcuts.md` when changing focus handling.

## Gotchas

- Headless tests cover only the entry paths they actually simulate; sidebar mouse and native shortcuts still need direct Windows proof when changed.
- Never treat a test that calls internal setters as proof of an unexercised user entry point.
- Keep transcripts and Windows before/action/after captures under `PROOF_DIR`.
