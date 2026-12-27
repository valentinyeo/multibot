use super::*;
use gpui_kit::base::TestTextExt;
use gpui_kit::{ClickEvent, MouseMoveEvent, ScrollEvent};

/// Fit size for the viewer, which leaves a 7.5% margin around the image on every side.
pub(crate) fn image_viewer_bounds(
    path: &Path,
    viewport: gpui_kit::Size<Pixels>,
) -> ImageViewBounds {
    let max_w = f32::from(viewport.width) * 0.85;
    let max_h = f32::from(viewport.height) * 0.85;
    let fit = read_image_dimensions(path)
        .map(|(w, h)| fit_image_size(w, h, max_w, max_h))
        .unwrap_or((max_w.min(320.0), max_h.min(180.0)));
    ImageViewBounds {
        fit,
        max_frame: (max_w, max_h),
    }
}

/// Pixels per wheel line when a touchpad reports pixel deltas.
const IMAGE_WHEEL_LINE_PX: f32 = 20.0;
/// Pointer travel before a press on the image counts as a pan instead of a click.
const IMAGE_PAN_SLOP_PX: f32 = 3.0;
/// Size of the right-click menu, used to keep it inside the window.
const IMAGE_MENU_SIZE_PX: (f32, f32) = (180.0, 48.0);

fn image_for_clipboard(path: &Path) -> anyhow::Result<gpui_kit::Image> {
    let bytes = std::fs::read(path)?;
    let format = detect_image_format(&bytes, path)
        .ok_or_else(|| anyhow::anyhow!("unsupported image type"))?;
    Ok(gpui_kit::Image::from_bytes(format, bytes))
}

/// Replaces characters Windows forbids in file names and caps the length while keeping
/// a short extension when one is present.
fn sanitize_download_filename(raw: &str, fallback: &str) -> String {
    const MAX_FILENAME_CHARS: usize = 120;
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control()
                || matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return fallback.to_string();
    }
    if trimmed.chars().count() <= MAX_FILENAME_CHARS {
        return trimmed.to_string();
    }

    let keep_ext = trimmed
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.chars().count() <= 16)
        .map(|(_, ext)| format!(".{ext}"));
    let ext_chars = keep_ext.as_ref().map_or(0, |ext| ext.chars().count());
    let stem_limit = MAX_FILENAME_CHARS.saturating_sub(ext_chars).max(1);
    let stem: String = trimmed.chars().take(stem_limit).collect();
    let stem = stem.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    let capped = match keep_ext {
        Some(ext) if !stem.is_empty() => format!("{stem}{ext}"),
        _ => trimmed.chars().take(MAX_FILENAME_CHARS).collect(),
    };
    let capped = capped.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    if capped.is_empty() {
        fallback.to_string()
    } else {
        capped.to_string()
    }
}

/// File name proposed in the Save As dialog for a gallery attachment.
pub(crate) fn suggested_download_filename(item: &GalleryItem) -> String {
    match item {
        GalleryItem::File { file_name, .. } => {
            sanitize_download_filename(extract_basename(file_name), "attachment")
        }
        GalleryItem::Image {
            remote_file,
            url,
            local_path,
            alt,
            ..
        } => {
            let ext = local_path
                .as_ref()
                .and_then(|path| path.extension())
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
                .filter(|ext| {
                    !ext.is_empty()
                        && ext.len() <= 10
                        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                })
                .unwrap_or_else(|| "png".to_string());
            let fallback = format!("image.{ext}");

            let candidate = remote_file
                .as_ref()
                .map(|file| file.file_name.trim())
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    url.as_deref().and_then(|url| {
                        let without_fragment = url.split('#').next().unwrap_or(url);
                        let without_query = without_fragment
                            .split('?')
                            .next()
                            .unwrap_or(without_fragment);
                        let base = extract_basename(without_query).trim();
                        (!base.is_empty()).then(|| base.to_string())
                    })
                })
                .or_else(|| {
                    let alt = alt.trim();
                    (!alt.is_empty() && is_supported_image_ext(alt))
                        .then(|| extract_basename(alt).trim().to_string())
                });

            match candidate {
                Some(name) => sanitize_download_filename(&name, &fallback),
                None => fallback,
            }
        }
    }
}

