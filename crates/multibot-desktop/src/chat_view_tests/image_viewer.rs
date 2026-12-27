use super::*;
use crate::chat_view::image_viewer::{image_viewer_bounds, suggested_download_filename};
use gpui_kit::{App, Bounds, Entity, ImageFormat, ScrollDelta, point};

const BOUNDS: ImageViewBounds = ImageViewBounds {
    fit: (800.0, 450.0),
    max_frame: (1000.0, 600.0),
};

#[test]
fn image_zoom_steps_clamp_between_fit_and_400_percent() {
    let mut zoom = ImageZoom::default();
    assert_eq!(zoom.percent_label(), "100%");
    zoom.apply(ImageZoomCommand::Out, BOUNDS);
    assert_eq!(zoom, ImageZoom::default());
    zoom.apply(ImageZoomCommand::In, BOUNDS);
    assert_eq!(zoom.scale, 1.25);
    assert_eq!(zoom.percent_label(), "125%");
    for _ in 0..20 {
        zoom.apply(ImageZoomCommand::In, BOUNDS);
    }
    assert_eq!(zoom.scale, IMAGE_ZOOM_MAX);
    assert_eq!(zoom.percent_label(), "400%");
    assert_eq!(zoom.image_size(BOUNDS), (3200.0, 1800.0));
    assert_eq!(zoom.frame_size(BOUNDS), (1000.0, 600.0));
    assert_eq!(zoom.max_pan(BOUNDS), (1100.0, 600.0));

    zoom.pan_to((5000.0, -5000.0), BOUNDS);
    assert_eq!(zoom.pan, (1100.0, -600.0));
    assert_eq!(zoom.image_offset(BOUNDS), (0.0, -1200.0));
    // Zooming out keeps the same image point centered, then clamps to the smaller image.
    zoom.apply(ImageZoomCommand::Out, BOUNDS);
    assert_eq!(zoom.scale, 3.75);
    assert_eq!(zoom.pan, (1000.0, -543.75));

    zoom.apply(ImageZoomCommand::Fit, BOUNDS);
    assert_eq!(zoom, ImageZoom::default());
    assert_eq!(zoom.frame_size(BOUNDS), (800.0, 450.0));
    assert_eq!(zoom.image_offset(BOUNDS), (0.0, 0.0));
}

#[test]
fn image_zoom_wheel_is_smooth_and_buttons_snap_to_quarter_steps() {
    let mut zoom = ImageZoom::default();
    zoom.zoom_by_wheel(3.0, BOUNDS);
    assert!((zoom.scale - IMAGE_ZOOM_WHEEL_BASE.powi(3)).abs() < 1e-4);
    assert!(zoom.scale > 1.0 && zoom.scale < 1.25);
    zoom.zoom_by_wheel(-3.0, BOUNDS);
    assert_eq!(zoom, ImageZoom::default());
    zoom.zoom_by_wheel(-10.0, BOUNDS);
    assert_eq!(zoom, ImageZoom::default());
    zoom.zoom_by_wheel(100.0, BOUNDS);
    assert_eq!(zoom.scale, IMAGE_ZOOM_MAX);

    zoom.set_scale(1.3, BOUNDS);
    zoom.apply(ImageZoomCommand::In, BOUNDS);
    assert_eq!(zoom.scale, 1.5);
    zoom.set_scale(1.3, BOUNDS);
    zoom.apply(ImageZoomCommand::Out, BOUNDS);
    assert_eq!(zoom.scale, 1.25);
    zoom.set_scale(1.2, BOUNDS);
    zoom.apply(ImageZoomCommand::Out, BOUNDS);
    assert_eq!(zoom, ImageZoom::default());
}

#[test]
fn image_zoom_toggle_pan_and_keys() {
    let mut zoom = ImageZoom::default();
    zoom.pan_to((40.0, 40.0), BOUNDS);
    assert_eq!(zoom.pan, (0.0, 0.0), "no pan at fit");
    zoom.apply(ImageZoomCommand::Toggle, BOUNDS);
    assert_eq!(zoom.scale, IMAGE_ZOOM_TOGGLE);
    assert_eq!(zoom.percent_label(), "200%");
    zoom.pan_to((-40.0, 20.0), BOUNDS);
    assert_eq!(zoom.pan, (-40.0, 20.0));
    zoom.apply(ImageZoomCommand::Toggle, BOUNDS);
    assert_eq!(zoom, ImageZoom::default());
    zoom.set_scale(1.5, BOUNDS);
    zoom.apply(ImageZoomCommand::Toggle, BOUNDS);
    assert_eq!(zoom, ImageZoom::default(), "any zoom toggles back to fit");

    // A small image that still fits its frame at 400% never pans.
    let small = ImageViewBounds {
        fit: (200.0, 100.0),
        max_frame: (1000.0, 600.0),
    };
    zoom.set_scale(IMAGE_ZOOM_MAX, small);
    assert_eq!(zoom.frame_size(small), (800.0, 400.0));
    zoom.pan_to((50.0, 50.0), small);
    assert_eq!(zoom.pan, (0.0, 0.0));

    for (key, command) in [
        ("+", Some(ImageZoomCommand::In)),
        ("=", Some(ImageZoomCommand::In)),
        ("-", Some(ImageZoomCommand::Out)),
        ("0", Some(ImageZoomCommand::Fit)),
        ("_", None),
        ("1", None),
        ("escape", None),
    ] {
        assert_eq!(ImageZoomCommand::from_key(key), command, "{key}");
    }
}

fn wide_png(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("multibot-zoom-{tag}-{}.png", now_unix_ms()));
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(1920u32.to_be_bytes());
    png.extend(1080u32.to_be_bytes());
    std::fs::write(&path, png).unwrap();
    path
}

