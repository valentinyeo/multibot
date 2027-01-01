use super::*;

#[test]
fn attachment_classifier_enforces_10_image_10_file_and_size_caps() {
    assert!(is_supported_image_ext("/tmp/shot.PNG"));
    assert!(is_supported_image_ext("C:\\pics\\a.webp"));
    assert!(!is_supported_image_ext("C:\\dir.png\\noext"));
    assert!(!is_supported_image_ext("a.png.exe"));
    assert!(!is_supported_image_ext("a.png?v=1"));

    let mut items = Vec::new();
    for i in 0..12 {
        items.push(AttachmentCandidate {
            path: PathBuf::from(format!("img_{i}.png")),
            size_bytes: 1024,
        });
    }
    items.push(AttachmentCandidate {
        path: PathBuf::from("huge.jpg"),
        size_bytes: MAX_IMAGE_BYTES + 1,
    });
    for i in 0..11 {
        items.push(AttachmentCandidate {
            path: PathBuf::from(format!("doc_{i}.pdf")),
            size_bytes: 2048,
        });
    }
    items.push(AttachmentCandidate {
        path: PathBuf::from("huge.bin"),
        size_bytes: MAX_FILE_BYTES + 1,
    });

    let c = classify_and_validate_attachments(&items);
    assert_eq!(c.images.len(), MAX_IMAGE_ATTACHMENTS);
    assert_eq!(c.files.len(), MAX_FILE_ATTACHMENTS);
    assert_eq!(c.rejected_oversize.len(), 2);
    assert_eq!(c.rejected_too_many, 3);
}

#[test]
fn ssh_upload_command_sanitizes_hostile_names_and_uses_multibot_dir() {
    let cmd = build_ssh_upload_command("../sess $(pwn)", "..'evil' `rm -rf`.png", 4242);
    assert!(cmd.contains("$HOME/.multibot/uploads/"));
    assert!(!cmd.contains(".multiprompt"));
    assert!(!cmd.contains('"'), "must contain zero double quotes");
    assert!(cmd.contains("umask 077"));
    assert!(cmd.contains("mktemp -d"));
    assert!(cmd.contains("wc -c"));
    assert!(cmd.contains("ln -T"));
    assert!(cmd.contains("4242"));
    assert!(!cmd.contains("$(") || cmd.contains("$(mktemp") || cmd.contains("$(wc"));
    assert!(!cmd.contains("pwn)"));
    assert!(!cmd.contains("'evil'"));
    assert!(!cmd.contains('`'));
    assert!(cmd.contains("___evil___rm_-rf_.png"));
}

#[test]
fn image_cache_path_uses_sha256_and_sanitized_ext() {
    let dir = PathBuf::from("/tmp/imgcache");
    let p = image_cache_path_in(&dir, "https://example.com/a.png", "WEBP");
    let name = p.file_name().unwrap().to_string_lossy();
    assert!(name.ends_with(".webp"));
    assert_eq!(name.len(), 64 + 1 + 4);

    let fallback = image_cache_path_in(&dir, "k", "../exe");
    assert!(fallback.to_string_lossy().ends_with(".png"));
}

#[test]
fn zoom_font_saturates_extreme_deltas_and_image_helpers_handle_spaces_and_query_urls() {
    let mut st = ChatViewState::default();
    assert_eq!(st.zoom_font(i16::MAX), MAX_CHAT_FONT_SIZE_PT);
    assert_eq!(st.zoom_font(i16::MIN), MIN_CHAT_FONT_SIZE_PT);

    // plan_image_insert trims BOTH leading and trailing spaces
    let ins = plan_image_insert("hi", 2, 2, "  img.png").unwrap();
    assert_eq!(ins.text, "hi img.png ");
    assert_eq!(ins.caret_byte, 11);

    // image_ext_from_url strips ?query and #fragment
    assert_eq!(image_ext_from_url("https://host/img.webp?sig=abc"), "webp");
    assert_eq!(
        image_ext_from_url("https://host/img.jpeg?x=1#section"),
        "jpeg"
    );
    assert_eq!(image_ext_from_url("https://host.com/noext?a=1.jpg"), "png");
}

#[test]
fn plan_image_insert_trims_all_whitespace_and_rejects_control_ws_only() {
    assert_eq!(plan_image_insert("hi", 2, 2, "\t\r\n"), None);
    assert_eq!(plan_image_insert("hi", 2, 2, " \t\r\n "), None);

    let ssh_stdout = plan_image_insert("hi", 2, 2, "/home/u/.multibot/uploads/s/pic.png\n")
        .expect("ssh stdout with trailing newline must trim cleanly");
    assert_eq!(ssh_stdout.text, "hi /home/u/.multibot/uploads/s/pic.png ");
    assert_eq!(ssh_stdout.caret_byte, ssh_stdout.text.len());

    let padded = plan_image_insert("hi", 2, 2, " \t img.png \r\n ")
        .expect("tabs/newlines around image ref must trim");
    assert_eq!(padded.text, "hi img.png ");
    assert_eq!(padded.caret_byte, 11);
}

