use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::theme::{self, RADIUS_CHIP, RADIUS_MODAL, RADIUS_ROW};
use gpui_kit::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Role, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt, Window,
    component::{Sizable, button::Button, h_flex, text::TableData, v_flex},
    div, hsla,
    prelude::FluentBuilder,
    px,
};
pub use multibot_core::table::*;

pub const DEFAULT_MODAL_LINE_STEP: i32 = 54;
pub const FAR_SCROLL: i32 = 1 << 28;
const INLINE_PREVIEW_MAX_ROWS: usize = 20;
const MODAL_DEFAULT_VIEW_W: i32 = 960;
const MODAL_DEFAULT_VIEW_H: i32 = 520;
pub trait ParsedTableGpuiExt {
    fn from_gpui_table_data(data: &TableData) -> Option<Self>
    where
        Self: Sized;
}

impl ParsedTableGpuiExt for ParsedTable {
    /// Builds a `ParsedTable` from GPUI's `TableData` (preferring its canonical GFM
    /// markdown so alignments are preserved, falling back to plain headers/rows).
    fn from_gpui_table_data(data: &TableData) -> Option<Self> {
        if !data.markdown.trim().is_empty()
            && let Some(parsed) = parse_table(&data.markdown)
        {
            return Some(parsed);
        }
        let cols = data.headers.len().min(MAX_TABLE_COLUMNS);
        if cols == 0 {
            return None;
        }
        let headers: Vec<String> = data.headers.iter().take(cols).cloned().collect();
        let rows: Vec<Vec<String>> = data
            .rows
            .iter()
            .map(|r| {
                let mut normalized: Vec<String> = r.iter().take(cols).cloned().collect();
                while normalized.len() < cols {
                    normalized.push(String::new());
                }
                normalized
            })
            .collect();
        Some(Self {
            source: TableSource::Pipe,
            columns: cols,
            alignments: vec![ColumnAlign::Left; cols],
            headers,
            rows,
            raw_markdown: data.markdown.clone(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableModalCommand {
    None,
    Close,
    Scroll { dx: i32, dy: i32 },
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TableModalState {
    pub open: bool,
    pub title: String,
    pub table: Option<ParsedTable>,
    pub scroll: TableScroll,
    pub content_w: i32,
    pub content_h: i32,
    pub view_w: i32,
    pub view_h: i32,
    pub focus_handle: Option<FocusHandle>,
}

impl TableModalState {
    pub(crate) fn is_open(&self) -> bool {
        self.open && self.table.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.table = None;
        self.scroll = TableScroll::default();
    }

    pub(crate) fn open_table(&mut self, table: ParsedTable, title: impl Into<String>) {
        let (content_w, content_h) = table.estimated_content_size();
        self.view_w = content_w.clamp(360, MODAL_DEFAULT_VIEW_W);
        self.view_h = content_h.clamp(160, MODAL_DEFAULT_VIEW_H);
        self.content_w = content_w;
        self.content_h = content_h;
        self.title = title.into();
        self.table = Some(table);
        self.scroll = TableScroll::default();
        self.open = true;
    }

    pub(crate) fn handle_key_command(&self, key: &str, line_step: i32) -> TableModalCommand {
        let step = line_step.max(1);
        let page = self.view_h.max(step);
        match key.to_ascii_lowercase().as_str() {
            "escape" => TableModalCommand::Close,
            "up" => TableModalCommand::Scroll { dx: 0, dy: -step },
            "down" => TableModalCommand::Scroll { dx: 0, dy: step },
            "pageup" => TableModalCommand::Scroll { dx: 0, dy: -page },
            "pagedown" => TableModalCommand::Scroll { dx: 0, dy: page },
            "home" => TableModalCommand::Scroll {
                dx: 0,
                dy: -FAR_SCROLL,
            },
            "end" => TableModalCommand::Scroll {
                dx: 0,
                dy: FAR_SCROLL,
            },
            "left" => TableModalCommand::Scroll { dx: -step, dy: 0 },
            "right" => TableModalCommand::Scroll { dx: step, dy: 0 },
            _ => TableModalCommand::None,
        }
    }

    pub(crate) fn apply_command(&mut self, cmd: TableModalCommand) -> bool {
        match cmd {
            TableModalCommand::None => false,
            TableModalCommand::Close => {
                let was_open = self.open;
                self.close();
                was_open
            }
            TableModalCommand::Scroll { dx, dy } => self.scroll.scroll_by(
                self.content_w,
                self.content_h,
                self.view_w,
                self.view_h,
                dx,
                dy,
            ),
        }
    }

    pub(crate) fn handle_wheel(
        &mut self,
        delta_x: f32,
        delta_y: f32,
        shift: bool,
        step: i32,
    ) -> bool {
        let scale = step.max(1) as f32;
        let (dx, dy) = if shift || delta_x.abs() > delta_y.abs() {
            let raw = if shift && delta_x == 0.0 {
                -delta_y
            } else {
                -delta_x
            };
            ((raw * scale).round() as i32, 0)
        } else {
            (0, (-delta_y * scale).round() as i32)
        };
        self.scroll.scroll_by(
            self.content_w,
            self.content_h,
            self.view_w,
            self.view_h,
            dx,
            dy,
        )
    }
}
impl MultibotView {
    pub(crate) fn ensure_table_modal_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        if let Some(ref fh) = self.table_modal_state.focus_handle {
            return fh.clone();
        }
        let fh = cx.focus_handle();
        self.table_modal_state.focus_handle = Some(fh.clone());
        fh
    }

    pub(crate) fn focus_table_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.ensure_table_modal_focus_handle(cx);
        window.focus(&fh, cx);
    }

    pub(crate) fn open_table_modal(
        &mut self,
        table: ParsedTable,
        title: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let _ = self.ensure_table_modal_focus_handle(cx);
        self.table_modal_state.open_table(table, title);
        cx.notify();
    }

    pub(crate) fn open_table_from_gpui_data(&mut self, data: &TableData, cx: &mut Context<Self>) {
        if let Some(table) = ParsedTable::from_gpui_table_data(data) {
            let title = format!("Table ({} cols · {} rows)", table.columns, table.rows.len());
            self.open_table_modal(table, title, cx);
        }
    }

    /// Expands the best/latest table in the active chat (`Ctrl+K -> Chat View: Expand table`).
    pub(crate) fn expand_best_table(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(table) = find_latest_table_in_messages(&self.history.messages) {
            let title = format!("Table ({} cols · {} rows)", table.columns, table.rows.len());
            self.open_table_modal(table, title, cx);
            true
        } else {
            self.notice = Some("No table found in this chat.".into());
            cx.notify();
            false
        }
    }

    /// Renders a compact inline table card with a hover/corner `Expand` button.
    pub(crate) fn render_inline_table_card(
        &self,
        id: &str,
        table: &ParsedTable,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let widths = table.column_widths();
        let table_clone = table.clone();
        let title = format!("Table ({} cols · {} rows)", table.columns, table.rows.len());
        let expand_id = SharedString::from(format!("expand-table-{id}"));
        let scroll_id = SharedString::from(format!("inline-table-scroll-{id}"));

        let mut grid = v_flex().w_full();
        grid = grid.child(render_table_row(
            &table.headers,
            &table.alignments,
            &widths,
            true,
            false,
        ));
        for (r_idx, row) in table.rows.iter().take(INLINE_PREVIEW_MAX_ROWS).enumerate() {
            grid = grid.child(render_table_row(
                row,
                &table.alignments,
                &widths,
                false,
                r_idx % 2 == 1,
            ));
        }
        let hidden_rows = table.rows.len().saturating_sub(INLINE_PREVIEW_MAX_ROWS);

        v_flex()
            .w_full()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .justify_between()
                    .items_center()
                    .bg(theme::bg_canvas())
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(format!("{} × {} table", table.columns, table.rows.len())),
                    )
                    .child(
                        Button::new(expand_id)
                            .xsmall()
                            .label("Expand")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_table_modal(table_clone.clone(), title.clone(), cx);
                                this.focus_table_modal(window, cx);
                            })),
                    ),
            )
            .child(div().id(scroll_id).w_full().overflow_x_scroll().child(grid))
            .when(hidden_rows > 0, |el| {
                el.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(format!(
                            "… {hidden_rows} more rows · Click Expand to view all"
                        )),
                )
            })
            .into_any_element()
    }

    /// Centered obsidian dark expanded Markdown table modal overlay.
    pub(crate) fn render_table_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.table_modal_state.is_open() {
            return None;
        }
        let table = self.table_modal_state.table.as_ref()?;
        let widths = table.column_widths();
        let scroll = self.table_modal_state.scroll;
        let view_w = self.table_modal_state.view_w;
        let view_h = self.table_modal_state.view_h;
        let content_w = self.table_modal_state.content_w;
        let content_h = self.table_modal_state.content_h;
        let can_scroll_x = content_w > view_w;
        let can_scroll_y = content_h > view_h;

        let mut grid = v_flex()
            .w(px(content_w as f32))
            .ml(px(-(scroll.x as f32)))
            .mt(px(-(scroll.y as f32)));
        grid = grid.child(render_table_row(
            &table.headers,
            &table.alignments,
            &widths,
            true,
            false,
        ));
        for (r_idx, row) in table.rows.iter().enumerate() {
            grid = grid.child(render_table_row(
                row,
                &table.alignments,
                &widths,
                false,
                r_idx % 2 == 1,
            ));
        }

        let scroll_badge = if can_scroll_x || can_scroll_y {
            Some(format!(
                "x:{} y:{} · Arrow keys / Shift+Wheel",
                scroll.x, scroll.y
            ))
        } else {
            None
        };

        Some(
            div()
                .id("table-modal-backdrop")
                .when_some(self.table_modal_state.focus_handle.as_ref(), |el, fh| {
                    el.track_focus(fh)
                })
                .absolute()
                .inset_0()
                .occlude()
                .bg(hsla(0.0, 0.0, 0.0, 0.65))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.table_modal_state.close();
                    this.focus_active_surface_default(window, cx);
                    cx.notify();
                }))
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    let cmd = this
                        .table_modal_state
                        .handle_key_command(&ev.keystroke.key, DEFAULT_MODAL_LINE_STEP);
                    if this.table_modal_state.apply_command(cmd) {
                        if !this.table_modal_state.is_open() {
                            this.focus_active_surface_default(window, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    v_flex()
                        .id("table-modal-card")
                        .w(px((view_w + 32) as f32))
                        .max_w(px(1100.0))
                        .max_h(px(680.0))
                        .rounded(RADIUS_MODAL)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .overflow_hidden()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_up(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                            let (dx, dy, step) = match ev.delta {
                                ScrollDelta::Lines(pt) => (pt.x, pt.y, DEFAULT_MODAL_LINE_STEP),
                                ScrollDelta::Pixels(pt) => {
                                    let px_x: f32 = pt.x.into();
                                    let px_y: f32 = pt.y.into();
                                    (px_x, px_y, 1)
                                }
                            };
                            if this
                                .table_modal_state
                                .handle_wheel(dx, dy, ev.modifiers.shift, step)
                            {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(
                            h_flex()
                                .w_full()
                                .px_4()
                                .py_3()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(theme::border_subtle())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(theme::text_primary())
                                                .child(self.table_modal_state.title.clone()),
                                        )
                                        .when_some(scroll_badge, |el, badge| {
                                            el.child(
                                                div()
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded(RADIUS_CHIP)
                                                    .bg(theme::bg_hover())
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .child(badge),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id("close-table-modal")
                                        .tooltip(|window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                crate::icons::shortcut_tooltip(
                                                    "Close",
                                                    "system.escape",
                                                ),
                                            )
                                            .build(window, cx)
                                        })
                                        .role(Role::Button)
                                        .test_support()
                                        .px_2()
                                        .py_1()
                                        .rounded(RADIUS_ROW)
                                        .hover(|s| s.bg(theme::bg_hover()))
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(theme::text_secondary())
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.table_modal_state.close();
                                                this.focus_active_surface_default(window, cx);
                                                cx.notify();
                                            }),
                                        )
                                        .child(lucide_icon(icons::X, 12.0)),
                                ),
                        )
                        .child(
                            div()
                                .id("table-modal-viewport")
                                .w(px(view_w as f32))
                                .h(px(view_h as f32))
                                .mx_4()
                                .my_3()
                                .rounded(RADIUS_ROW)
                                .bg(theme::bg_canvas())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .overflow_hidden()
                                .child(grid),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn render_table_row(
    cells: &[String],
    alignments: &[ColumnAlign],
    widths: &[i32],
    is_header: bool,
    alt_row: bool,
) -> impl IntoElement {
    let mut row_el = h_flex()
        .w_full()
        .min_h(px(ESTIMATED_ROW_HEIGHT as f32))
        .border_b_1()
        .border_color(theme::border_subtle())
        .bg(if is_header {
            theme::bg_hover()
        } else if alt_row {
            theme::bg_sidebar()
        } else {
            theme::bg_canvas()
        });

    for (c_idx, cell) in cells.iter().enumerate() {
        let col_w = widths.get(c_idx).copied().unwrap_or(MIN_COL_WIDTH);
        let align = alignments.get(c_idx).copied().unwrap_or(ColumnAlign::Left);
        let mut cell_el = div()
            .w(px(col_w as f32))
            .flex_shrink_0()
            .px_2p5()
            .py_1p5()
            .border_r_1()
            .border_color(theme::border_subtle())
            .flex()
            .items_center()
            .text_xs()
            .text_color(if is_header {
                theme::text_primary()
            } else {
                theme::text_secondary()
            });
        cell_el = match align {
            ColumnAlign::Left => cell_el.justify_start(),
            ColumnAlign::Center => cell_el.justify_center(),
            ColumnAlign::Right => cell_el.justify_end(),
        };
        row_el = row_el.child(cell_el.child(cell.clone()));
    }

    row_el
}

#[cfg(test)]
#[path = "table_modal_tests.rs"]
mod tests;
