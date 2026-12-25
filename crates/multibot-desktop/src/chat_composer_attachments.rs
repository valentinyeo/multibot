use crate::app::MultibotView;
use crate::chat_view::{GalleryItem, ImageViewerState};
use crate::icons::{self, lucide_icon};
use crate::theme::{self, RADIUS_CHIP};
use gpui_kit::{
    AnyElement, Context, ImageSource, Img, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    TestSupportExt,
    base::TestTextExt,
    component::{h_flex, v_flex},
    div, img, px,
};

const TILE_RADIUS: Pixels = px(10.0);
/// Concentric with the tile: its outer radius minus its 1px border.
pub(crate) const TILE_IMAGE_RADIUS: Pixels = px(9.0);

/// GPUI's `overflow_hidden` clips to a square, so the image rounds its own corners. The square
/// aspect stops tall images growing past the tile, which would push their bottom corners out.
fn tile_image(source: impl Into<ImageSource>) -> Img {
    img(source)
        .size_full()
        .aspect_square()
        .rounded(TILE_IMAGE_RADIUS)
        .object_fit(gpui_kit::ObjectFit::Cover)
}

impl MultibotView {
    pub(crate) fn render_staged_attachments(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut strip = h_flex()
            .id("composer-attachments-strip")
            .test_support()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .px_3()
            .pt(px(10.0))
            .pb(px(10.0))
            .border_b_1()
            .border_color(theme::border_subtle());
        for (att_idx, att) in self.chat_state.pending_attachments.iter().enumerate() {
            let att_name = att
                .path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "attachment".into());
            let tile = div()
                .id(SharedString::from(format!("staged-att-{att_idx}")))
                .test_support()
                .relative()
                .h(px(48.0))
                .flex_shrink_0();
            let tile = if att.is_image {
                let att_path = att.path.clone();
                tile.w(px(48.0)).child(
                    div()
                        .size_full()
                        .rounded(TILE_RADIUS)
                        .bg(theme::bg_canvas())
                        .border_1()
                        .border_color(theme::attachment_border())
                        .hover(|s| s.border_color(theme::attachment_border_hover()))
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.chat_state.image_viewer = Some(ImageViewerState::new(
                                    Some(att_path.clone()),
                                    None,
                                    att_name.clone(),
                                ));
                                cx.notify();
                            }),
                        )
                        .child(tile_image(att.path.clone())),
                )
            } else {
                let extension = att
                    .path
                    .extension()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty() && s.len() <= 4)
                    .unwrap_or("FILE")
                    .to_ascii_uppercase();
                let size = if att.size_bytes >= 1_000_000 {
                    format!("{:.1} MB", att.size_bytes as f64 / 1_000_000.0)
                } else if att.size_bytes >= 1_000 {
                    format!("{:.0} KB", att.size_bytes as f64 / 1_000.0)
                } else {
                    format!("{} B", att.size_bytes)
                };
                let att_path = att.path.clone();
                tile.max_w(px(190.0)).child(
                    h_flex()
                        .size_full()
                        .items_center()
                        .gap_2()
                        .pl_2p5()
                        .pr_3()
                        .rounded(TILE_RADIUS)
                        .bg(theme::bg_canvas())
                        .border_1()
                        .border_color(theme::attachment_border())
                        .hover(|s| s.border_color(theme::attachment_border_hover()))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.chat_state.image_viewer = Some(ImageViewerState::from_gallery(
                                    vec![GalleryItem::from_local_file(att_path.clone())],
                                    0,
                                ));
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .size(px(26.0))
                                .flex_shrink_0()
                                .rounded(px(7.0))
                                .bg(theme::file_badge_bg())
                                .text_color(theme::file_badge_fg())
                                .text_xs()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(extension.clone())
                                .test_text(extension),
                        )
                        .child(
                            v_flex()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_primary())
                                        .truncate()
                                        .child(att_name.clone())
                                        .test_text(att_name),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child(size.clone())
                                        .test_text(size),
                                ),
                        ),
                )
            };
            strip = strip.child(
                tile.child(
                    div()
                        .id(SharedString::from(format!("remove-att-{att_idx}")))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Remove").build(window, cx)
                        })
                        .role(Role::Button)
                        .aria_label("Remove attachment")
                        .test_support()
                        .absolute()
                        .top(px(-5.0))
                        .right(px(-5.0))
                        .size(px(16.0))
                        .rounded(RADIUS_CHIP)
                        .bg(theme::remove_chip_bg())
                        .border_1()
                        .border_color(theme::remove_chip_border())
                        .hover(|s| {
                            s.bg(theme::remove_chip_hover_bg())
                                .text_color(theme::remove_chip_hover_fg())
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::control_fg_muted())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if att_idx < this.chat_state.pending_attachments.len() {
                                    this.chat_state.pending_attachments.remove(att_idx);
                                    cx.notify();
                                }
                            }),
                        )
                        .child(lucide_icon(icons::X, 10.0)),
                ),
            );
        }

        div()
            .id("staged-attachments-bar")
            .test_support()
            .w_full()
            .child(strip)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{TILE_IMAGE_RADIUS, TILE_RADIUS, tile_image};
    use gpui_kit::{
        AppContext, Context, InteractiveElement, IntoElement, ParentElement, Render, Styled,
        TestAppContext, TestSupportExt, Window, WindowOptions, base::test_support, div, px,
        test::TestWindowExt,
    };

    struct Tile {
        width: u32,
        height: u32,
    }

    impl Render for Tile {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let source = test_support::sized_image_source(self.width, self.height);
            div()
                .size(px(48.0))
                .border_1()
                .border_color(crate::theme::attachment_border())
                .rounded(TILE_RADIUS)
                .overflow_hidden()
                .child(
                    tile_image(source(&"test.png".into()))
                        .id("tile-image")
                        .test_support(),
                )
        }
    }

    #[gpui_kit::test]
    fn tile_image_fills_the_tile_for_every_image_shape(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for (width, height) in [(100, 100), (200, 100), (100, 200)] {
            let handle: gpui_kit::AnyWindowHandle = cx.update(|cx| {
                gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                    cx.new(|_| Tile { width, height })
                })
                .unwrap()
                .0
            });
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window.find("tile-image").bounds().size,
                    gpui_kit::size(px(46.0), px(46.0)),
                    "{width}x{height}"
                );
            })
            .unwrap();
        }
    }

    #[test]
    fn tile_image_rounds_every_corner() {
        let mut image = tile_image("test.png");
        let radii = &image.style().corner_radii;
        for radius in [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ] {
            assert_eq!(radius, Some(TILE_IMAGE_RADIUS.into()));
        }
    }
}
