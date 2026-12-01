//! Draws ```` ```mermaid ```` fences in chat as native diagram cards.
//!
//! A block plugin on the chat's markdown view swaps a closed `mermaid` fence
//! for a card with a Code/Diagram toggle and a Copy button. Parsing and layout
//! (`crate::mermaid`) run when the markdown parses; drawing is divs for cards
//! and one canvas for connectors. Fences that are empty, still streaming, or
//! outside the supported subset stay ordinary code blocks.

use super::*;
use crate::mermaid::{
    self, ChainLink, ChainStep, DiagramBody, EDGE_FONT_PX, EDGE_LINE_PX, EdgeStroke, FlowLayout,
    NODE_FONT_PX, NODE_LINE_PX, NodeShape, NodeStatus, PlacedEdge, PlacedLabel, PlacedNode,
    PreparedDiagram, SELF_LOOP_H, SELF_LOOP_W, SeqArrow, SequenceLayout, SequenceRow,
};
use gpui_kit::base::TestTextExt;
use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast};
use gpui_kit::{App, Hsla, PathBuilder, WeakEntity, canvas, point, rgb};
use std::sync::Arc;

const PLUGIN_NAME: &str = "multibot-mermaid";
const CARD_RADIUS: Pixels = px(14.0);
const CORNER_RADIUS: f32 = 6.0;
const ARROW_LEN: f32 = 7.0;
const ARROW_HALF: f32 = 4.0;

pub(super) struct MermaidPlugin {
    pub(super) view: WeakEntity<MultibotView>,
    /// Chat and markdown view this block lives in; keys its Code/Diagram state.
    pub(super) scope: String,
    pub(super) msg_idx: usize,
}

struct MermaidBlock {
    source: String,
    diagram: Arc<PreparedDiagram>,
}

impl MarkdownPlugin for MermaidPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        context: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Code(code) = node else {
            return None;
        };
        if !code
            .lang
            .as_deref()
            .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid"))
        {
            return None;
        }
        let fenced = context.node_source(node)?;
        if !mermaid::fence_is_closed(fenced) {
            return None;
        }
        let diagram = Arc::new(mermaid::prepare(&code.value)?);
        Some(
            MarkdownNode::new(
                PLUGIN_NAME,
                MermaidBlock {
                    source: code.value.clone(),
                    diagram,
                },
            )
            .text(code.value.clone())
            .markdown(fenced.to_string()),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(block) = node.data::<MermaidBlock>() else {
            return div().child(node.as_text().to_string()).into_any_element();
        };
        let hash = fnv1a_64(block.source.as_bytes());
        let tag = format!("{}-{hash:016x}", self.msg_idx);
        let key = format!("{}:{hash:016x}", self.scope);
        let show_source = self.view.upgrade().is_some_and(|view| {
            view.read(cx)
                .chat_state
                .mermaid_source_blocks
                .contains(&key)
        });
        let body = if show_source {
            source_body(&tag, &block.source)
        } else {
            diagram_body(&tag, &block.diagram)
        };
        v_flex()
            .id(SharedString::from(format!("mermaid-{tag}")))
            .test_support()
            .w_full()
            .rounded(CARD_RADIUS)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .overflow_hidden()
            .child(self.header(&tag, key, block, show_source))
            .child(body)
            .into_any_element()
    }
}