#[gpui_kit::test]
fn focused_composer_capture_actions_nav_paste_end_and_normal_editing(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = SessionSummary {
        id: "composer-nav-1".into(),
        agent: AgentKind::Claude,
        title: "Composer Nav".into(),
        ..Default::default()
    };

    let tmp_dir = std::env::temp_dir().join(format!("multibot-paste-cap-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let png_path = tmp_dir.join("pasted.png");
    std::fs::write(&png_path, b"\x89PNG\r\n\x1a\n12345678").unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::Assistant,
                    text: "First message".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::User,
                    text: "Waiting message".into(),
                    ..Default::default()
                },
            ];
            v.chat_state.failed_sends.insert(
                "m1".into(),
                FailedSend {
                    message_id: "m1".into(),
                    text: "Waiting message".into(),
                    reason: "offline".into(),
                    skipped: None,
                },
            );
            v.inputs.prompt_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
                inp.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Up/Down/Delete directly while prompt-input is focused (NO ctrl-f!)
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            Some(1),
            "Up while empty prompt-input is focused must focus newest message"
        );

        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));

        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));

        window.press("delete", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).history.messages.len(),
            1,
            "Delete on focused waiting message while prompt-input is focused must cancel it"
        );

        // 2. End on empty focused prompt-input jumps to newest (clears focus)
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));
        window.press("end", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            None,
            "End on empty focused prompt-input must jump to newest"
        );

        // 3. Ctrl+V with ExternalPaths stages image while prompt-input is focused
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                [png_path.clone()].into_iter().collect(),
            ))],
        });
        window.press("ctrl-v", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.pending_attachments.len(),
            1,
            "Ctrl+V with ExternalPaths while prompt-input is focused must stage the image"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        let composer = window.find("chat-composer-pill").bounds();
        let strip = window.find("composer-attachments-strip");
        assert!(strip.visible());
        let strip = strip.bounds();
        assert!(strip.left() > composer.left() && strip.right() < composer.right());
        assert!(strip.top() > composer.top() && strip.bottom() < composer.bottom());
        assert_eq!(
            window.find("staged-att-0").bounds().size,
            gpui_kit::size(px(48.0), px(48.0))
        );

        // 4. Normal text paste & non-empty Up stay untouched
        cx.write_to_clipboard(ClipboardItem::new_string(" hello".into()));
        window.press("ctrl-v", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .contains("hello"),
            "Ctrl+V with text clipboard must paste text normally"
        );
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            None,
            "Up with non-empty prompt-input must NOT hijack message navigation"
        );
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui_kit::test]
fn composer_shows_image_thumbnails_inside_box_preview_and_remove(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let tmp_dir = std::env::temp_dir().join(format!("multibot-composer-thumbs-{}", now_unix_ms()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let paths = [
        tmp_dir.join("first.png"),
        tmp_dir.join("second.png"),
        tmp_dir.join("crash-report.log"),
    ];
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\x0bIDAT\x78\x9c\x63\x60\0\x02\0\0\x05\0\x01\x7a\x5e\xab\x3f\0\0\0\0IEND\xae\x42\x60\x82";
    std::fs::write(&paths[0], png).unwrap();
    std::fs::write(&paths[1], png).unwrap();
    std::fs::write(&paths[2], vec![b'x'; 18_000]).unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "composer-thumbnails".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        let empty_composer = window.find("chat-composer-pill").bounds();
        assert!(window.try_find("composer-attachments-strip").is_none());
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                paths.iter().cloned().collect(),
            ))],
        });
        window.press("ctrl-v", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.pending_attachments.len(), 3);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        let composer = window.find("chat-composer-pill").bounds();
        let strip = window.find("composer-attachments-strip");
        assert!(strip.visible());
        let strip = strip.bounds();
        let prompt = window.find("prompt-input").bounds();
        assert!(strip.left() > composer.left() && strip.right() < composer.right());
        assert!(strip.top() > composer.top() && strip.bottom() < composer.bottom());
        assert!(strip.bottom() <= prompt.top());
        for id in ["staged-att-0", "staged-att-1"] {
            let bounds = window.find(id).bounds();
            assert_eq!(bounds.size, gpui_kit::size(px(48.0), px(48.0)), "{id}");
            assert!(bounds.left() > strip.left() && bounds.right() < strip.right());
            assert!(bounds.top() > strip.top() && bounds.bottom() < strip.bottom());
        }
        let scale = window.scale_factor();
        let tile_size = window.find("staged-att-0").bounds().size.scale(scale);
        let image_radius = crate::chat_composer_attachments::TILE_IMAGE_RADIUS.scale(scale);
        assert!(
            window.painted_quads().into_iter().any(|q| {
                q.bounds.size == tile_size
                    && q.border_widths.left > gpui_kit::ScaledPixels::default()
                    && q.corner_radii.top_left - q.border_widths.left == image_radius
            }),
            "the image corners must follow the inner edge of the painted tile border"
        );
        let file = window.find("staged-att-2").bounds();
        assert_eq!(file.size.height, px(48.0));
        assert!(file.size.width <= px(190.0));
        let text = gpui_kit::base::test_support::texts(window);
        for label in ["LOG", "crash-report.log", "18 KB"] {
            assert!(text.iter().any(|t| t.text() == label), "{label}");
        }

        window.click("staged-att-0", cx);
        window.render_frame(cx);
        assert!(window.find("image-viewer-modal").visible());
        assert_eq!(
            view.read(cx)
                .chat_state
                .image_viewer
                .as_ref()
                .unwrap()
                .local_path
                .as_ref(),
            Some(&paths[0])
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
        assert!(window.try_find("image-viewer-modal").is_none());
        window.click("remove-att-0", cx);
        window.render_frame(cx);
        let remaining = &view.read(cx).chat_state.pending_attachments;
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].path, paths[1]);
        assert_eq!(remaining[1].path, paths[2]);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        window.click("remove-att-0", cx);
        window.render_frame(cx);
        window.click("remove-att-0", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.pending_attachments.is_empty());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        assert!(window.try_find("composer-attachments-strip").is_none());
        let composer = window.find("chat-composer-pill").bounds();
        assert_eq!(composer, empty_composer);
        let attach = window.find("attach-file-btn").bounds();
        let send = window.find("send-prompt").bounds();
        assert_eq!(
            attach.left() - composer.left(),
            composer.right() - send.right()
        );
        for id in ["attach-file-btn", "composer-voice", "send-prompt"] {
            assert_eq!(
                window.find(id).bounds().center().y,
                composer.center().y,
                "{id}"
            );
        }
    })
    .unwrap();
    std::fs::remove_dir_all(tmp_dir).unwrap();
}

