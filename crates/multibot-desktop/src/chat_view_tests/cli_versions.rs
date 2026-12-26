use super::*;
use multibot_core::workspaces::PaletteRow;
use multibot_proto::{CliVersionInfo, HarnessChoice, ServerEvent};
use std::collections::BTreeMap;

fn versions(entries: &[(AgentKind, &str, Option<&str>)]) -> BTreeMap<AgentKind, CliVersionInfo> {
    entries
        .iter()
        .map(|(agent, installed, latest)| {
            (
                *agent,
                CliVersionInfo {
                    installed: (*installed).into(),
                    latest: latest.map(Into::into),
                },
            )
        })
        .collect()
}

fn report(
    v: &mut MultibotView,
    host: &str,
    entries: &[(AgentKind, &str, Option<&str>)],
    cx: &mut gpui_kit::Context<MultibotView>,
) {
    v.handle_daemon_server_event_with_hint(
        host,
        ServerEvent::Harnesses {
            choices: HarnessChoice::defaults(),
            models: Vec::new(),
            cli_versions: versions(entries),
        },
        false,
        cx,
    );
}

fn open_chat(v: &mut MultibotView, agent: AgentKind) {
    let session = SessionSummary {
        id: "cli-version-chat".into(),
        agent,
        ..Default::default()
    };
    v.connection.sessions = vec![session.clone()];
    v.selection.selected_session = Some(session);
}

fn assert_text(window: &Window, id: &'static str, expected: &str) {
    let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
        .iter()
        .filter(|text| text.path().contains(&id.into()))
        .map(|text| text.text().to_string())
        .collect();
    assert_eq!(texts, [expected], "{id}");
}

#[gpui_kit::test]
fn composer_menu_shows_cli_version_and_available_update(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            open_chat(v, AgentKind::Claude);
            v.chat_state.composer_menu_open = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("composer-cli-version").is_none());

        view.update(cx, |v, cx| {
            report(
                v,
                "local",
                &[
                    (AgentKind::Claude, "2.1.358", None),
                    (AgentKind::Codex, "0.160.0", Some("0.180.0")),
                ],
                cx,
            );
            open_chat(v, AgentKind::Claude);
            cx.notify();
        });
        window.render_frame(cx);
        assert_text(window, "composer-cli-version", "v2.1.358");
        let menu = window.find("composer-options").bounds();
        let button = window.find("composer-provider").bounds();
        let version = window.find("composer-cli-version").bounds();
        assert!(button.right() <= version.left() && version.right() <= menu.right());

        // The registry already knows a newer Codex.
        view.update(cx, |v, cx| {
            open_chat(v, AgentKind::Codex);
            cx.notify();
        });
        window.render_frame(cx);
        assert_text(
            window,
            "composer-cli-version",
            "v0.160.0 · 0.180.0 available",
        );

        // Another host running a newer Claude is enough, without any registry.
        view.update(cx, |v, cx| {
            report(v, "peer", &[(AgentKind::Claude, "2.1.360", None)], cx);
            // An older daemon build reports nothing and must not erase what is known.
            report(v, "local", &[], cx);
            open_chat(v, AgentKind::Claude);
            cx.notify();
        });
        window.render_frame(cx);
        assert_text(
            window,
            "composer-cli-version",
            "v2.1.358 · 2.1.360 available",
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn provider_picker_and_draft_harness_menu_show_cli_versions(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            report(
                v,
                "local",
                &[
                    (AgentKind::Claude, "2.1.358", None),
                    (AgentKind::Codex, "0.160.0", Some("0.180.0")),
                ],
                cx,
            );
            open_chat(v, AgentKind::Claude);
            v.open_provider_picker(window, cx);
        });
        window.render_frame(cx);
        let chords: Vec<(String, String)> = view
            .read(cx)
            .provider_picker_rows("")
            .into_iter()
            .filter_map(|row| match row {
                PaletteRow::Command { label, chord, .. } => Some((label, chord)),
                _ => None,
            })
            .collect();
        let expected = [
            ("Claude", "v2.1.358 · Active"),
            ("Codex", "v0.160.0 · 0.180.0 available"),
            ("Antigravity", ""),
            ("Pi", ""),
            ("Cursor", ""),
        ]
        .map(|(label, chord)| (label.to_string(), chord.to_string()));
        assert_eq!(chords, expected);
        for index in 0..expected.len() {
            assert!(window.find(format!("pal-provider-{index}")).visible());
        }
        // A model picked in the composer has no row of its own, so its harness stays active.
        view.update(cx, |v, cx| {
            v.update_composer_options(|options| options.model = Some("opus".into()), cx);
            assert!(v.provider_picker_rows("claude").iter().any(|row| matches!(
                row,
                PaletteRow::Command { chord, .. } if chord == "v2.1.358 · Active"
            )));
        });
        window.press("escape", cx);

        view.update(cx, |v, cx| {
            v.selection.selected_session = None;
            v.chat_state.draft_session = Some(crate::chat_view::DraftSession {
                agent: AgentKind::Claude,
                windows_shell: Default::default(),
                cwd: None,
                host: "local".into(),
                workspace_id: None,
                return_session: None,
                previous_before_draft: None,
                open_picker: Some(crate::chat_view::DraftPicker::Harness),
                pending_project_dir_host: None,
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert_text(
            window,
            "draft-harness-version-1",
            "v0.160.0 · 0.180.0 available",
        );
        assert_text(window, "draft-harness-version-2", "v2.1.358");
        assert!(window.try_find("draft-harness-version-3").is_none());
        window.click("draft-harness-option-1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_composer_agent(), AgentKind::Codex);
    })
    .unwrap();
}