impl MultibotView {
    /// Applies a zoom change to an open image; false when no image is shown.
    fn update_image_zoom(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut ImageZoom, ImageViewBounds),
    ) -> bool {
        let viewport = window.viewport_size();
        let Some(viewer) = self.chat_state.image_viewer.as_mut() else {
            return false;
        };
        if !viewer.current_item().is_some_and(GalleryItem::is_image) {
            return false;
        }
        let Some(path) = viewer.local_path.as_ref() else {
            return false;
        };
        let bounds = image_viewer_bounds(path, viewport);
        update(&mut viewer.zoom, bounds);
        viewer.context_menu_position = None;
        cx.notify();
        true
    }

    /// Closes the viewer's right-click menu; false when it was not open.
    pub(crate) fn dismiss_image_viewer_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let dismissed = self
            .chat_state
            .image_viewer
            .as_mut()
            .is_some_and(|viewer| viewer.context_menu_position.take().is_some());
        if dismissed {
            cx.notify();
        }
        dismissed
    }

    /// Copies the open image to the clipboard; false when no loaded image is shown.
    pub(crate) fn copy_viewer_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(viewer) = self.chat_state.image_viewer.as_mut() else {
            return false;
        };
        if !viewer.current_item().is_some_and(GalleryItem::is_image) {
            return false;
        }
        let Some(path) = viewer.local_path.clone() else {
            return false;
        };
        viewer.context_menu_position = None;
        self.notice = Some(match image_for_clipboard(&path) {
            Ok(image) => {
                cx.write_to_clipboard(ClipboardItem {
                    entries: vec![ClipboardEntry::Image(image)],
                });
                "Copied image.".into()
            }
            Err(err) => format!("Could not copy image: {err}"),
        });
        cx.notify();
        true
    }

    /// Opens the native Save As dialog and copies a gallery attachment to the chosen path.
    pub(crate) fn prompt_download_gallery_item(
        &mut self,
        source_path: PathBuf,
        suggested_name: String,
        cx: &mut Context<Self>,
    ) {
        let initial_dir = MultibotSettings::default_download_dir();
        let receiver = cx.prompt_for_new_path(&initial_dir, Some(&suggested_name));
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(dest))) => {
                let dest_for_copy = dest.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { std::fs::copy(&source_path, &dest_for_copy) })
                    .await;
                let dest_name = dest
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| suggested_name.clone());
                let _ = this.update(cx, |view, cx| {
                    view.notice = Some(match result {
                        Ok(_) => format!("Saved {dest_name}."),
                        Err(err) => format!("Could not save file: {err}"),
                    });
                    cx.notify();
                });
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                let _ = this.update(cx, |view, cx| {
                    view.notice = Some(format!("Could not open save dialog: {err}"));
                    cx.notify();
                });
            }
            Err(_) => {}
        })
        .detach();
    }

    /// `Left`/`Right` step across the chat gallery; `+`/`=` zoom in, `-` zooms out and `0` fits.
    /// Chords with Ctrl, Alt or Win keep their global meaning (Ctrl+=/-/0 font zoom).
    pub(crate) fn handle_image_viewer_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.chat_state.image_viewer.is_none() || self.has_higher_priority_modal() {
            return false;
        }
        let ks = &ev.keystroke;
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
            return false;
        }
        match ks.key.as_str() {
            "left" => {
                self.step_chat_gallery(-1, cx);
                cx.stop_propagation();
                window.prevent_default();
                return true;
            }
            "right" => {
                self.step_chat_gallery(1, cx);
                cx.stop_propagation();
                window.prevent_default();
                return true;
            }
            _ => {}
        }
        let key = ks.key_char.as_deref().unwrap_or(ks.key.as_str());
        let Some(command) = ImageZoomCommand::from_key(key) else {
            return false;
        };
        self.update_image_zoom(window, cx, |zoom, bounds| zoom.apply(command, bounds));
        cx.stop_propagation();
        window.prevent_default();
        true
    }

    fn render_image_zoom_controls(&self, zoom: ImageZoom, cx: &mut Context<Self>) -> [Button; 3] {
        [
            Button::new("image-viewer-zoom-out")
                .small()
                .icon(lucide_icon(icons::MINUS, 16.0))
                .rounded(RADIUS_CHIP)
                .accessibility_label("Zoom out")
                .tooltip("Zoom out · -")
                .disabled(!zoom.is_zoomed())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.update_image_zoom(window, cx, |zoom, bounds| {
                        zoom.apply(ImageZoomCommand::Out, bounds)
                    });
                })),
            Button::new("image-viewer-zoom-reset")
                .small()
                .label(zoom.percent_label())
                .rounded(RADIUS_CHIP)
                .tooltip("Fit to window · 0")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.update_image_zoom(window, cx, |zoom, bounds| {
                        zoom.apply(ImageZoomCommand::Fit, bounds)
                    });
                })),
            Button::new("image-viewer-zoom-in")
                .small()
                .icon(lucide_icon(icons::PLUS, 16.0))
                .rounded(RADIUS_CHIP)
                .accessibility_label("Zoom in")
                .tooltip("Zoom in · +")
                .disabled(zoom.scale >= IMAGE_ZOOM_MAX)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.update_image_zoom(window, cx, |zoom, bounds| {
                        zoom.apply(ImageZoomCommand::In, bounds)
                    });
                })),
        ]
    }

    fn render_image_viewer_menu(
        &self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (width, height) = IMAGE_MENU_SIZE_PX;
        div()
            .id("image-viewer-context-menu")
            .test_support()
            .absolute()
            .left(position.x)
            .top(position.y)
            .w(px(width))
            .h(px(height))
            .p_1()
            .occlude()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.dismiss_image_viewer_menu(cx);
                // A left press only closes the menu. A right press goes on, so it can reopen
                // the menu elsewhere on the image.
                if ev.button == MouseButton::Left {
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .id("image-viewer-context-copy")
                    .role(Role::Button)
                    .test_support()
                    .size_full()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .rounded(RADIUS_ROW)
                    .cursor_pointer()
                    .text_color(theme::text_primary())
                    .hover(|style| style.bg(theme::bg_hover()))
                    .child(lucide_icon(icons::COPY, 14.0))
                    .child("Copy image")
                    .test_text("Copy image")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.copy_viewer_image(cx);
                        }),
                    ),
            )
            .into_any_element()
    }

    fn render_gallery_file_card(
        &self,
        item: &GalleryItem,
        info: &GalleryFileInfo,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let GalleryItem::File {
            key,
            remote_file,
            file_name,
            local_path,
            extension,
        } = item
        else {
            return div().into_any_element();
        };
        let viewport = window.viewport_size();
        let card_w = (f32::from(viewport.width) * 0.82).clamp(320.0, 720.0);
        let card_max_h = (f32::from(viewport.height) * 0.78).clamp(240.0, 580.0);
        let file_size = info.size_bytes.map(format_file_size);
        let copy_target = remote_file
            .as_ref()
            .map(|r| r.raw_path.clone())
            .or_else(|| local_path.as_ref().map(|p| p.display().to_string()))
            .unwrap_or_else(|| file_name.clone());
        let open_path = local_path.clone();
        let open_path_primary = local_path.clone();
        let download_path: Option<PathBuf> = local_path.clone();
        let download_name = suggested_download_filename(item);
        let ext_badge = extension.clone();
        let name_label = file_name.clone();

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme::border_subtle())
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .flex_shrink_0()
                            .rounded(px(7.0))
                            .bg(theme::file_badge_bg())
                            .text_color(theme::file_badge_fg())
                            .text_xs()
                            .child(ext_badge.clone())
                            .test_text(ext_badge.clone()),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme::text_primary())
                                    .truncate()
                                    .child(name_label.clone())
                                    .test_text(name_label.clone()),
                            )
                            .when_some(file_size.clone(), |el, size| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child(size.clone())
                                        .test_text(size),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("gallery-open-file")
                            .small()
                            .label("Open file")
                            .rounded(RADIUS_CHIP)
                            .disabled(open_path.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ref path) = open_path
                                    && let Err(err) = crate::external_url::open_local_file(path)
                                {
                                    this.notice = Some(err.to_string());
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("gallery-download-file")
                            .small()
                            .icon(lucide_icon(icons::DOWNLOAD, 14.0))
                            .label("Download")
                            .rounded(RADIUS_CHIP)
                            .tooltip("Save file to computer")
                            .disabled(download_path.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(path) = download_path.clone() {
                                    this.prompt_download_gallery_item(
                                        path,
                                        download_name.clone(),
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        Button::new("gallery-copy-path")
                            .small()
                            .label("Copy path")
                            .rounded(RADIUS_CHIP)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_target.clone(),
                                ));
                                this.notice = Some("Copied attachment path.".into());
                                cx.notify();
                            })),
                    ),
            );

        let body: AnyElement = if local_path.is_some() {
            if let Some(preview_text) = info.text_preview.clone() {
                div()
                    .id("gallery-text-preview")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_h(px((card_max_h - 68.0).max(160.0)))
                    .overflow_y_scroll()
                    .px_4()
                    .py_3()
                    .bg(theme::code_block_bg())
                    .font_family("monospace")
                    .text_xs()
                    .text_color(theme::code_block_text())
                    .child(div().child(preview_text.clone()).test_text(preview_text))
                    .into_any_element()
            } else {
                let subtitle = match file_size {
                    Some(size) => format!("{ext_badge} document · {size}"),
                    None => format!("{ext_badge} document"),
                };
                v_flex()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .px_6()
                    .py_8()
                    .child(
                        div()
                            .px_3()
                            .py_1p5()
                            .rounded(RADIUS_ROW)
                            .bg(theme::file_badge_bg())
                            .text_color(theme::file_badge_fg())
                            .text_sm()
                            .child(ext_badge),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::text_primary())
                            .child(name_label),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(subtitle),
                    )
                    .child(
                        Button::new("gallery-open-file-primary")
                            .primary()
                            .label("Open file")
                            .rounded(RADIUS_CHIP)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ref path) = open_path_primary
                                    && let Err(err) = crate::external_url::open_local_file(path)
                                {
                                    this.notice = Some(err.to_string());
                                    cx.notify();
                                }
                            })),
                    )
                    .into_any_element()
            }
        } else if self.chat_state.file_fetch_state.get(key) == Some(&ImageFetchState::Loading) {
            v_flex()
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .px_6()
                .py_8()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::text_secondary())
                        .child("Loading attachment…")
                        .test_text("Loading attachment…"),
                )
                .into_any_element()
        } else {
            let retry_remote = remote_file.clone();
            v_flex()
                .w_full()
                .items_center()
                .justify_center()
                .gap_3()
                .px_6()
                .py_8()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::text_secondary())
                        .child("Could not download attachment")
                        .test_text("Could not download attachment"),
                )
                .when_some(retry_remote, |el, remote| {
                    el.child(
                        Button::new("gallery-retry-fetch")
                            .small()
                            .label("Retry")
                            .rounded(RADIUS_CHIP)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ensure_remote_file_fetch(&remote, true, cx);
                            })),
                    )
                })
                .into_any_element()
        };

        v_flex()
            .id("gallery-file-preview")
            .test_support()
            .w(px(card_w))
            .max_h(px(card_max_h))
            .rounded(RADIUS_MODAL)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .into_any_element()
    }

    pub(crate) fn render_image_viewer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let viewer = self.chat_state.image_viewer.as_ref()?;
        let current_item = viewer.current_item()?;
        let zoom = viewer.zoom;
        let is_image = current_item.is_image();
        let bounds = is_image
            .then_some(viewer.local_path.as_ref())
            .flatten()
            .map(|path| image_viewer_bounds(path, window.viewport_size()));

        let main_content: AnyElement = match current_item {
            GalleryItem::Image {
                key,
                local_path,
                remote_file,
                alt,
                ..
            } => {
                let mut content = v_flex()
                    .image_cache(self.chat_image_cache.clone())
                    .id("image-viewer-content")
                    .test_support()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let Some(viewer) = this.chat_state.image_viewer.as_mut() else {
                                return;
                            };
                            viewer.panned = false;
                            if viewer.zoom.is_zoomed() {
                                let start = (f32::from(ev.position.x), f32::from(ev.position.y));
                                viewer.pan_drag = Some((start, viewer.zoom.pan));
                                cx.notify();
                            }
                        }),
                    )
                    .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        let panned = this
                            .chat_state
                            .image_viewer
                            .as_ref()
                            .is_some_and(|viewer| viewer.panned);
                        if ev.click_count() == 2 && !panned {
                            this.update_image_zoom(window, cx, |zoom, bounds| {
                                zoom.apply(ImageZoomCommand::Toggle, bounds)
                            });
                        }
                    }));
                if let (Some(path), Some(bounds)) = (local_path.as_ref(), bounds) {
                    let (frame_w, frame_h) = zoom.frame_size(bounds);
                    let (image_w, image_h) = zoom.image_size(bounds);
                    let (left, top) = zoom.image_offset(bounds);
                    let dragging = viewer.pan_drag.is_some();
                    content = content
                        .relative()
                        .w(px(frame_w))
                        .h(px(frame_h))
                        .overflow_hidden()
                        .when(zoom.is_zoomed() && dragging, |el| el.cursor_grabbing())
                        .when(zoom.is_zoomed() && !dragging, |el| el.cursor_grab())
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let Some(viewer) = this.chat_state.image_viewer.as_mut() else {
                                    return;
                                };
                                let (width, height) = IMAGE_MENU_SIZE_PX;
                                let viewport = gpui_kit::Bounds {
                                    origin: Point::default(),
                                    size: window.viewport_size(),
                                };
                                viewer.pan_drag = None;
                                viewer.context_menu_position =
                                    Some(super::interaction::clamp_chat_popover(
                                        ev.position,
                                        viewport,
                                        width,
                                        height,
                                    ));
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id("image-viewer-image")
                                .test_support()
                                .absolute()
                                .left(px(left))
                                .top(px(top))
                                .w(px(image_w))
                                .h(px(image_h))
                                .child(img(path.clone()).w(px(image_w)).h(px(image_h))),
                        );
                } else if let Some(remote) = remote_file {
                    let failed =
                        self.chat_state.file_fetch_state.get(key) == Some(&ImageFetchState::Failed);
                    let retry_remote = remote.clone();
                    content = content
                        .px_6()
                        .py_5()
                        .gap_3()
                        .rounded(RADIUS_MODAL)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::text_primary())
                                .child(remote.file_name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_secondary())
                                .child(if failed {
                                    "Could not load image"
                                } else {
                                    "Loading image…"
                                }),
                        )
                        .when(failed, |el| {
                            el.child(
                                Button::new("gallery-retry-fetch")
                                    .small()
                                    .label("Retry")
                                    .rounded(RADIUS_CHIP)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.ensure_remote_file_fetch(&retry_remote, true, cx);
                                    })),
                            )
                        });
                } else {
                    content = content
                        .text_color(theme::text_secondary())
                        .child(alt.clone());
                }
                content.into_any_element()
            }
            GalleryItem::File { .. } => {
                self.render_gallery_file_card(current_item, &viewer.file_info, window, cx)
            }
        };

        let context_menu = viewer
            .context_menu_position
            .filter(|_| bounds.is_some())
            .map(|position| self.render_image_viewer_menu(position, cx));

        let multi_item = viewer.items.len() > 1;
        let can_prev = viewer.current_index > 0;
        let can_next = viewer.current_index + 1 < viewer.items.len();
        let counter_label = viewer.counter_label();
        let open_browser_url = if is_image {
            viewer
                .url
                .as_ref()
                .filter(|url| crate::external_url::is_http_url(url))
                .cloned()
        } else {
            None
        };
        let open_local_image = if is_image && viewer.url.is_none() {
            viewer.local_path.clone()
        } else {
            None
        };
        let image_download = if is_image {
            viewer
                .local_path
                .clone()
                .map(|path| (path, suggested_download_filename(current_item)))
        } else {
            None
        };

        let pills = h_flex()
            .id("image-viewer-controls")
            .absolute()
            .top_4()
            .right_4()
            .items_center()
            .gap_2()
            .when(multi_item, |el| {
                el.child(
                    Button::new("gallery-prev")
                        .small()
                        .icon(lucide_icon(icons::CHEVRON_LEFT, 16.0))
                        .rounded(RADIUS_CHIP)
                        .accessibility_label("Previous attachment")
                        .tooltip("Previous · Left")
                        .disabled(!can_prev)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step_chat_gallery(-1, cx);
                        })),
                )
                .when_some(counter_label.clone(), |el, label| {
                    el.child(
                        div()
                            .id("gallery-counter")
                            .test_support()
                            .px_2p5()
                            .py_1()
                            .rounded(RADIUS_CHIP)
                            .bg(theme::bg_surface())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_xs()
                            .text_color(theme::text_primary())
                            .child(div().child(label.clone()).test_text(label)),
                    )
                })
                .child(
                    Button::new("gallery-next")
                        .small()
                        .icon(lucide_icon(icons::CHEVRON_RIGHT, 16.0))
                        .rounded(RADIUS_CHIP)
                        .accessibility_label("Next attachment")
                        .tooltip("Next · Right")
                        .disabled(!can_next)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step_chat_gallery(1, cx);
                        })),
                )
            })
            .when_some(open_browser_url, |el, url| {
                    el.child(
                        Button::new("image-viewer-open-browser")
                            .small()
                            .label("Open in browser")
                            .rounded(RADIUS_CHIP)
                            .on_click(move |_, _, _| {
                                let _ = crate::external_url::open_external_url(&url);
                            }),
                    )
                },
            )
            .when_some(open_local_image, |el, path| {
                el.child(
                    Button::new("gallery-open-file")
                        .small()
                        .label("Open file")
                        .rounded(RADIUS_CHIP)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(err) = crate::external_url::open_local_file(&path) {
                                this.notice = Some(err.to_string());
                                cx.notify();
                            }
                        })),
                )
            })
            .when_some(image_download, |el, (download_path, download_name)| {
                el.child(
                    Button::new("image-viewer-download")
                        .small()
                        .icon(lucide_icon(icons::DOWNLOAD, 14.0))
                        .label("Download")
                        .rounded(RADIUS_CHIP)
                        .tooltip("Save image to computer")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.prompt_download_gallery_item(
                                download_path.clone(),
                                download_name.clone(),
                                cx,
                            );
                        })),
                )
            })
            .when(bounds.is_some(), |el| {
                el.children(self.render_image_zoom_controls(zoom, cx))
            })
            .child(
                Button::new("image-viewer-close")
                    .small()
                    .icon(lucide_icon(icons::X, 16.0))
                    .rounded(RADIUS_CHIP)
                    .accessibility_label("Close image viewer")
                    .tooltip(crate::icons::shortcut_tooltip("Close", "system.escape"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat_state.image_viewer = None;
                        cx.notify();
                    })),
            );

        Some(
            div()
                .id("image-viewer-modal")
                .test_support()
                .absolute()
                .inset_0()
                .size_full()
                .occlude()
                .bg(rgba(0x000000d9))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(viewer) = this.chat_state.image_viewer.as_mut() {
                            viewer.panned = false;
                        }
                    }),
                )
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                    let viewport = window.viewport_size();
                    let Some(viewer) = this.chat_state.image_viewer.as_mut() else {
                        return;
                    };
                    let Some((start, start_pan)) = viewer.pan_drag else {
                        return;
                    };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        viewer.pan_drag = None;
                        cx.notify();
                        return;
                    }
                    if !viewer.current_item().is_some_and(GalleryItem::is_image) {
                        return;
                    }
                    let Some(path) = viewer.local_path.as_ref() else {
                        return;
                    };
                    let bounds = image_viewer_bounds(path, viewport);
                    let dx = f32::from(ev.position.x) - start.0;
                    let dy = f32::from(ev.position.y) - start.1;
                    if dx.abs().max(dy.abs()) > IMAGE_PAN_SLOP_PX {
                        viewer.panned = true;
                    }
                    viewer
                        .zoom
                        .pan_to((start_pan.0 + dx, start_pan.1 + dy), bounds);
                    cx.notify();
                }))
                .capture_any_mouse_up(cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if let Some(viewer) = this.chat_state.image_viewer.as_mut()
                        && viewer.pan_drag.take().is_some()
                    {
                        cx.notify();
                    }
                }))
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    let lines = f32::from(ev.delta.pixel_delta(px(IMAGE_WHEEL_LINE_PX)).y)
                        / IMAGE_WHEEL_LINE_PX;
                    if lines.abs() > f32::EPSILON {
                        this.update_image_zoom(window, cx, |zoom, bounds| {
                            zoom.zoom_by_wheel(lines, bounds)
                        });
                    }
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this
                        .chat_state
                        .image_viewer
                        .as_ref()
                        .is_some_and(|viewer| viewer.panned)
                    {
                        return;
                    }
                    this.chat_state.image_viewer = None;
                    cx.notify();
                }))
                .child(main_content)
                .child(pills.on_click(|_, _, cx| cx.stop_propagation()))
                .children(context_menu)
                .into_any_element(),
        )
    }
}
