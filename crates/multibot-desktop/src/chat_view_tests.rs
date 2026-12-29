use super::*;
use gpui_kit::{AppContext, TestAppContext, WindowOptions, rgb, test::TestWindowExt};
use multibot_proto::{AgentKind, PromptOption};
use std::sync::Arc;

// ------------------------------------------------------------------------
// Headless GPUI Kit Integration Tests
// ------------------------------------------------------------------------

pub(super) fn open_test_chat_window(
    cx: &mut TestAppContext,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<MultibotView>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    })
}

fn chat_scroll_messages() -> Vec<ChatMessage> {
    (0..40)
        .map(|i| ChatMessage {
            id: format!("scroll-{i}"),
            role: MessageRole::User,
            text: format!("Message {i}\nSecond line\nThird line"),
            timestamp_ms: Some(i * 100),
            ..Default::default()
        })
        .collect()
}

fn activity_tool(name: &str, summary: &str, detail: &str, status: ToolStatus) -> MessageBlock {
    MessageBlock::ToolUse {
        call_id: name.into(),
        name: name.into(),
        summary: summary.into(),
        detail: detail.into(),
        status,
        diff: None,
        output: Some("Full tool output".into()),
    }
}

fn select_chat_line(window: &mut Window, cx: &mut gpui_kit::App, text: &str) -> String {
    let bounds = gpui_kit::base::test_support::texts(window)
        .iter()
        .find(|snapshot| snapshot.text() == text)
        .unwrap_or_else(|| panic!("missing selectable text {text:?}"))
        .bounds();
    window.drag(
        gpui_kit::point(bounds.left() + px(1.0), bounds.center().y),
        gpui_kit::point(bounds.right() - px(1.0), bounds.center().y),
        cx,
    );
    window.render_frame(cx);
    let selected = TextSelection::selected_text(window, cx);
    assert!(!selected.trim().is_empty());
    selected
}

#[path = "chat_view_tests/activity.rs"]
mod activity;
#[path = "chat_view_tests/attachments.rs"]
mod attachments;
#[path = "chat_view_tests/favicons.rs"]
mod chat_favicons;
#[path = "chat_view_tests/cli_versions.rs"]
mod cli_versions;
#[path = "chat_view_tests/composer.rs"]
mod composer;
#[path = "chat_view_tests/composer_focus.rs"]
mod composer_focus;
#[path = "chat_view_tests/composer_options.rs"]
mod composer_options;
#[path = "chat_view_tests/delivery.rs"]
mod delivery;
#[path = "chat_view_tests/drag_selection.rs"]
mod drag_selection;
#[path = "chat_view_tests/folded_updates.rs"]
mod folded_updates;
#[path = "chat_view_tests/fork.rs"]
mod fork;
#[path = "chat_view_tests/image_viewer.rs"]
mod image_viewer;
#[path = "chat_view_tests/incoming_messages.rs"]
mod incoming_messages;
#[path = "chat_view_tests/mermaid.rs"]
mod mermaid;
#[path = "chat_view_tests/navigation.rs"]
mod navigation;
#[path = "chat_view_tests/pickers.rs"]
mod pickers;
#[path = "chat_view_tests/prompts.rs"]
mod prompts;
#[path = "chat_view_tests/providers.rs"]
mod providers;
#[path = "chat_view_tests/quoting.rs"]
mod quoting;
#[path = "chat_view_tests/reactions.rs"]
mod reactions;
#[path = "chat_view_tests/rendering.rs"]
mod rendering;
#[path = "chat_view_tests/scrolling.rs"]
mod scrolling;
#[path = "chat_view_tests/secrets.rs"]
mod secret_chips;

#[path = "chat_view_tests/draft_session.rs"]
mod draft_session;

#[path = "chat_view_tests/permissions.rs"]
mod permissions;