#[gpui_kit::test]
fn composer_enter_sends_attachments_without_text(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = std::env::temp_dir().join(format!("multibot-composer-send-{}.log", now_unix_ms()));
    std::fs::write(&path, b"attachment only").unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "attachment-only".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            v.connection.daemon_tx = Some(tx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            v.stage_dropped_paths(std::slice::from_ref(&path), window, cx);
        });
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.pending_attachments.is_empty());
        assert!(window.try_find("composer-attachments-strip").is_none());
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|request| match request {
                ClientRequest::SendPrompt {
                    session_id, text, ..
                } => Some((session_id, text)),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            vec![("attachment-only".into(), path.display().to_string())]
        );
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn cumulative_attachment_caps_enforce_max_10_images_and_10_files_across_batches(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = SessionSummary {
        id: "cap-1".into(),
        agent: AgentKind::Claude,
        title: "Cap Session".into(),
        ..Default::default()
    };

    let tmp_dir = std::env::temp_dir().join(format!("multibot-attach-cap-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let mut pngs = Vec::new();
    let mut txts = Vec::new();
    for i in 0..12 {
        let p = tmp_dir.join(format!("img-{i}.png"));
        std::fs::write(&p, b"\x89PNG\r\n\x1a\n1234").unwrap();
        pngs.push(p);
        let f = tmp_dir.join(format!("doc-{i}.txt"));
        std::fs::write(&f, b"hello attachment").unwrap();
        txts.push(f);
    }

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.stage_dropped_paths(&pngs[0..6], window, cx);
            assert_eq!(v.chat_state.pending_attachments.len(), 6);
            assert!(v.notice.is_none());

            // Second batch of 6 images: only 4 accepted (total 10), 2 rejected with notice
            v.stage_dropped_paths(&pngs[6..12], window, cx);
            let img_count = v
                .chat_state
                .pending_attachments
                .iter()
                .filter(|a| a.is_image)
                .count();
            assert_eq!(
                img_count, MAX_IMAGE_ATTACHMENTS,
                "cumulative image staging must cap at 10 across multiple drops"
            );
            assert!(
                v.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("2 extra attachment")),
                "expected notice reporting 2 skipped images, got {:?}",
                v.notice
            );

            // Files are counted against their own separate 10-file cap
            v.notice = None;
            v.stage_dropped_paths(&txts[0..6], window, cx);
            v.stage_dropped_paths(&txts[6..12], window, cx);
            let file_count = v
                .chat_state
                .pending_attachments
                .iter()
                .filter(|a| !a.is_image)
                .count();
            assert_eq!(
                file_count, MAX_FILE_ATTACHMENTS,
                "cumulative file staging must cap at 10 independently of images"
            );
            assert!(
                v.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("2 extra attachment"))
            );
        });
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn ssh_upload_command_streams_file_and_substitutes_remote_path() {
    let substituted = substitute_uploaded_attachment_paths(
        "inspect shot.png and shot.png please",
        &[
            (
                "shot.png".into(),
                "/home/u/.multibot/uploads/s1/shot.png".into(),
            ),
            (
                "shot.png".into(),
                "/home/u/.multibot/uploads/s1/1-shot.png".into(),
            ),
        ],
    );
    assert_eq!(
        substituted,
        "inspect /home/u/.multibot/uploads/s1/shot.png and /home/u/.multibot/uploads/s1/1-shot.png please"
    );

    let appended = substitute_uploaded_attachment_paths(
        "describe this",
        &[(
            "removed.png".into(),
            "/home/u/.multibot/uploads/s1/removed.png".into(),
        )],
    );
    assert_eq!(
        appended,
        "describe this\n/home/u/.multibot/uploads/s1/removed.png"
    );

    #[cfg(unix)]
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tmp_dir =
            std::env::temp_dir().join(format!("multibot-ssh-upload-test-{}", std::process::id()));
        let fake_home = tmp_dir.join("home");
        let _ = std::fs::create_dir_all(&fake_home);
        let local_file = tmp_dir.join("shot.png");
        let payload = b"\x89PNG\r\n\x1a\nmultibot-upload-payload";
        std::fs::write(&local_file, payload).unwrap();

        let cmd_str = build_ssh_upload_command("sess-42", "shot.png", payload.len() as u64);
        let (first_remote, second_remote) = rt.block_on(async {
            let mut cmd1 = tokio::process::Command::new("sh");
            cmd1.args(["-c", &cmd_str]).env("HOME", &fake_home);
            let p1 = multibot_core::daemon_deploy::upload_file_to_command(&mut cmd1, &local_file)
                .await
                .expect("first upload must succeed");

            let mut cmd2 = tokio::process::Command::new("sh");
            cmd2.args(["-c", &cmd_str]).env("HOME", &fake_home);
            let p2 = multibot_core::daemon_deploy::upload_file_to_command(&mut cmd2, &local_file)
                .await
                .expect("second upload collision dedup must succeed");
            (p1, p2)
        });

        assert!(first_remote.ends_with("/.multibot/uploads/sess-42/shot.png"));
        assert!(second_remote.ends_with("/.multibot/uploads/sess-42/1-shot.png"));
        assert_eq!(std::fs::read(&first_remote).unwrap(), payload);
        assert_eq!(std::fs::read(&second_remote).unwrap(), payload);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[gpui_kit::test]
fn stage_dropped_paths_rejects_directories_and_missing_paths_with_notice(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = SessionSummary {
        id: "dir-check-1".into(),
        agent: AgentKind::Claude,
        title: "Dir Check".into(),
        ..Default::default()
    };

    let tmp_dir =
        std::env::temp_dir().join(format!("multibot-attach-dir-check-{}", std::process::id()));
    let sub_dir = tmp_dir.join("folder-not-file");
    let _ = std::fs::create_dir_all(&sub_dir);
    let missing_path = tmp_dir.join("does-not-exist.png");
    let valid_file = tmp_dir.join("real.txt");
    std::fs::write(&valid_file, b"valid-bytes").unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());

            // Directory + missing path must be rejected with a clear notice and 0 staged.
            v.stage_dropped_paths(&[sub_dir.clone(), missing_path.clone()], window, cx);
            assert!(v.chat_state.pending_attachments.is_empty());
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
            assert!(
                v.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("2 non-file or inaccessible")),
                "expected notice for rejected directory/missing path, got {:?}",
                v.notice
            );

            // Mixed batch: regular file staged, directory skipped with notice.
            v.notice = None;
            v.stage_dropped_paths(&[sub_dir.clone(), valid_file.clone()], window, cx);
            assert_eq!(v.chat_state.pending_attachments.len(), 1);
            assert_eq!(v.chat_state.pending_attachments[0].path, valid_file);
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
            assert!(
                v.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("1 non-file or inaccessible"))
            );
        });
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn prepare_attachment_upload_command_uses_fresh_stat_after_file_edit() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tmp_dir = std::env::temp_dir().join(format!("multibot-fresh-stat-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let file_path = tmp_dir.join("notes.txt");
    std::fs::write(&file_path, b"short").unwrap();

    let att = StagedAttachment {
        path: file_path.clone(),
        is_image: false,
        size_bytes: 5,
        inserted_token: "notes.txt".into(),
    };

    // Modify file after staging so its byte length grows from 5 to 31.
    let updated = b"updated-content-longer-than-5!!";
    std::fs::write(&file_path, updated).unwrap();

    let cmd_str = rt
        .block_on(prepare_attachment_upload_command("target-session-99", &att))
        .expect("fresh stat command should succeed");
    assert!(
        cmd_str.contains(&format!("-eq {}", updated.len())),
        "expected command to use fresh size {}, got: {cmd_str}",
        updated.len()
    );
    assert!(
        cmd_str.contains("$HOME/.multibot/uploads/target-session-99"),
        "expected command to target actual session dir, got: {cmd_str}"
    );

    #[cfg(unix)]
    {
        let fake_home = tmp_dir.join("home");
        let _ = std::fs::create_dir_all(&fake_home);
        let remote_path = rt.block_on(async {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.args(["-c", &cmd_str]).env("HOME", &fake_home);
            multibot_core::daemon_deploy::upload_file_to_command(&mut cmd, &file_path)
                .await
                .expect("upload with fresh stat size must succeed")
        });
        assert_eq!(std::fs::read(&remote_path).unwrap(), updated);
    }

    // Replacing the file with a directory or deleting it must fail before upload.
    std::fs::remove_file(&file_path).unwrap();
    assert!(
        rt.block_on(prepare_attachment_upload_command("target-session-99", &att))
            .is_err()
    );
    std::fs::create_dir_all(&file_path).unwrap();
    assert!(
        rt.block_on(prepare_attachment_upload_command("target-session-99", &att))
            .is_err()
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui_kit::test]
fn failed_upload_restores_prompt_quote_and_attachments_safely(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess_a = SessionSummary {
        id: "upload-restore-a".into(),
        agent: AgentKind::Claude,
        title: "Session A".into(),
        ..Default::default()
    };
    let sess_b = SessionSummary {
        id: "upload-restore-b".into(),
        agent: AgentKind::Claude,
        title: "Session B".into(),
        ..Default::default()
    };
    let quote = ReplyQuote {
        message_id: "m1".into(),
        preview: "prior answer".into(),
        full_text: "prior answer".into(),
    };
    let staged = vec![StagedAttachment {
        path: PathBuf::from("/tmp/shot.png"),
        is_image: true,
        size_bytes: 123,
        inserted_token: "shot.png".into(),
    }];

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess_a.clone(), sess_b.clone()];
            v.selection.selected_session = Some(sess_a.clone());

            // 1. Same session, empty draft -> restores prompt, quote, and attachments.
            let snippet = QuotedSnippet {
                id: 1,
                preview: "part".into(),
                full_text: "full highlighted part".into(),
            };
            let label = snippet.inline_label();
            let content = InputContent::new(format!("{label} please check shot.png @Other"))
                .with_token(
                    0..label.len(),
                    InlineToken::new(snippet.token_id(), label.clone()),
                )
                .unwrap();
            let start = content.text().len() - "@Other".len();
            let content = content
                .with_token(
                    start..start + "@Other".len(),
                    InlineToken::new("host:claude:other", "@Other"),
                )
                .unwrap();
            v.restore_failed_upload_draft(
                &v.session_key_for(&sess_a),
                content.clone(),
                Some(quote.clone()),
                vec![QuotedSnippet {
                    id: 1,
                    preview: "part".into(),
                    full_text: "full highlighted part".into(),
                }],
                staged.clone(),
                "Attachment upload failed: connection reset".into(),
                window,
                cx,
            );
            assert_eq!(v.inputs.prompt_input.read(cx).content(), content);
            assert_eq!(
                v.chat_state
                    .reply_quote
                    .as_ref()
                    .map(|q| q.message_id.as_str()),
                Some("m1")
            );
            assert_eq!(v.chat_state.pending_attachments.len(), 1);
            assert_eq!(
                v.chat_state.quoted_snippets[0].full_text,
                "full highlighted part"
            );
            assert!(
                v.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("connection reset"))
            );

            // 2. Same session, user already typed a new draft -> must NOT clobber new draft.
            v.chat_state.pending_attachments.clear();
            v.chat_state.quoted_snippets.clear();
            v.chat_state.reply_quote = None;
            v.inputs
                .prompt_input
                .update(cx, |inp, cx| inp.set_value("new draft", window, cx));
            v.restore_failed_upload_draft(
                &v.session_key_for(&sess_a),
                "old failed prompt".into(),
                Some(quote.clone()),
                vec![QuotedSnippet {
                    id: 1,
                    preview: "part".into(),
                    full_text: "full highlighted part".into(),
                }],
                staged.clone(),
                "Attachment upload failed: timeout".into(),
                window,
                cx,
            );
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), "new draft");
            assert!(v.chat_state.pending_attachments.is_empty());
            assert!(v.chat_state.quoted_snippets.is_empty());
            assert!(v.chat_state.reply_quote.is_none());
            assert!(v.notice.as_deref().is_some_and(|n| n.contains("timeout")));

            // 3. Switched to Session B -> must NOT leak Session A's draft/attachments into Session B.
            v.selection.selected_session = Some(sess_b.clone());
            v.inputs
                .prompt_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            v.restore_failed_upload_draft(
                &v.session_key_for(&sess_a),
                "session a prompt".into(),
                Some(quote.clone()),
                vec![QuotedSnippet {
                    id: 1,
                    preview: "part".into(),
                    full_text: "full highlighted part".into(),
                }],
                staged.clone(),
                "Attachment upload failed: broken pipe".into(),
                window,
                cx,
            );
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
            assert!(v.chat_state.pending_attachments.is_empty());
            assert!(v.chat_state.quoted_snippets.is_empty());
            assert!(v.chat_state.reply_quote.is_none());
            assert!(
                v.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("broken pipe"))
            );
        });
    })
    .unwrap();
}

