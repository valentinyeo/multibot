use super::*;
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
        let Some(path) = viewer.local_path.as_ref() else {
            return false;
        };
        let bounds = image_viewer_bounds(path, viewport);
        update(&mut viewer.zoom, bounds);
        cx.notify();
        true
    }

    /// `+`/`=` zoom in, `-` zooms out and `0` fits while the viewer is open.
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

    pub(crate) fn render_image_viewer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let viewer = self.chat_state.image_viewer.as_ref()?;
        let zoom = viewer.zoom;
        let bounds = viewer
            .local_path
            .as_ref()
            .map(|path| image_viewer_bounds(path, window.viewport_size()));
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
        if let (Some(path), Some(bounds)) = (viewer.local_path.as_ref(), bounds) {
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
        } else {
            content = content
                .text_color(theme::text_secondary())
                .child(viewer.alt.clone());
        }
        let pills = h_flex()
            .id("image-viewer-controls")
            .absolute()
            .top_4()
            .right_4()
            .gap_2()
            .when_some(
                viewer
                    .url
                    .as_ref()
                    .filter(|url| crate::external_url::is_http_url(url))
                    .cloned(),
                |el, url| {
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
                .child(content)
                .child(pills.on_click(|_, _, cx| cx.stop_propagation()))
                .into_any_element(),
        )
    }
}