fn show_image_message(view: &Entity<MultibotView>, path: &Path, cx: &mut App) {
    view.update(cx, |v, cx| {
        v.selection.selected_session = Some(SessionSummary {
            id: "viewer".into(),
            ..Default::default()
        });
        v.history.messages = vec![ChatMessage {
            id: "image".into(),
            role: MessageRole::Assistant,
            blocks: vec![MessageBlock::Image {
                url: None,
                local_path: Some(path.to_string_lossy().into()),
                alt: "Screenshot".into(),
            }],
            ..Default::default()
        }];
        cx.notify();
    });
}

fn viewer_zoom(view: &Entity<MultibotView>, cx: &App) -> Option<ImageZoom> {
    view.read(cx)
        .chat_state
        .image_viewer
        .as_ref()
        .map(|viewer| viewer.zoom)
}

fn open_zoomed_viewer(window: &mut Window, view: &Entity<MultibotView>, cx: &mut App) {
    window.click("chat-image-0-block-0", cx);
    window.render_frame(cx);
    assert_eq!(viewer_zoom(view, cx), Some(ImageZoom::default()));
    window.click("image-viewer-zoom-in", cx);
    window.render_frame(cx);
    assert_eq!(viewer_zoom(view, cx).unwrap().scale, 1.25);
}

fn assert_close(actual: Pixels, expected: f32, what: &str) {
    assert!(
        (f32::from(actual) - expected).abs() < 1.0,
        "{what}: {actual:?} != {expected}"
    );
}

fn assert_bounds_close(actual: Bounds<Pixels>, expected: Bounds<Pixels>) {
    assert_close(actual.left(), f32::from(expected.left()), "left");
    assert_close(actual.top(), f32::from(expected.top()), "top");
    assert_close(actual.size.width, f32::from(expected.size.width), "width");
    assert_close(actual.size.height, f32::from(expected.size.height), "height");
}

/// The zoomed image always covers its frame: no gap opens at any edge.
fn assert_image_covers_frame(image: Bounds<Pixels>, frame: Bounds<Pixels>) {
    assert!(f32::from(image.left() - frame.left()) <= 1.0);
    assert!(f32::from(image.top() - frame.top()) <= 1.0);
    assert!(f32::from(frame.right() - image.right()) <= 1.0);
    assert!(f32::from(frame.bottom() - image.bottom()) <= 1.0);
}