#[test]
fn image_urls_unfurl_from_optimistic_and_text_blocks_without_duplicates() {
    let url = "https://screencast2.com/LhjAn.png?key=1#preview";
    let mut message = ChatMessage {
        text: format!("See ({url}), {url}. https://host/file.txt http://host/a.png"),
        ..Default::default()
    };
    assert_eq!(message_image_urls(&message), vec![url]);
    message.blocks = vec![MessageBlock::Text {
        text: message.text.clone(),
    }];
    assert_eq!(message_image_urls(&message), vec![url]);
    message.blocks.push(MessageBlock::Image {
        url: Some(url.into()),
        local_path: None,
        alt: String::new(),
    });
    assert!(message_image_urls(&message).is_empty());
}

#[gpui_kit::test]
fn session_drafts_preserve_text_quotes_attachments_and_clear_only_the_sent_chat(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let a = SessionSummary {
        id: "draft-a".into(),
        ..Default::default()
    };
    let b = SessionSummary {
        id: "draft-b".into(),
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.select_session(a.clone(), cx));
        window.render_frame(cx);
        window.input("  Draft A é\nsecond line  ", cx);
        view.update(cx, |v, cx| {
            v.set_reply_quote("source".into(), "Quoted reply".into(), cx);
            v.quote_snippet("Full selected passage".into(), window, cx);
            v.chat_state.pending_attachments.push(StagedAttachment {
                path: PathBuf::from("/tmp/draft-attachment.txt"),
                is_image: false, size_bytes: 3, inserted_token: "draft-attachment.txt".into(),
            });
        });
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.replace_range_with_token(input.selected_range(), InlineToken::new("host:claude:mention-target", "@Other chat"), window, cx).unwrap();
            });
        });
        let a_content = view.read(cx).inputs.prompt_input.read(cx).content();
        assert_eq!(a_content.tokens().len(), 2);
        view.update(cx, |v, cx| v.select_session(b.clone(), cx));
        window.render_frame(cx);
        assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
        assert!(view.read(cx).chat_state.reply_quote.is_none());
        assert!(view.read(cx).chat_state.quoted_snippets.is_empty());
        assert!(view.read(cx).chat_state.pending_attachments.is_empty());
        window.input("Draft B stays here", cx);
        view.update(cx, |v, cx| v.select_session(a.clone(), cx));
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).content(), a_content);
        assert_eq!(view.read(cx).chat_state.quoted_snippets[0].full_text, "Full selected passage");
        assert_eq!(view.read(cx).chat_state.pending_attachments.len(), 1);
        assert_eq!(view.read(cx).chat_state.reply_quote.as_ref().unwrap().full_text, "Quoted reply");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.send_current_prompt(window, cx);
            assert!(!v.chat_state.session_drafts.contains_key(&v.session_key_for(&a)));
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
        });
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|request| {
            matches!(request, ClientRequest::SendPrompt { session_id, text, .. }
                if session_id == "draft-a" && text.contains("Full selected passage") && text.contains("Quoted reply"))
        }));
        view.update(cx, |v, cx| v.select_session(b.clone(), cx));
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_ref(), "Draft B stays here");
        view.update(cx, |v, cx| v.select_session(a.clone(), cx));
        window.render_frame(cx);
        assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
    }).unwrap();
}

