use super::*;

const DECISION: &str = "flowchart TD\n  A[\"Plan (done)\"] --> B{\"Ship?\"}\n  B -->|yes| C(\"Release (now)\")\n  B -->|no| A";

const KETCHUP: &str = "flowchart LR\n  S1[\"1. Two leads and sorted board (done)\"] --> S2[\"2. Fast merges and live tests (done)\"]\n  S2 --> S3[\"3. Drain open pull requests (now)\"]\n  S3 --> S4[\"4. Trim checks and test map (next)\"]\n  S4 --> S5[\"5. Scale up to six workers\"]";

/// Shows one assistant reply and lets the markdown parse (which may run on
/// the background executor for streamed appends) settle before asserting.
fn show_reply(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &gpui_kit::Entity<MultibotView>,
    text: String,
) {
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "mermaid-reply".into(),
                role: MessageRole::Assistant,
                text,
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
}

fn painted(window: &Window, text: &str) -> bool {
    gpui_kit::base::test_support::texts(window)
        .iter()
        .any(|t| t.visible() && t.text() == text)
}

#[gpui_kit::test]
fn mermaid_block_draws_a_diagram_with_code_toggle_and_copy(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let hash = fnv1a_64(DECISION.as_bytes());
    show_reply(
        cx,
        handle,
        &view,
        format!("Here is the plan.\n\n```mermaid\n{DECISION}\n```\n\nThat is all."),
    );
    cx.update_window(handle, |_, window, cx| {
        for text in [
            "Flowchart",
            "Plan (done)",
            "Ship?",
            "Release (now)",
            "yes",
            "no",
        ] {
            assert!(painted(window, text), "missing diagram text {text:?}");
        }
        assert!(painted(window, "Here is the plan.") && painted(window, "That is all."));
        assert!(
            !painted(window, DECISION),
            "the source stays hidden behind the diagram"
        );
        assert!(
            window
                .try_find(format!("copy-code-0-{hash:016x}"))
                .is_none(),
            "a drawn diagram replaces the plain code block"
        );

        window.click(format!("mermaid-toggle-0-{hash:016x}"), cx);
        window.render_frame(cx);
        assert!(
            painted(window, DECISION),
            "Code shows the raw Mermaid source"
        );
        assert!(!painted(window, "Ship?"));

        window.click(format!("mermaid-copy-0-{hash:016x}"), cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some(DECISION)
        );

        window.click(format!("mermaid-toggle-0-{hash:016x}"), cx);
        window.render_frame(cx);
        assert!(painted(window, "Ship?"), "Diagram switches back");
        assert!(!painted(window, DECISION));
    })
    .unwrap();
}

#[gpui_kit::test]
fn ketchup_pipeline_renders_every_step_as_a_card(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    show_reply(
        cx,
        handle,
        &view,
        format!("**Two calls wait on your yes.**\n\n```mermaid\n{KETCHUP}\n```"),
    );
    cx.update_window(handle, |_, window, _| {
        let texts = gpui_kit::base::test_support::texts(window);
        for step in [
            "1. Two leads and sorted board (done)",
            "2. Fast merges and live tests (done)",
            "3. Drain open pull requests (now)",
            "4. Trim checks and test map (next)",
            "5. Scale up to six workers",
        ] {
            assert!(
                texts.iter().any(|t| t.text() == step),
                "missing step {step:?}"
            );
        }
        let card = format!("mermaid-0-{:016x}", fnv1a_64(KETCHUP.as_bytes()));
        assert!(window.find(card).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn unsupported_and_streaming_mermaid_stay_plain_code_blocks(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let gantt = "gantt\n  title Plan\n  section A\n  Task :a1, 2024-01-01, 3d";
    let gantt_hash = fnv1a_64(gantt.as_bytes());
    show_reply(cx, handle, &view, format!("```mermaid\n{gantt}\n```"));
    cx.update_window(handle, |_, window, _| {
        window.find(format!("copy-code-0-{gantt_hash:016x}"));
        assert!(
            window
                .try_find(format!("mermaid-toggle-0-{gantt_hash:016x}"))
                .is_none()
        );
    })
    .unwrap();

    let partial = "flowchart LR\n  A[Plan] --> B[Ship]";
    let partial_hash = fnv1a_64(partial.as_bytes());
    let toggle = format!("mermaid-toggle-0-{partial_hash:016x}");
    show_reply(
        cx,
        handle,
        &view,
        format!("Drawing it now:\n\n```mermaid\n{partial}"),
    );
    cx.update_window(handle, |_, window, _| {
        assert!(window.try_find(toggle.clone()).is_none());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.text().contains("flowchart LR")),
            "an unfinished block shows its source as code"
        );
    })
    .unwrap();

    // The closing fence streams in: the same block becomes a diagram.
    show_reply(
        cx,
        handle,
        &view,
        format!("Drawing it now:\n\n```mermaid\n{partial}\n```"),
    );
    cx.update_window(handle, |_, window, _| {
        assert!(window.find(toggle.clone()).visible());
        assert!(painted(window, "Plan") && painted(window, "Ship"));
    })
    .unwrap();
}