#[gpui_kit::test]
fn image_viewer_zooms_with_wheel_pills_double_click_and_keys(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = wide_png("controls");
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        let fit = window.find("image-viewer-content").bounds();
        assert_bounds_close(window.find("image-viewer-image").bounds(), fit);
        assert_eq!(window.find("image-viewer-zoom-reset").label(), Some("100%"));
        assert_eq!(window.find("image-viewer-zoom-out").disabled(), Some(true));
        assert_ne!(window.find("image-viewer-zoom-in").disabled(), Some(true));
        let close = window.find("image-viewer-close").bounds();
        let zoom_in = window.find("image-viewer-zoom-in").bounds();
        let zoom_out = window.find("image-viewer-zoom-out").bounds();
        let reset = window.find("image-viewer-zoom-reset").bounds();
        assert!(zoom_out.right() <= reset.left() && reset.right() <= zoom_in.left());
        assert!(zoom_in.right() <= close.left());
        assert_close(zoom_in.center().y, f32::from(close.center().y), "pill row");

        // Wheel up zooms in smoothly, wheel down returns to fit.
        window.scroll(
            "image-viewer-content",
            ScrollDelta::Lines(point(0.0, 3.0)),
            cx,
        );
        let scale = viewer_zoom(&view, cx).unwrap().scale;
        assert!((scale - IMAGE_ZOOM_WHEEL_BASE.powi(3)).abs() < 1e-4, "{scale}");
        let image = window.find("image-viewer-image").bounds();
        assert_close(image.size.width, f32::from(fit.size.width) * scale, "wheel width");
        assert_close(image.center().x, f32::from(fit.center().x), "zoom stays centered");
        window.scroll(
            "image-viewer-content",
            ScrollDelta::Pixels(point(px(0.0), px(-600.0))),
            cx,
        );
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));

        // Pills: + steps by 25%, the percentage pill returns to fit, - steps back down.
        window.click("image-viewer-zoom-in", cx);
        window.click("image-viewer-zoom-in", cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx).unwrap().scale, 1.5);
        assert_eq!(window.find("image-viewer-zoom-reset").label(), Some("150%"));
        assert_ne!(window.find("image-viewer-zoom-out").disabled(), Some(true));
        window.click("image-viewer-zoom-out", cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx).unwrap().scale, 1.25);
        window.click("image-viewer-zoom-reset", cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));
        assert_eq!(window.find("image-viewer-zoom-reset").label(), Some("100%"));
        for _ in 0..12 {
            window.click("image-viewer-zoom-in", cx);
        }
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx).unwrap().scale, IMAGE_ZOOM_MAX);
        assert_eq!(window.find("image-viewer-zoom-reset").label(), Some("400%"));
        assert_eq!(window.find("image-viewer-zoom-in").disabled(), Some(true));
        window.click("image-viewer-zoom-reset", cx);
        window.render_frame(cx);

        // Double-click toggles between fit and 200%.
        window.double_click("image-viewer-content", cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx).unwrap().scale, IMAGE_ZOOM_TOGGLE);
        let image = window.find("image-viewer-image").bounds();
        assert_close(image.size.width, f32::from(fit.size.width) * 2.0, "200% width");
        assert_close(image.center().y, f32::from(fit.center().y), "200% centered");
        assert!(window.find("image-viewer-modal").visible());
        window.double_click("image-viewer-content", cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));
        assert_bounds_close(window.find("image-viewer-image").bounds(), fit);

        // Keys reach the viewer and never type into the focused composer.
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);
        assert!(window.find("image-viewer-modal").visible());
        for (key, scale) in [("+", 1.25), ("=", 1.5), ("shift-=", 1.75), ("-", 1.5)] {
            window.press(key, cx);
            assert_eq!(viewer_zoom(&view, cx).unwrap().scale, scale, "{key}");
        }
        window.press("0", cx);
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        assert!(view.read(cx).chat_state.image_viewer.is_some());
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn image_viewer_drag_pans_within_image_bounds_without_closing(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = wide_png("pan");
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        let fit = window.find("image-viewer-content").bounds();

        // At fit there is nothing to pan.
        let center = fit.center();
        window.drag(center, center + point(px(40.0), px(30.0)), cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));
        assert_bounds_close(window.find("image-viewer-image").bounds(), fit);

        window.double_click("image-viewer-content", cx);
        window.render_frame(cx);
        let frame = window.find("image-viewer-content").bounds();
        let before = window.find("image-viewer-image").bounds();
        let bounds = image_viewer_bounds(&path, window.viewport_size());
        let max_pan = viewer_zoom(&view, cx).unwrap().max_pan(bounds);
        assert!(max_pan.0 > 40.0 && max_pan.1 > 30.0, "{max_pan:?}");

        let start = frame.center();
        window.drag(start, start + point(px(40.0), px(30.0)), cx);
        window.render_frame(cx);
        let zoom = viewer_zoom(&view, cx).unwrap();
        assert_eq!(zoom.scale, IMAGE_ZOOM_TOGGLE);
        assert!(
            (zoom.pan.0 - 40.0).abs() < 0.01 && (zoom.pan.1 - 30.0).abs() < 0.01,
            "{:?}",
            zoom.pan
        );
        let after = window.find("image-viewer-image").bounds();
        assert_close(after.left(), f32::from(before.left()) + 40.0, "pan x");
        assert_close(after.top(), f32::from(before.top()) + 30.0, "pan y");
        assert_close(after.size.width, f32::from(before.size.width), "pan keeps width");
        assert_image_covers_frame(after, frame);
        assert!(view.read(cx).chat_state.image_viewer.as_ref().unwrap().pan_drag.is_none());

        // Dragging far past the edge stops at the image bounds, and releasing over the
        // backdrop keeps the viewer open.
        let corner = point(px(2.0), px(2.0));
        let start = window.find("image-viewer-content").bounds().center();
        window.drag(start, corner, cx);
        window.render_frame(cx);
        let zoom = viewer_zoom(&view, cx).expect("a pan released on the backdrop keeps the viewer");
        assert_eq!(zoom.pan, (-max_pan.0, -max_pan.1));
        assert_image_covers_frame(window.find("image-viewer-image").bounds(), frame);

        // Back at fit, the pan offset is gone.
        window.press("0", cx);
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));
        assert_bounds_close(window.find("image-viewer-image").bounds(), fit);

        // A plain backdrop click after a pan still closes the viewer.
        window.double_click("image-viewer-content", cx);
        let start = window.find("image-viewer-content").bounds().center();
        window.drag(start, start + point(px(10.0), px(10.0)), cx);
        window.click_at("image-viewer-modal", point(px(8.0), px(8.0)), cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn image_viewer_dismissals_reset_zoom_and_pan(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = wide_png("dismiss");
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);

        open_zoomed_viewer(window, &view, cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
        assert!(window.try_find("image-viewer-modal").is_none());

        open_zoomed_viewer(window, &view, cx);
        window.click("image-viewer-close", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());

        open_zoomed_viewer(window, &view, cx);
        window.click_at("image-viewer-modal", point(px(8.0), px(8.0)), cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());

        assert!(window.try_find("image-viewer-modal").is_none());

        open_zoomed_viewer(window, &view, cx);
        view.update(cx, |v, cx| {
            v.select_session(
                SessionSummary {
                    id: "other".into(),
                    ..Default::default()
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
        assert!(window.try_find("image-viewer-modal").is_none());
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn uploaded_pdf_renders_clickable_card_without_raw_path_text(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let raw_path =
        "/home/valentin/.multibot/uploads/99d08fac-53b3-4a0a-8d42-e3c1f5c15e36/Invoice-CZY2KIUO-0006.pdf";
    let cached_pdf = uploaded_file_cache_path(raw_path, "Invoice-CZY2KIUO-0006.pdf");
    write_image_cache_atomically(&cached_pdf, b"%PDF-1.4\n%invoice\n").unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "uploaded-pdf".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "pdf-msg".into(),
                role: MessageRole::User,
                text: raw_path.into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);

        assert!(window.find("chat-file-0-0").visible());
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "PDF"), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.text() == "Invoice-CZY2KIUO-0006.pdf"),
            "{texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.text().contains(raw_path)),
            "raw VPS upload path should not render in bubble: {texts:?}"
        );
        assert_eq!(view.read(cx).history.messages[0].text, raw_path);

        window.click("chat-file-0-0", cx);
        window.render_frame(cx);
        assert!(window.find("image-viewer-modal").visible());
        assert!(window.find("gallery-file-preview").visible());
    })
    .unwrap();

    let _ = std::fs::remove_file(cached_pdf);
}

fn assert_gallery_counter(window: &Window, expected: &str) {
    let counter = window.find("gallery-counter");
    assert!(counter.visible());
    let texts = gpui_kit::base::test_support::texts(window);
    assert!(
        texts
            .iter()
            .any(|t| t.visible() && t.path().starts_with(counter.path()) && t.text() == expected),
        "expected gallery counter {expected:?}, got: {texts:?}"
    );
}

fn small_png(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("multibot-gallery-{tag}-{}.png", now_unix_ms()));
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(160u32.to_be_bytes());
    png.extend(90u32.to_be_bytes());
    std::fs::write(&path, png).unwrap();
    path
}