#[gpui_kit::test]
fn image_viewer_fits_inline_images_and_closes_on_backdrop_or_session_switch(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let path = std::env::temp_dir().join(format!("multibot-wide-image-{}.png", now_unix_ms()));
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(1920u32.to_be_bytes());
    png.extend(1080u32.to_be_bytes());
    std::fs::write(&path, png).unwrap();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "viewer".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "image".into(),
                role: MessageRole::Assistant,
                blocks: vec![MessageBlock::Image {
                    url: Some("file:///not-allowed".into()),
                    local_path: Some(path.to_string_lossy().into()),
                    alt: "Screenshot".into(),
                }],
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        let card = window.find("chat-image-0-block-0").bounds();
        assert_eq!(
            (f32::from(card.size.width), f32::from(card.size.height)),
            (320.0, 180.0)
        );
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        assert!(window.find("image-viewer-modal").visible());
        assert!(window.try_find("image-viewer-open-browser").is_none());
        let image = window.find("image-viewer-content").bounds();
        assert!(
            (f32::from(image.size.width) / f32::from(image.size.height) - 16.0 / 9.0).abs() < 0.01
        );
        window.click_at("image-viewer-modal", gpui_kit::point(px(8.0), px(8.0)), cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.select_session(
                SessionSummary {
                    id: "other".into(),
                    ..Default::default()
                },
                cx,
            )
        });
        assert!(view.read(cx).chat_state.image_viewer.is_none());
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn failed_remote_markdown_link_omits_broken_image_card(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let url = "https://yeoux.net/explorations/mbru-478-test.png";
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "failed-markdown-embed".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "failed-markdown".into(),
                role: MessageRole::Assistant,
                text: format!("[desktop proof]({url})"),
                ..Default::default()
            }];
            v.chat_state
                .image_fetch_state
                .insert(url.into(), ImageFetchState::Failed);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-image-0-url-0").is_none());
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(
            texts.iter().any(|t| t.text() == "desktop proof"),
            "{texts:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn collapsed_cli_message_never_renders_auto_image_card(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let url = "https://yeoux.net/explorations/mbru-478-cli.png";
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "collapsed-cli-embed".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "collapsed-cli".into(),
                role: MessageRole::User,
                text: format!("[Message from CLI]: [worker-done] finished {url}"),
                ..Default::default()
            }];
            v.chat_state
                .image_fetch_state
                .insert(url.into(), ImageFetchState::Failed);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("incoming-msg-toggle-0").expanded(), Some(false));
        assert!(window.try_find("incoming-msg-body-0").is_none());
        assert!(window.try_find("chat-image-0-url-0").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn cached_remote_image_still_renders_preview_card(cx: &mut TestAppContext) {
    const TINY_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8,
        4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1,
        5, 1, 1, 39, 24, 227, 102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let (handle, view) = open_test_chat_window(cx);
    let url = "https://yeoux.net/explorations/mbru-478-cached.png";
    let path = image_cache_path(url, image_ext_from_url(url));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, TINY_PNG).unwrap();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "cached-embed".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "cached-image".into(),
                role: MessageRole::Assistant,
                text: format!("See {url}"),
                ..Default::default()
            }];
            v.chat_state
                .image_fetch_state
                .insert(url.into(), ImageFetchState::Cached);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("chat-image-0-url-0").visible());
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn composer_attach_button_opens_native_picker_and_stages_pdf_and_png(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let tmp_dir = std::env::temp_dir().join(format!(
        "multibot-composer-attach-picker-{}",
        now_unix_ms()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let pdf_path = tmp_dir.join("report.pdf");
    let png_path = tmp_dir.join("diagram.png");
    std::fs::write(&pdf_path, b"%PDF-1.4\n%multibot-test\n").unwrap();
    std::fs::write(&png_path, include_bytes!("../test_fixtures/favicon-red.png")).unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "picker-attach".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("composer-options").is_some());
        window.click("composer-attach", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.composer_menu_open);
        assert!(window.try_find("composer-options").is_none());
    })
    .unwrap();

    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files);
        assert!(!options.directories);
        assert!(options.multiple);
        assert_eq!(options.prompt.as_deref(), Some("Attach files"));
        Some(vec![pdf_path.clone(), png_path.clone()])
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        {
            let view = view.read(cx);
            let attachments = &view.chat_state.pending_attachments;
            assert_eq!(attachments.len(), 2);
            assert!(
                attachments
                    .iter()
                    .any(|a| a.path == pdf_path && !a.is_image),
                "picked PDF must stage as a non-image file"
            );
            assert!(
                attachments.iter().any(|a| a.path == png_path && a.is_image),
                "picked PNG must stage as an image"
            );
        }
        let strip = window.find("composer-attachments-strip");
        assert!(strip.visible());
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