impl MermaidPlugin {
    fn header(
        &self,
        tag: &str,
        key: String,
        block: &MermaidBlock,
        show_source: bool,
    ) -> AnyElement {
        let title = block.diagram.title;
        let toggle_view = self.view.clone();
        let copy_view = self.view.clone();
        let source = block.source.clone();
        h_flex()
            .w_full()
            .px_3()
            .py_1()
            .gap_2()
            .justify_between()
            .items_center()
            .border_b_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded(RADIUS_CHIP)
                    .bg(theme::bg_hover())
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(title)
                    .test_text(title),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new(SharedString::from(format!("mermaid-toggle-{tag}")))
                            .xsmall()
                            .ghost()
                            .icon(lucide_icon(icons::CODE, 12.0))
                            .label(if show_source { "Diagram" } else { "Code" })
                            .tooltip(if show_source {
                                "Show the diagram"
                            } else {
                                "Show the Mermaid source"
                            })
                            .on_click(move |_, _, cx| {
                                let _ = toggle_view.update(cx, |view, cx| {
                                    let blocks = &mut view.chat_state.mermaid_source_blocks;
                                    if !blocks.remove(&key) {
                                        blocks.insert(key.clone());
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("mermaid-copy-{tag}")))
                            .xsmall()
                            .icon(lucide_icon(icons::COPY, 14.0))
                            .accessibility_label("Copy")
                            .tooltip("Copy Mermaid source")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(source.clone()));
                                let _ = copy_view.update(cx, |view, cx| {
                                    view.notice = Some("Copied Mermaid source.".into());
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn source_body(tag: &str, source: &str) -> AnyElement {
    div()
        .id(SharedString::from(format!("mermaid-source-{tag}")))
        .w_full()
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .px_3()
        .py_2p5()
        .child(
            div()
                .font_family("monospace")
                .text_xs()
                .whitespace_nowrap()
                .text_color(theme::code_block_text())
                .child(source.to_string())
                .test_text(source.to_string()),
        )
        .into_any_element()
}

fn diagram_body(tag: &str, diagram: &Arc<PreparedDiagram>) -> AnyElement {
    let (width, height, content) = match &diagram.body {
        DiagramBody::Chain(steps) => return chain_body(steps),
        DiagramBody::Flow(layout) => (layout.width, layout.height, flow_content(layout)),
        DiagramBody::Sequence(layout) => (layout.width, layout.height, sequence_content(layout)),
    };
    let painted = diagram.clone();
    let connectors = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| match &painted.body {
            DiagramBody::Flow(layout) => paint_flow(window, bounds.origin, layout),
            DiagramBody::Sequence(layout) => paint_sequence(window, bounds.origin, layout),
            DiagramBody::Chain(_) => {}
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let (behind, front) = content;
    let surface = div()
        .relative()
        .flex_shrink_0()
        .mx_auto()
        .w(px(width))
        .h(px(height))
        .children(behind)
        .child(connectors)
        .children(front);
    // Wide diagrams scroll sideways; the wheel still scrolls the chat.
    div()
        .id(SharedString::from(format!("mermaid-scroll-{tag}")))
        .w_full()
        .flex()
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .px_2()
        .py_2()
        .child(surface)
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Pipelines (flowchart LR chains): wrapping cards
// ---------------------------------------------------------------------------

fn chain_body(steps: &[ChainStep]) -> AnyElement {
    let mut row = h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap_y_2()
        .px_3()
        .py_3();
    for step in steps {
        row = row.child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .when_some(step.link.as_ref(), |el, link| el.child(chain_arrow(link)))
                .child(chain_card(step)),
        );
    }
    row.into_any_element()
}

fn chain_card(step: &ChainStep) -> AnyElement {
    let tone = node_tone(step.status);
    h_flex()
        .max_w(px(220.0))
        .gap_1p5()
        .items_center()
        .px_3()
        .py_1p5()
        .rounded(px(10.0))
        .bg(tone.fill)
        .border_1()
        .border_color(tone.border)
        .text_size(px(NODE_FONT_PX))
        .line_height(px(NODE_LINE_PX))
        .text_color(tone.text)
        .when_some(tone.dot, |el, dot| {
            el.child(
                div()
                    .flex_shrink_0()
                    .size(px(6.0))
                    .rounded(RADIUS_CHIP)
                    .bg(dot),
            )
        })
        .child(v_flex().children(step.label.split('\n').map(|line| {
            // Pipeline cards size to their text, so long steps wrap inside.
            div().child(line.to_string()).test_text(line.to_string())
        })))
        .into_any_element()
}

fn chain_arrow(link: &ChainLink) -> AnyElement {
    let color = edge_color();
    let thickness = if link.stroke == EdgeStroke::Thick {
        2.0
    } else {
        1.0
    };
    let visible = link.stroke != EdgeStroke::Invisible;
    v_flex()
        .px_1p5()
        .items_center()
        .gap_0p5()
        .when_some(link.label.as_ref(), |el, label| {
            el.child(
                v_flex()
                    .items_center()
                    .text_size(px(EDGE_FONT_PX))
                    .line_height(px(EDGE_LINE_PX))
                    .text_color(theme::text_secondary())
                    .children(label.split('\n').map(text_line)),
            )
        })
        .child(
            h_flex()
                .items_center()
                .when(visible, |el| {
                    el.child(div().w(px(16.0)).h(px(thickness)).bg(
                        if link.stroke == EdgeStroke::Dotted {
                            color.alpha(0.5)
                        } else {
                            color
                        },
                    ))
                    .child(
                        lucide_icon(icons::CHEVRON_RIGHT, 12.0)
                            .ml(px(-5.0))
                            .text_color(color),
                    )
                })
                .when(!visible, |el| el.w(px(16.0))),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Flowcharts and state diagrams
// ---------------------------------------------------------------------------

struct NodeTone {
    border: Hsla,
    fill: Hsla,
    text: Hsla,
    dot: Option<Hsla>,
}

fn node_tone(status: Option<NodeStatus>) -> NodeTone {
    let plain = theme::text_muted().alpha(0.35);
    match status {
        Some(NodeStatus::Done) => NodeTone {
            border: theme::accent_green().alpha(0.55),
            fill: theme::accent_green().alpha(0.08),
            text: theme::text_primary(),
            dot: Some(theme::accent_green()),
        },
        Some(NodeStatus::Now) => NodeTone {
            border: theme::accent_blue().alpha(0.9),
            fill: theme::accent_blue().alpha(0.14),
            text: theme::text_primary(),
            dot: Some(theme::accent_blue()),
        },
        Some(NodeStatus::Blocked) => NodeTone {
            border: blocked_red().alpha(0.6),
            fill: blocked_red().alpha(0.08),
            text: theme::text_primary(),
            dot: Some(blocked_red()),
        },
        Some(NodeStatus::Next) => NodeTone {
            border: plain,
            fill: theme::bg_canvas(),
            text: theme::text_secondary(),
            dot: Some(theme::text_muted()),
        },
        None => NodeTone {
            border: plain,
            fill: theme::bg_canvas(),
            text: theme::text_primary(),
            dot: None,
        },
    }
}

fn blocked_red() -> Hsla {
    rgb(0xEF4444).into()
}

fn edge_color() -> Hsla {
    theme::text_muted()
}

fn text_line(line: &str) -> impl IntoElement {
    div()
        .whitespace_nowrap()
        .child(line.to_string())
        .test_text(line.to_string())
}

fn placed(rect: mermaid::Rect) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
}

fn edge_label(label: &PlacedLabel) -> AnyElement {
    placed(label.rect)
        .rounded(px(4.0))
        .bg(theme::bg_surface())
        .text_size(px(EDGE_FONT_PX))
        .line_height(px(EDGE_LINE_PX))
        .text_color(theme::text_secondary())
        .children(label.lines.iter().map(|line| text_line(line)))
        .into_any_element()
}

fn node_card(node: &PlacedNode) -> AnyElement {
    let tone = node_tone(node.status);
    let base = placed(node.rect)
        .text_size(px(NODE_FONT_PX))
        .line_height(px(NODE_LINE_PX))
        .text_color(tone.text)
        .children(node.lines.iter().map(|line| text_line(line)));
    match node.shape {
        NodeShape::Start => base.rounded(RADIUS_CHIP).bg(theme::text_secondary()),
        NodeShape::End => base
            .rounded(RADIUS_CHIP)
            .border_1()
            .border_color(theme::text_secondary())
            .child(
                div()
                    .size(px(10.0))
                    .rounded(RADIUS_CHIP)
                    .bg(theme::text_secondary()),
            ),
        // Drawn on the canvas; the div only centers the text.
        NodeShape::Diamond => base,
        NodeShape::Circle | NodeShape::Stadium => base
            .rounded(RADIUS_CHIP)
            .bg(tone.fill)
            .border_1()
            .border_color(tone.border),
        NodeShape::Round => base
            .rounded(px(10.0))
            .bg(tone.fill)
            .border_1()
            .border_color(tone.border),
        NodeShape::Rect => base
            .rounded(px(5.0))
            .bg(tone.fill)
            .border_1()
            .border_color(tone.border),
    }
    .into_any_element()
}

type Layers = (Vec<AnyElement>, Vec<AnyElement>);

/// Elements under the connectors (group boxes) and over them (cards, labels).
fn flow_content(layout: &FlowLayout) -> Layers {
    let behind = layout
        .groups
        .iter()
        .map(|group| {
            div()
                .absolute()
                .left(px(group.rect.x))
                .top(px(group.rect.y))
                .w(px(group.rect.w))
                .h(px(group.rect.h))
                .px_2()
                .py_1()
                .rounded(RADIUS_ROW)
                .bg(theme::bg_hover().alpha(0.45))
                .border_1()
                .border_color(theme::border_subtle())
                .text_xs()
                .text_color(theme::text_muted())
                .when(!group.title.is_empty(), |el| {
                    el.child(text_line(&group.title))
                })
                .into_any_element()
        })
        .collect();
    let front = layout
        .nodes
        .iter()
        .map(node_card)
        .chain(
            layout
                .edges
                .iter()
                .filter_map(|edge| edge.label.as_ref().map(edge_label)),
        )
        .collect();
    (behind, front)
}

fn at(origin: Point<Pixels>, (x, y): (f32, f32)) -> Point<Pixels> {
    point(origin.x + px(x), origin.y + px(y))
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn toward(from: (f32, f32), to: (f32, f32), by: f32) -> (f32, f32) {
    let len = distance(from, to);
    if len < 0.01 {
        return from;
    }
    (
        from.0 + (to.0 - from.0) * by / len,
        from.1 + (to.1 - from.1) * by / len,
    )
}

/// A polyline with softly rounded corners.
fn stroke_line(
    window: &mut Window,
    origin: Point<Pixels>,
    points: &[(f32, f32)],
    width: f32,
    dashed: bool,
    color: Hsla,
) {
    let [first, rest @ ..] = points else {
        return;
    };
    if rest.is_empty() {
        return;
    }
    let mut builder = PathBuilder::stroke(px(width));
    if dashed {
        builder = builder.dash_array(&[px(4.0), px(3.0)]);
    }
    builder.move_to(at(origin, *first));
    for (idx, &corner) in rest.iter().enumerate() {
        let Some(&next) = rest.get(idx + 1) else {
            builder.line_to(at(origin, corner));
            break;
        };
        let prev = points[idx];
        let radius = CORNER_RADIUS
            .min(distance(prev, corner) / 2.0)
            .min(distance(corner, next) / 2.0);
        builder.line_to(at(origin, toward(corner, prev, radius)));
        builder.curve_to(at(origin, toward(corner, next, radius)), at(origin, corner));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Fills an arrowhead ending at `tip`; returns where the line should stop.
fn arrow_head(
    window: &mut Window,
    origin: Point<Pixels>,
    tip: (f32, f32),
    from: (f32, f32),
    color: Hsla,
) -> (f32, f32) {
    let len = distance(from, tip);
    if len < 0.01 {
        return tip;
    }
    let (dx, dy) = ((tip.0 - from.0) / len, (tip.1 - from.1) / len);
    let base = (tip.0 - dx * ARROW_LEN, tip.1 - dy * ARROW_LEN);
    let (nx, ny) = (-dy * ARROW_HALF, dx * ARROW_HALF);
    let mut builder = PathBuilder::fill();
    builder.move_to(at(origin, tip));
    builder.line_to(at(origin, (base.0 + nx, base.1 + ny)));
    builder.line_to(at(origin, (base.0 - nx, base.1 - ny)));
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
    base
}

fn cross_mark(window: &mut Window, origin: Point<Pixels>, (x, y): (f32, f32), color: Hsla) {
    let size = 4.0;
    stroke_line(
        window,
        origin,
        &[(x - size, y - size), (x + size, y + size)],
        1.4,
        false,
        color,
    );
    stroke_line(
        window,
        origin,
        &[(x - size, y + size), (x + size, y - size)],
        1.4,
        false,
        color,
    );
}

fn paint_edge(window: &mut Window, origin: Point<Pixels>, edge: &PlacedEdge, color: Hsla) {
    if edge.stroke == EdgeStroke::Invisible || edge.points.len() < 2 {
        return;
    }
    let mut points = edge.points.clone();
    let last = points.len() - 1;
    if edge.arrow_end {
        points[last] = arrow_head(window, origin, points[last], points[last - 1], color);
    }
    if edge.arrow_start {
        points[0] = arrow_head(window, origin, points[0], points[1], color);
    }
    let width = if edge.stroke == EdgeStroke::Thick {
        2.4
    } else {
        1.3
    };
    stroke_line(
        window,
        origin,
        &points,
        width,
        edge.stroke == EdgeStroke::Dotted,
        color,
    );
}

fn paint_flow(window: &mut Window, origin: Point<Pixels>, layout: &FlowLayout) {
    let color = edge_color();
    for edge in &layout.edges {
        paint_edge(window, origin, edge, color);
    }
    for node in layout
        .nodes
        .iter()
        .filter(|n| n.shape == NodeShape::Diamond)
    {
        let r = node.rect;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let corners = [(cx, r.y), (r.right(), cy), (cx, r.bottom()), (r.x, cy)];
        let tone = node_tone(node.status);
        let mut fill = PathBuilder::fill();
        fill.move_to(at(origin, corners[0]));
        for &corner in &corners[1..] {
            fill.line_to(at(origin, corner));
        }
        fill.close();
        if let Ok(path) = fill.build() {
            window.paint_path(path, tone.fill);
        }
        let mut outline = corners.to_vec();
        outline.push(corners[0]);
        outline.push(corners[1]);
        stroke_line(window, origin, &outline, 1.0, false, tone.border);
    }
}

// ---------------------------------------------------------------------------
// Sequence diagrams
// ---------------------------------------------------------------------------

fn sequence_content(layout: &SequenceLayout) -> Layers {
    let mut front: Vec<AnyElement> = layout
        .participants
        .iter()
        .map(|p| {
            placed(p.rect)
                .rounded(RADIUS_CHIP)
                .bg(theme::bg_hover())
                .border_1()
                .border_color(theme::text_muted().alpha(0.35))
                .text_size(px(NODE_FONT_PX))
                .line_height(px(NODE_LINE_PX))
                .text_color(theme::text_primary())
                .children(p.lines.iter().map(|line| text_line(line)))
                .into_any_element()
        })
        .collect();
    for row in &layout.rows {
        let element = match row {
            SequenceRow::Message { label, .. } | SequenceRow::SelfMessage { label, .. } => {
                label.as_ref().map(|label| {
                    placed(label.rect)
                        .text_size(px(EDGE_FONT_PX))
                        .line_height(px(EDGE_LINE_PX))
                        .text_color(theme::text_secondary())
                        .children(label.lines.iter().map(|line| text_line(line)))
                        .into_any_element()
                })
            }
            SequenceRow::Note(label) => Some(
                placed(label.rect)
                    .rounded(px(8.0))
                    .bg(theme::accent_amber().alpha(0.08))
                    .border_1()
                    .border_color(theme::accent_amber().alpha(0.3))
                    .text_size(px(EDGE_FONT_PX))
                    .line_height(px(EDGE_LINE_PX))
                    .text_color(theme::text_secondary())
                    .children(label.lines.iter().map(|line| text_line(line)))
                    .into_any_element(),
            ),
            SequenceRow::Section { label, .. } => Some(
                placed(label.rect)
                    .rounded(RADIUS_CHIP)
                    .bg(theme::bg_hover())
                    .text_size(px(EDGE_FONT_PX))
                    .line_height(px(EDGE_LINE_PX))
                    .text_color(theme::text_muted())
                    .children(label.lines.iter().map(|line| text_line(line)))
                    .into_any_element(),
            ),
        };
        front.extend(element);
    }
    (Vec::new(), front)
}

fn paint_message_end(
    window: &mut Window,
    origin: Point<Pixels>,
    arrow: SeqArrow,
    points: &mut [(f32, f32)],
    color: Hsla,
) {
    let last = points.len() - 1;
    match arrow {
        SeqArrow::Filled => {
            points[last] = arrow_head(window, origin, points[last], points[last - 1], color);
        }
        SeqArrow::Cross => cross_mark(window, origin, points[last], color),
        SeqArrow::Open => {}
    }
}

fn paint_sequence(window: &mut Window, origin: Point<Pixels>, layout: &SequenceLayout) {
    let color = edge_color();
    let lifeline = theme::text_muted().alpha(0.4);
    for p in &layout.participants {
        let x = p.center_x();
        stroke_line(
            window,
            origin,
            &[(x, layout.lifeline_top), (x, layout.lifeline_bottom)],
            1.0,
            true,
            lifeline,
        );
    }
    for row in &layout.rows {
        match row {
            SequenceRow::Message {
                from_x,
                to_x,
                y,
                dashed,
                arrow,
                ..
            } => {
                let mut points = [(*from_x, *y), (*to_x, *y)];
                paint_message_end(window, origin, *arrow, &mut points, color);
                stroke_line(window, origin, &points, 1.3, *dashed, color);
            }
            SequenceRow::SelfMessage {
                x,
                y,
                dashed,
                arrow,
                ..
            } => {
                let mut points = [
                    (*x, *y),
                    (x + SELF_LOOP_W, *y),
                    (x + SELF_LOOP_W, y + SELF_LOOP_H),
                    (*x, y + SELF_LOOP_H),
                ];
                paint_message_end(window, origin, *arrow, &mut points, color);
                stroke_line(window, origin, &points, 1.3, *dashed, color);
            }
            SequenceRow::Section { y, label } => {
                stroke_line(
                    window,
                    origin,
                    &[(label.rect.right(), *y), (layout.width - 10.0, *y)],
                    1.0,
                    true,
                    theme::border_subtle(),
                );
            }
            SequenceRow::Note(_) => {}
        }
    }
}