#[gpui_kit::test]
fn chat_gallery_navigates_across_images_and_files_with_keys_and_buttons(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let img1 = small_png("gallery-1");
    let img2 = small_png("gallery-2");
    let sess = format!("gallery-{}-{}", std::process::id(), now_unix_ms());
    let txt_remote = format!("/home/valentin/.multibot/uploads/{sess}/notes.txt");
    let pdf_remote = format!("/home/valentin/.multibot/uploads/{sess}/Invoice-CZY2KIUO-0006.pdf");
    let cached_txt = uploaded_file_cache_path(&txt_remote, "notes.txt");
    let cached_pdf = uploaded_file_cache_path(&pdf_remote, "Invoice-CZY2KIUO-0006.pdf");
    let txt_body = "Line one\nLine two\nTotal: 42";
    write_image_cache_atomically(&cached_txt, txt_body.as_bytes()).unwrap();
    write_image_cache_atomically(&cached_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: sess.clone(),
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![MessageBlock::Image {
                        url: None,
                        local_path: Some(img1.to_string_lossy().into()),
                        alt: "Shot 1".into(),
                    }],
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![MessageBlock::Image {
                        url: None,
                        local_path: Some(img2.to_string_lossy().into()),
                        alt: "Shot 2".into(),
                    }],
                    ..Default::default()
                },
                ChatMessage {
                    id: "m2".into(),
                    role: MessageRole::User,
                    text: txt_remote.clone(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m3".into(),
                    role: MessageRole::User,
                    text: pdf_remote.clone(),
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "1 / 4");
        assert_eq!(window.find("gallery-prev").disabled(), Some(true));
        assert_ne!(window.find("gallery-next").disabled(), Some(true));

        window.click("image-viewer-zoom-in", cx);
        window.render_frame(cx);
        assert_eq!(viewer_zoom(&view, cx).unwrap().scale, 1.25);

        // Right key moves to item 2 and resets zoom.
        window.press("right", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "2 / 4");
        assert_eq!(viewer_zoom(&view, cx), Some(ImageZoom::default()));

        // Next button moves to item 3 (cached text file with inline preview).
        window.click("gallery-next", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "3 / 4");
        assert!(window.find("gallery-file-preview").visible());
        assert!(window.find("gallery-text-preview").visible());
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == txt_body), "{texts:?}");

        // Right key moves to item 4 (cached PDF document card).
        window.press("right", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "4 / 4");
        assert_eq!(window.find("gallery-next").disabled(), Some(true));
        assert!(window.find("gallery-file-preview").visible());
        assert!(window.try_find("gallery-text-preview").is_none());

        let _ = crate::external_url::take_opened_files();
        window.click("gallery-open-file-primary", cx);
        assert_eq!(
            crate::external_url::take_opened_files(),
            vec![cached_pdf.clone()]
        );

        // Navigate back using Left key and Prev button.
        window.press("left", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "3 / 4");
        window.click("gallery-prev", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "2 / 4");
        window.press("left", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "1 / 4");
    })
    .unwrap();

    let _ = std::fs::remove_file(img1);
    let _ = std::fs::remove_file(img2);
    let _ = std::fs::remove_file(cached_txt);
    let _ = std::fs::remove_file(cached_pdf);
}

fn memo_image_path(view: &Entity<MultibotView>, key: &str, cx: &App) -> Option<Option<PathBuf>> {
    view.read(cx)
        .chat_state
        .cached_image_paths
        .borrow()
        .get(key)
        .cloned()
}

#[gpui_kit::test]
fn attachment_paths_are_checked_once_per_history_change(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = std::env::temp_dir().join(format!("multibot-late-image-{}.png", now_unix_ms()));
    let _ = std::fs::remove_file(&path);
    let key = path.to_string_lossy().to_string();
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);
        assert_eq!(memo_image_path(&view, &key, cx), Some(None));
        let sig = view.read(cx).chat_state.attachment_history_sig;
        assert!(sig.is_some());

        // The file appears, but redraws of an unchanged transcript never stat it again.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1920u32.to_be_bytes());
        png.extend(1080u32.to_be_bytes());
        std::fs::write(&path, png).unwrap();
        for _ in 0..3 {
            view.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
        }
        assert_eq!(memo_image_path(&view, &key, cx), Some(None));
        assert_eq!(view.read(cx).chat_state.attachment_history_sig, sig);

        // A transcript change re-checks misses on the very next frame.
        view.update(cx, |v, cx| {
            v.history.messages.push(ChatMessage {
                id: "next".into(),
                role: MessageRole::Assistant,
                text: "done".into(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert_ne!(view.read(cx).chat_state.attachment_history_sig, sig);
        assert_eq!(
            memo_image_path(&view, &key, cx),
            Some(Some(PathBuf::from(&key)))
        );
        let card = window.find("chat-image-0-block-0").bounds();
        assert_eq!(
            (f32::from(card.size.width), f32::from(card.size.height)),
            (320.0, 180.0)
        );
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn gallery_file_preview_and_size_are_read_once_not_every_frame(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = format!("preview-{}-{}", std::process::id(), now_unix_ms());
    let raw_path = format!("/home/valentin/.multibot/uploads/{sess}/notes.txt");
    let cached_txt = uploaded_file_cache_path(&raw_path, "notes.txt");
    let body = "First line\nSecond line";
    write_image_cache_atomically(&cached_txt, body.as_bytes()).unwrap();
    let size_label = format_file_size(body.len() as u64);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: sess.clone(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "txt-msg".into(),
                role: MessageRole::User,
                text: raw_path.clone(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == size_label), "{texts:?}");

        window.click("chat-file-0-0", cx);
        window.render_frame(cx);
        assert!(window.find("gallery-text-preview").visible());
        assert_eq!(
            view.read(cx)
                .chat_state
                .image_viewer
                .as_ref()
                .map(|viewer| viewer.file_info.clone()),
            Some(GalleryFileInfo {
                size_bytes: Some(body.len() as u64),
                text_preview: Some(body.into()),
            })
        );

        // With the file gone, open-modal and chat frames still draw from memory.
        std::fs::remove_file(&cached_txt).unwrap();
        for _ in 0..3 {
            view.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
        }
        assert!(window.find("gallery-text-preview").visible());
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == body), "{texts:?}");
        assert!(
            view.read(cx)
                .chat_state
                .cached_uploaded_files
                .borrow()
                .get(&raw_path)
                .is_some_and(|file| file
                    .as_ref()
                    .is_some_and(|f| f.size_bytes == body.len() as u64))
        );
    })
    .unwrap();
}

fn test_png_bytes(label: &str) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(160u32.to_be_bytes());
    png.extend(90u32.to_be_bytes());
    png.extend(label.as_bytes());
    png
}