/// Selects an agent chat, puts `entries` on the clipboard and presses Ctrl+V in the composer.
fn paste_into_composer(
    view: &gpui_kit::Entity<MultibotView>,
    entries: Vec<ClipboardEntry>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    view.update(cx, |v, cx| {
        v.selection.selected_session = Some(SessionSummary {
            id: "clipboard-image".into(),
            agent: AgentKind::Claude,
            ..Default::default()
        });
        v.inputs
            .prompt_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    });
    window.render_frame(cx);
    cx.write_to_clipboard(ClipboardItem { entries });
    window.press("ctrl-v", cx);
    window.render_frame(cx);
}

fn clipboard_image(format: gpui_kit::ImageFormat, bytes: Vec<u8>) -> ClipboardEntry {
    ClipboardEntry::Image(gpui_kit::Image::from_bytes(format, bytes))
}

fn rgb_png(pixel: [u8; 3]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixel)
        .unwrap();
    bytes
}

/// A 2x2 BMP laid out as Postbox copies it: 40-byte header, 32 bits, zero padding bytes.
/// Top row red, green; bottom row blue, white.
fn postbox_bmp() -> Vec<u8> {
    let mut bmp = b"BM".to_vec();
    bmp.extend(70u32.to_le_bytes());
    bmp.extend(0u32.to_le_bytes());
    bmp.extend(54u32.to_le_bytes());
    bmp.extend(40u32.to_le_bytes());
    bmp.extend(2i32.to_le_bytes());
    bmp.extend(2i32.to_le_bytes());
    bmp.extend(1u16.to_le_bytes());
    bmp.extend(32u16.to_le_bytes());
    bmp.extend([0; 24]);
    bmp.extend([255, 0, 0, 0, 255, 255, 255, 0]);
    bmp.extend([0, 0, 255, 0, 0, 255, 0, 0]);
    bmp
}