#[test]
fn suggested_download_filename_prefers_remote_url_and_sanitized_names() {
    let screencast = GalleryItem::Image {
        key: "https://screencast2.com/5cdrw.png".into(),
        local_path: None,
        remote_file: None,
        url: Some("https://screencast2.com/5cdrw.png".into()),
        alt: String::new(),
    };
    assert_eq!(suggested_download_filename(&screencast), "5cdrw.png");

    let with_query = GalleryItem::Image {
        key: "https://cdn.example.com/a/shot.webp?v=2#hash".into(),
        local_path: None,
        remote_file: None,
        url: Some("https://cdn.example.com/a/shot.webp?v=2#hash".into()),
        alt: String::new(),
    };
    assert_eq!(suggested_download_filename(&with_query), "shot.webp");

    let with_fragment_before_query = GalleryItem::Image {
        key: "https://cdn.example.com/a/shot.jpg#hash?ignored=1".into(),
        local_path: None,
        remote_file: None,
        url: Some("https://cdn.example.com/a/shot.jpg#hash?ignored=1".into()),
        alt: String::new(),
    };
    assert_eq!(
        suggested_download_filename(&with_fragment_before_query),
        "shot.jpg"
    );

    let uploaded_image = GalleryItem::Image {
        key: "/home/valentin/.multibot/uploads/sess/uploaded.jpg".into(),
        local_path: Some(PathBuf::from("/tmp/cache/hash.jpg")),
        remote_file: Some(UploadedRemoteFile {
            raw_path: "/home/valentin/.multibot/uploads/sess/uploaded.jpg".into(),
            session_dir: "sess".into(),
            file_name: "uploaded.jpg".into(),
            is_image: true,
        }),
        url: Some("https://screencast2.com/ignored.png".into()),
        alt: "ignored".into(),
    };
    assert_eq!(suggested_download_filename(&uploaded_image), "uploaded.jpg");

    let file = GalleryItem::File {
        key: "/home/valentin/.multibot/uploads/sess/Invoice-123.pdf".into(),
        remote_file: None,
        file_name: "Invoice-123.pdf".into(),
        local_path: None,
        extension: "PDF".into(),
    };
    assert_eq!(suggested_download_filename(&file), "Invoice-123.pdf");

    let alt_named = GalleryItem::Image {
        key: "alt".into(),
        local_path: Some(PathBuf::from("/tmp/cache/hash.png")),
        remote_file: None,
        url: None,
        alt: "My screenshot.PNG".into(),
    };
    assert_eq!(suggested_download_filename(&alt_named), "My screenshot.PNG");

    let fallback_webp = GalleryItem::Image {
        key: "https://screencast2.com/".into(),
        local_path: Some(PathBuf::from("/tmp/cache/hash.webp")),
        remote_file: None,
        url: Some("https://screencast2.com/".into()),
        alt: "Screenshot".into(),
    };
    assert_eq!(suggested_download_filename(&fallback_webp), "image.webp");

    let fallback_png = GalleryItem::Image {
        key: "fallback".into(),
        local_path: None,
        remote_file: None,
        url: None,
        alt: String::new(),
    };
    assert_eq!(suggested_download_filename(&fallback_png), "image.png");
}

#[test]
fn suggested_download_filename_strips_forbidden_characters_and_bounds_length() {
    let weird_file = GalleryItem::Image {
        key: "weird".into(),
        local_path: Some(PathBuf::from("/tmp/cache/hash.png")),
        remote_file: Some(UploadedRemoteFile {
            raw_path: "/home/valentin/.multibot/uploads/sess/weird.png".into(),
            session_dir: "sess".into(),
            file_name: " ..bad<>:\"|?*name\0... ".into(),
            is_image: true,
        }),
        url: None,
        alt: String::new(),
    };
    let sanitized = suggested_download_filename(&weird_file);
    assert!(sanitized.starts_with("bad"), "{sanitized:?}");
    assert!(!sanitized.contains('\0'), "{sanitized:?}");
    assert_eq!(
        sanitized.matches('_').count(),
        8,
        "seven forbidden chars plus NUL: {sanitized:?}"
    );
    assert!(!sanitized.starts_with('.'), "{sanitized:?}");
    assert!(!sanitized.starts_with(' '), "{sanitized:?}");
    assert!(!sanitized.ends_with('.'), "{sanitized:?}");
    assert!(!sanitized.ends_with(' '), "{sanitized:?}");

    let dotted_fallback = GalleryItem::File {
        key: "dotted".into(),
        remote_file: None,
        file_name: "...".into(),
        local_path: None,
        extension: "FILE".into(),
    };
    assert_eq!(suggested_download_filename(&dotted_fallback), "attachment");

    let dotted_image_fallback = GalleryItem::Image {
        key: "dotted-image".into(),
        local_path: Some(PathBuf::from("/tmp/cache/hash.png")),
        remote_file: None,
        url: None,
        alt: "  .  ".into(),
    };
    assert_eq!(suggested_download_filename(&dotted_image_fallback), "image.png");

    let path_file = GalleryItem::File {
        key: "/home/valentin/projects/report.pdf".into(),
        remote_file: None,
        file_name: "/home/valentin/projects/report.pdf".into(),
        local_path: None,
        extension: "PDF".into(),
    };
    assert_eq!(suggested_download_filename(&path_file), "report.pdf");

    let long_file = GalleryItem::File {
        key: "long".into(),
        remote_file: None,
        file_name: format!("{}.png", "a".repeat(300)),
        local_path: None,
        extension: "PNG".into(),
    };
    let capped = suggested_download_filename(&long_file);
    assert_eq!(capped.chars().count(), 120, "{capped:?}");
    assert!(capped.ends_with(".png"), "{capped:?}");
}

#[gpui_kit::test]
fn image_viewer_download_saves_embedded_image_to_chosen_path(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let url = "https://screencast2.com/5cdrw.png";
    let cached = image_cache_path(url, image_ext_from_url(url));
    let bytes = test_png_bytes("mbru-510-image");
    write_image_cache_atomically(&cached, &bytes).unwrap();
    let dest = std::env::temp_dir().join(format!(
        "multibot-download-image-{}-{}.png",
        std::process::id(),
        now_unix_ms()
    ));
    let _ = std::fs::remove_file(&dest);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "viewer-download".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "image".into(),
                role: MessageRole::Assistant,
                blocks: vec![MessageBlock::Image {
                    url: Some(url.into()),
                    local_path: None,
                    alt: "5cdrw.png".into(),
                }],
                ..Default::default()
            }];
            v.notice = None;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        assert!(window.find("image-viewer-download").visible());
        window.click("image-viewer-download", cx);
    })
    .unwrap();

    let expected_dir = multibot_core::settings::MultibotSettings::default_download_dir();
    cx.simulate_new_path_selection(|directory| {
        assert_eq!(directory, expected_dir.as_path());
        Some(dest.clone())
    });
    cx.run_until_parked();

    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    let notice = cx.update(|cx| view.read(cx).notice.clone());
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.starts_with("Saved ") && n.contains("multibot-download-image-")),
        "{notice:?}"
    );

    let _ = std::fs::remove_file(cached);
    let _ = std::fs::remove_file(dest);
}

#[gpui_kit::test]
fn gallery_download_saves_cached_pdf_to_chosen_path(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = format!("download-pdf-{}-{}", std::process::id(), now_unix_ms());
    let raw_path = format!("/home/valentin/.multibot/uploads/{sess}/Invoice-CZY2KIUO-0006.pdf");
    let cached_pdf = uploaded_file_cache_path(&raw_path, "Invoice-CZY2KIUO-0006.pdf");
    let bytes = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n".to_vec();
    write_image_cache_atomically(&cached_pdf, &bytes).unwrap();
    let dest = std::env::temp_dir().join(format!(
        "multibot-download-pdf-{}-{}.pdf",
        std::process::id(),
        now_unix_ms()
    ));
    let _ = std::fs::remove_file(&dest);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: sess.clone(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "pdf-download".into(),
                role: MessageRole::User,
                text: raw_path.clone(),
                ..Default::default()
            }];
            v.notice = None;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("chat-file-0-0", cx);
        window.render_frame(cx);
        assert!(window.find("gallery-download-file").visible());
        assert_ne!(window.find("gallery-download-file").disabled(), Some(true));
        window.click("gallery-download-file", cx);
    })
    .unwrap();

    let expected_dir = multibot_core::settings::MultibotSettings::default_download_dir();
    cx.simulate_new_path_selection(|directory| {
        assert_eq!(directory, expected_dir.as_path());
        Some(dest.clone())
    });
    cx.run_until_parked();

    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    let notice = cx.update(|cx| view.read(cx).notice.clone());
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.starts_with("Saved ") && n.contains("multibot-download-pdf-")),
        "{notice:?}"
    );

    let _ = std::fs::remove_file(cached_pdf);
    let _ = std::fs::remove_file(dest);
}

#[gpui_kit::test]
fn right_click_embedded_image_shows_download_and_saves_file(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let url = "https://screencast2.com/5cdrw.png";
    let cached = image_cache_path(url, image_ext_from_url(url));
    let bytes = test_png_bytes("mbru-511-right-click");
    write_image_cache_atomically(&cached, &bytes).unwrap();
    let dest = std::env::temp_dir().join(format!(
        "multibot-right-click-download-{}-{}.png",
        std::process::id(),
        now_unix_ms()
    ));
    let _ = std::fs::remove_file(&dest);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "right-click-download".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "image-with-text".into(),
                role: MessageRole::Assistant,
                text: format!("See {url}"),
                ..Default::default()
            }];
            v.chat_state
                .image_fetch_state
                .insert(url.into(), ImageFetchState::Cached);
            v.notice = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("chat-image-0-url-0").visible());

        // Right-clicking the message text opens the menu without Download image.
        window.click_with_options(
            "msg-bubble-0",
            gpui_kit::test::ClickOptions::new()
                .with_offset(gpui_kit::point(px(24.0), px(20.0)))
                .with_button(MouseButton::Right),
            cx,
        );
        assert!(window.find("message-context-menu").visible());
        assert!(window.try_find("message-action-download-image").is_none());
        assert!(view.read(cx).chat_state.context_menu_download.is_none());
        window.press("escape", cx);
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        assert!(window.try_find("message-context-menu").is_none());

        // Right-clicking the image shows Download image and never opens the gallery.
        window.right_click("chat-image-0-url-0", cx);
        assert!(window.find("message-context-menu").visible());
        assert!(window.find("message-action-download-image").visible());
        let menu = window.find("message-context-menu").bounds();
        let panel = view.read(cx).chat_state.panel_bounds;
        assert!(panel.contains(&menu.origin));
        assert!(menu.right() <= panel.right());
        assert!(menu.bottom() <= panel.bottom());
        assert!(view.read(cx).chat_state.image_viewer.is_none());
        window.click("message-action-download-image", cx);
        assert!(!view.read(cx).chat_state.message_action_menu_open);
    })
    .unwrap();

    let expected_dir = multibot_core::settings::MultibotSettings::default_download_dir();
    cx.simulate_new_path_selection(|directory| {
        assert_eq!(directory, expected_dir.as_path());
        Some(dest.clone())
    });
    cx.run_until_parked();

    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    let notice = cx.update(|cx| view.read(cx).notice.clone());
    assert!(
        notice.as_deref().is_some_and(|n| n.starts_with("Saved ")
            && n.contains("multibot-right-click-download-")),
        "{notice:?}"
    );

    let _ = std::fs::remove_file(cached);
    let _ = std::fs::remove_file(dest);
}