#[gpui_kit::test]
fn ctrl_v_stages_a_copied_png(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let png = rgb_png([6, 2, 9]);
    cx.update_window(handle, |_, window, cx| {
        let entry = clipboard_image(gpui_kit::ImageFormat::Png, png.clone());
        paste_into_composer(&view, vec![entry], window, cx);
        assert!(window.find("staged-att-0").visible());
        let staged = &view.read(cx).chat_state.pending_attachments;
        assert_eq!(staged.len(), 1);
        assert!(staged[0].is_image);
        assert_eq!(staged[0].path.extension().unwrap(), "png");
        assert_eq!(std::fs::read(&staged[0].path).unwrap(), png);
        let _ = std::fs::remove_file(&staged[0].path);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_v_stages_a_copied_windows_bitmap_as_an_opaque_png(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let entry = clipboard_image(gpui_kit::ImageFormat::Bmp, postbox_bmp());
        paste_into_composer(&view, vec![entry], window, cx);
        assert!(window.find("staged-att-0").visible());
        let staged = &view.read(cx).chat_state.pending_attachments;
        assert_eq!(staged.len(), 1);
        assert!(staged[0].is_image);
        assert_eq!(staged[0].path.extension().unwrap(), "png");

        let bytes = std::fs::read(&staged[0].path).unwrap();
        assert!(has_image_magic(&bytes));
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(info.color_type, png::ColorType::Rgb, "no alpha channel");
        assert_eq!(pixels, [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        let _ = std::fs::remove_file(&staged[0].path);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_v_pastes_text_when_the_clipboard_also_has_an_image(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let text = ClipboardItem::new_string("Q1 revenue".into());
        let mut entries = vec![clipboard_image(
            gpui_kit::ImageFormat::Png,
            rgb_png([1, 2, 3]),
        )];
        entries.extend(text.into_entries());
        paste_into_composer(&view, entries, window, cx);
        let view = view.read(cx);
        assert!(view.chat_state.pending_attachments.is_empty());
        assert_eq!(
            view.inputs.prompt_input.read(cx).value().as_ref(),
            "Q1 revenue"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_v_reports_an_image_it_cannot_read(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let entry = clipboard_image(gpui_kit::ImageFormat::Bmp, b"BM broken".to_vec());
        paste_into_composer(&view, vec![entry], window, cx);
        let view = view.read(cx);
        assert!(view.chat_state.pending_attachments.is_empty());
        let notice = view.notice.as_deref().unwrap_or_default();
        assert!(notice.starts_with("Could not paste image"), "{notice}");
    })
    .unwrap();
}