#[gpui_kit::test]
fn uploads_repeated_as_image_blocks_render_once_beside_other_images(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = format!("dedupe-{}-{}", std::process::id(), now_unix_ms());
    let tilde_a = format!("~/.multibot/uploads/{sess}/a.png");
    let home_a = format!("/home/valentin/.multibot/uploads/{sess}/a.png");
    let home_b = format!("/home/valentin/.multibot/uploads/{sess}/b.png");
    let url = format!("https://example.com/{sess}.png");
    let other = small_png("dedupe-other");
    let cached = [
        uploaded_file_cache_path(&tilde_a, "a.png"),
        uploaded_file_cache_path(&home_b, "b.png"),
        image_cache_path(&url, image_ext_from_url(&url)),
    ];
    for path in &cached {
        write_image_cache_atomically(path, &test_png_bytes("dedupe")).unwrap();
    }
    let image_block = |url: Option<&str>, local_path: Option<&str>| MessageBlock::Image {
        url: url.map(str::to_string),
        local_path: local_path.map(str::to_string),
        alt: String::new(),
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: sess.clone(),
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "mixed".into(),
                    role: MessageRole::User,
                    blocks: vec![
                        MessageBlock::Text {
                            text: format!("Compare {tilde_a} with {home_a} please"),
                        },
                        image_block(None, Some(&home_a)),
                        image_block(None, other.to_str()),
                        image_block(Some(&url), None),
                    ],
                    ..Default::default()
                },
                ChatMessage {
                    id: "exact".into(),
                    role: MessageRole::User,
                    blocks: vec![
                        MessageBlock::Text {
                            text: home_b.clone(),
                        },
                        image_block(None, Some(&home_b)),
                    ],
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        for shown in [
            "chat-image-0-upload-0",
            "chat-image-0-block-2",
            "chat-image-0-block-3",
            "chat-image-1-upload-0",
        ] {
            assert!(window.try_find(shown).is_some(), "{shown} is missing");
        }
        for hidden in [
            "chat-image-0-block-1",
            "chat-image-0-upload-1",
            "chat-image-1-block-1",
            "chat-image-1-upload-1",
        ] {
            assert!(window.try_find(hidden).is_none(), "{hidden} is a duplicate");
        }
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(
            !texts.iter().any(|t| t.text().contains(".multibot/uploads")),
            "{texts:?}"
        );
        assert_eq!(view.read(cx).collect_chat_gallery_items().len(), 4);
    })
    .unwrap();

    let _ = std::fs::remove_file(other);
    for path in cached {
        let _ = std::fs::remove_file(path);
    }
}

#[gpui_kit::test]
fn gallery_keeps_the_real_upload_and_opens_it_from_any_spelling(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = format!("spelling-{}-{}", std::process::id(), now_unix_ms());
    let tilde = format!("~/.multibot/uploads/{sess}/a.png");
    let home = format!("/home/valentin/.multibot/uploads/{sess}/a.png");
    let other = small_png("spelling-other");
    // Only the last spelling has a local copy; the gallery must still find it.
    let cached = uploaded_file_cache_path(&home, "a.png");
    write_image_cache_atomically(&cached, &test_png_bytes("spelling")).unwrap();
    let image_message = |id: &str, path: &str| ChatMessage {
        id: id.into(),
        role: MessageRole::Assistant,
        blocks: vec![MessageBlock::Image {
            url: None,
            local_path: Some(path.into()),
            alt: "Shot".into(),
        }],
        ..Default::default()
    };
    let upload_message = |id: &str, path: &str| ChatMessage {
        id: id.into(),
        role: MessageRole::User,
        text: path.into(),
        ..Default::default()
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: sess.clone(),
                ..Default::default()
            });
            v.history.messages = vec![
                image_message("bare-block", &home),
                upload_message("tilde", &tilde),
                image_message("other", &other.to_string_lossy()),
                upload_message("home", &home),
            ];
            cx.notify();
        });
        window.render_frame(cx);

        let items = view.read(cx).collect_chat_gallery_items();
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(
            items[0].remote_file().map(|file| file.raw_path.as_str()),
            Some(tilde.as_str())
        );
        assert_eq!(items[0].local_path(), Some(&cached));
        assert_eq!(items[1].local_path(), Some(&other));

        window.click("chat-image-3-upload-0", cx);
        window.render_frame(cx);
        assert_gallery_counter(window, "1 / 2");
    })
    .unwrap();

    let _ = std::fs::remove_file(other);
    let _ = std::fs::remove_file(cached);
}

#[test]
fn finished_upload_fetch_updates_the_gallery_item_for_any_spelling() {
    let tilde = "~/.multibot/uploads/s1/a.png";
    let mut viewer = ImageViewerState::from_gallery(
        vec![GalleryItem::Image {
            key: tilde.into(),
            local_path: None,
            remote_file: extract_uploaded_file_paths(tilde).pop(),
            url: None,
            alt: "a.png".into(),
        }],
        0,
    );
    let copy = PathBuf::from("/tmp/cache/hash.png");
    viewer.update_item_local_path("/home/valentin/.multibot/uploads/s2/a.png", copy.clone());
    assert_eq!(viewer.local_path, None);
    viewer.update_item_local_path("/home/valentin/.multibot/uploads/s1/a.png", copy.clone());
    assert_eq!(viewer.local_path, Some(copy));
}

#[test]
fn image_format_comes_from_bytes_then_extension() {
    let webp = b"RIFF\x10\0\0\0WEBPVP8 ";
    let cases: &[(&[u8], &str, Option<ImageFormat>)] = &[
        (b"\x89PNG\r\n\x1a\n", "a.png", Some(ImageFormat::Png)),
        (b"\xff\xd8\xff\xe0", "a.jpg", Some(ImageFormat::Jpeg)),
        (b"GIF87a", "a.gif", Some(ImageFormat::Gif)),
        (b"GIF89a", "a.gif", Some(ImageFormat::Gif)),
        (webp, "a.webp", Some(ImageFormat::Webp)),
        (b"BM\x36\0\0\0", "a.bmp", Some(ImageFormat::Bmp)),
        // The bytes win over a wrong or missing extension.
        (b"\xff\xd8\xff\xe0", "a.png", Some(ImageFormat::Jpeg)),
        (webp, "download", Some(ImageFormat::Webp)),
        // Without a known signature the extension decides.
        (b"<svg/>", "a.svg", Some(ImageFormat::Svg)),
        (b"????", "a.PNG", Some(ImageFormat::Png)),
        (b"????", "a.jpeg", Some(ImageFormat::Jpeg)),
        (b"????", "a.gif", Some(ImageFormat::Gif)),
        (b"????", "a.webp", Some(ImageFormat::Webp)),
        (b"????", "a.bmp", Some(ImageFormat::Bmp)),
        (b"RIFF\x10\0\0\0WAVE", "a.wav", None),
        (b"????", "a.txt", None),
        (b"", "download", None),
    ];
    for &(bytes, name, expected) in cases {
        assert_eq!(
            detect_image_format(bytes, Path::new(name)),
            expected,
            "{name}: {bytes:?}"
        );
    }
}

fn viewer_menu_open(window: &Window) -> bool {
    window.try_find("image-viewer-context-menu").is_some()
}

fn assert_clipboard_png(cx: &App, bytes: &[u8]) {
    let item = cx.read_from_clipboard().expect("clipboard holds the image");
    assert_eq!(
        item.entries,
        vec![ClipboardEntry::Image(gpui_kit::Image::from_bytes(
            ImageFormat::Png,
            bytes.to_vec()
        ))]
    );
}

#[gpui_kit::test]
fn image_viewer_right_click_copies_image_and_keeps_viewer_open(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = wide_png("copy-menu");
    let bytes = std::fs::read(&path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        assert!(!viewer_menu_open(window));

        window.right_click("image-viewer-content", cx);
        window.render_frame(cx);
        assert!(window.find("image-viewer-context-menu").visible());
        assert!(window.find("image-viewer-context-copy").visible());
        let menu = window.find("image-viewer-context-menu").bounds();
        let center = window.find("image-viewer-content").bounds().center();
        assert_close(menu.left(), f32::from(center.x), "menu opens at the pointer x");
        assert_close(menu.top(), f32::from(center.y), "menu opens at the pointer y");

        window.click("image-viewer-context-copy", cx);
        window.render_frame(cx);
        assert_clipboard_png(cx, &bytes);
        assert!(!viewer_menu_open(window));
        assert!(window.find("image-viewer-modal").visible());
        assert_eq!(view.read(cx).notice.as_deref(), Some("Copied image."));
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn image_viewer_menu_dismisses_before_the_viewer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = wide_png("copy-dismiss");
    let backdrop = point(px(8.0), px(8.0));
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);

        // A right-click on the backdrop opens nothing and closes an open menu.
        let right_click_backdrop = |window: &mut Window, cx: &mut App| {
            window.click_with_options(
                "image-viewer-modal",
                gpui_kit::test::ClickOptions::new()
                    .with_offset(backdrop)
                    .with_button(MouseButton::Right),
                cx,
            );
            window.render_frame(cx);
        };
        right_click_backdrop(window, cx);
        assert!(!viewer_menu_open(window));
        window.right_click("image-viewer-content", cx);
        window.render_frame(cx);
        assert!(viewer_menu_open(window));
        right_click_backdrop(window, cx);
        assert!(!viewer_menu_open(window));
        assert!(window.find("image-viewer-modal").visible());

        // Zooming closes the menu.
        window.right_click("image-viewer-content", cx);
        window.press("+", cx);
        window.render_frame(cx);
        assert!(!viewer_menu_open(window));
        window.press("0", cx);

        // The first left click outside closes only the menu, the next one the viewer.
        window.right_click("image-viewer-content", cx);
        window.render_frame(cx);
        assert!(viewer_menu_open(window));
        window.click_at("image-viewer-modal", backdrop, cx);
        window.render_frame(cx);
        assert!(!viewer_menu_open(window));
        assert!(window.find("image-viewer-modal").visible());
        window.click_at("image-viewer-modal", backdrop, cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());

        // Escape peels the same two layers.
        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        window.right_click("image-viewer-content", cx);
        window.render_frame(cx);
        assert!(viewer_menu_open(window));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!viewer_menu_open(window));
        assert!(window.find("image-viewer-modal").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.image_viewer.is_none());
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn image_viewer_ctrl_c_copies_image_over_selected_composer_text(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = wide_png("copy-key");
    let bytes = std::fs::read(&path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        show_image_message(&view, &path, cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("draft text", window, cx);
                input.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.press("ctrl-c", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
            Some("draft text")
        );

        window.click("chat-image-0-block-0", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);
        window.press("ctrl-c", cx);
        assert_clipboard_png(cx, &bytes);
        assert_eq!(view.read(cx).notice.as_deref(), Some("Copied image."));
        assert!(window.find("image-viewer-modal").visible());

        // An unreadable file reports the problem and leaves the clipboard alone.
        std::fs::remove_file(&path).unwrap();
        window.press("ctrl-c", cx);
        assert_clipboard_png(cx, &bytes);
        let notice = view.read(cx).notice.clone().unwrap_or_default();
        assert!(notice.starts_with("Could not copy image: "), "{notice:?}");
    })
    .unwrap();
}
