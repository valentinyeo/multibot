//! Pixel layout for parsed Mermaid diagrams.
//!
//! Flowcharts and state diagrams use a small layered (Sugiyama-style) layout:
//! cycles are broken by a depth-first pass, nodes are layered by longest path,
//! long edges get placeholder points in the layers they cross, layers are
//! ordered by barycenters, and edges are routed as right-angle connectors
//! through the gaps between layers. Back edges run in their own lane outside
//! the nodes, so no connector crosses a card. Every step is linear or close to
//! it in the (capped) node and edge counts, and none of them can loop forever.
//!
//! Text is measured with a per-character width estimate instead of the font
//! system, so layout stays free of GPUI and runs on the markdown parse task.

use super::{
    Direction, EdgeStroke, FlowDiagram, NodeShape, NodeStatus, NotePlacement, SeqArrow, SeqItem,
    SequenceDiagram, node_status,
};
use std::collections::VecDeque;

pub(crate) const NODE_FONT_PX: f32 = 12.0;
pub(crate) const NODE_LINE_PX: f32 = 16.0;
pub(crate) const EDGE_FONT_PX: f32 = 11.0;
pub(crate) const EDGE_LINE_PX: f32 = 14.0;

const NODE_PAD_X: f32 = 14.0;
const NODE_PAD_Y: f32 = 9.0;
const NODE_TEXT_MAX: f32 = 176.0;
const DIAMOND_TEXT_MAX: f32 = 120.0;
const EDGE_TEXT_MAX: f32 = 150.0;
const LABEL_PAD_X: f32 = 6.0;
const LABEL_PAD_Y: f32 = 2.0;
const NODE_SEP: f32 = 22.0;
const DUMMY_SEP: f32 = 12.0;
const GROUP_SEP: f32 = 44.0;
const LAYER_GAP: f32 = 44.0;
const GROUP_LAYER_EXTRA: f32 = 20.0;
const ELBOW: f32 = 14.0;
const ARROW_ROOM: f32 = 14.0;
const BACK_EDGE_OUT: f32 = 6.0;
const LANE_FIRST: f32 = 20.0;
const GROUP_PAD: f32 = 12.0;
const GROUP_TITLE: f32 = 18.0;
const MARGIN: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn centered(cx: f32, cy: f32, w: f32, h: f32) -> Self {
        Self {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
        }
    }

    fn from_corners(a: (f32, f32), b: (f32, f32)) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            w: (a.0 - b.0).abs(),
            h: (a.1 - b.1).abs(),
        }
    }

    pub(crate) fn right(&self) -> f32 {
        self.x + self.w
    }

    pub(crate) fn bottom(&self) -> f32 {
        self.y + self.h
    }

    fn translate(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
    }
}

/// Grows to cover rectangles and points, for the final size of a drawing.
struct Extent {
    min: (f32, f32),
    max: (f32, f32),
}

impl Extent {
    fn new() -> Self {
        Self {
            min: (f32::MAX, f32::MAX),
            max: (f32::MIN, f32::MIN),
        }
    }

    fn point(&mut self, (x, y): (f32, f32)) {
        self.min = (self.min.0.min(x), self.min.1.min(y));
        self.max = (self.max.0.max(x), self.max.1.max(y));
    }

    fn rect(&mut self, rect: &Rect) {
        self.point((rect.x, rect.y));
        self.point((rect.right(), rect.bottom()));
    }

    /// The shift that puts the drawing at the margin, and the drawing's size.
    fn finish(&self) -> ((f32, f32), f32, f32) {
        if self.min.0 > self.max.0 {
            return ((MARGIN, MARGIN), 2.0 * MARGIN, 2.0 * MARGIN);
        }
        (
            (MARGIN - self.min.0, MARGIN - self.min.1),
            (self.max.0 - self.min.0 + 2.0 * MARGIN).ceil(),
            (self.max.1 - self.min.1 + 2.0 * MARGIN).ceil(),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TextBlock {
    pub lines: Vec<String>,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedLabel {
    pub rect: Rect,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedNode {
    pub rect: Rect,
    pub lines: Vec<String>,
    pub shape: NodeShape,
    pub status: Option<NodeStatus>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedEdge {
    pub points: Vec<(f32, f32)>,
    pub stroke: EdgeStroke,
    pub arrow_end: bool,
    pub arrow_start: bool,
    pub label: Option<PlacedLabel>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedGroup {
    pub rect: Rect,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowLayout {
    pub width: f32,
    pub height: f32,
    /// Outer groups first, so nested boxes draw on top.
    pub groups: Vec<PlacedGroup>,
    pub edges: Vec<PlacedEdge>,
    /// Same order as the diagram's nodes.
    pub nodes: Vec<PlacedNode>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedParticipant {
    pub rect: Rect,
    pub lines: Vec<String>,
}

impl PlacedParticipant {
    pub(crate) fn center_x(&self) -> f32 {
        self.rect.x + self.rect.w / 2.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SequenceRow {
    Message {
        from_x: f32,
        to_x: f32,
        y: f32,
        dashed: bool,
        arrow: SeqArrow,
        label: Option<PlacedLabel>,
    },
    /// A message to oneself: a small loop out to the right of the lifeline.
    SelfMessage {
        x: f32,
        y: f32,
        dashed: bool,
        arrow: SeqArrow,
        label: Option<PlacedLabel>,
    },
    Note(PlacedLabel),
    Section {
        y: f32,
        label: PlacedLabel,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SequenceLayout {
    pub width: f32,
    pub height: f32,
    pub participants: Vec<PlacedParticipant>,
    pub lifeline_top: f32,
    pub lifeline_bottom: f32,
    pub rows: Vec<SequenceRow>,
}

pub(crate) const SELF_LOOP_W: f32 = 28.0;
pub(crate) const SELF_LOOP_H: f32 = 14.0;

// ---------------------------------------------------------------------------
// Text measurement
// ---------------------------------------------------------------------------

fn char_width(c: char, font_px: f32) -> f32 {
    let em = match c {
        'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | 'I' | ' ' => 0.30,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '-' | '"' => 0.40,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.86,
        'A'..='Z' => 0.68,
        '0'..='9' => 0.58,
        c if c.is_ascii() => 0.56,
        c if u32::from(c) >= 0x1100 => 1.05,
        _ => 0.62,
    };
    em * font_px
}

pub(crate) fn text_width(text: &str, font_px: f32) -> f32 {
    text.chars().map(|c| char_width(c, font_px)).sum()
}

/// Word-wraps `text` to `max_width`, keeping explicit line breaks and
/// breaking words that alone are wider than a line.
pub(crate) fn text_block(text: &str, font_px: f32, line_px: f32, max_width: f32) -> TextBlock {
    let space = char_width(' ', font_px);
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut line_w = 0.0;
        for word in paragraph.split_whitespace() {
            let word_w = text_width(word, font_px);
            if !line.is_empty() && line_w + space + word_w > max_width {
                lines.push(std::mem::take(&mut line));
                line_w = 0.0;
            }
            if word_w > max_width {
                for c in word.chars() {
                    let c_w = char_width(c, font_px);
                    if !line.is_empty() && line_w + c_w > max_width {
                        lines.push(std::mem::take(&mut line));
                        line_w = 0.0;
                    }
                    line.push(c);
                    line_w += c_w;
                }
                continue;
            }
            if !line.is_empty() {
                line.push(' ');
                line_w += space;
            }
            line.push_str(word);
            line_w += word_w;
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    let width = lines
        .iter()
        .map(|line| text_width(line, font_px))
        .fold(0.0, f32::max)
        .ceil();
    let height = line_px * lines.len().max(1) as f32;
    TextBlock {
        lines,
        width,
        height,
    }
}

fn node_box(shape: NodeShape, label: &str) -> (f32, f32, Vec<String>) {
    match shape {
        NodeShape::Start => (16.0, 16.0, Vec::new()),
        NodeShape::End => (20.0, 20.0, Vec::new()),
        _ if label.trim().is_empty() => match shape {
            NodeShape::Diamond => (28.0, 28.0, Vec::new()),
            _ => (40.0, 12.0, Vec::new()),
        },
        NodeShape::Diamond => {
            // At the text's top and bottom edge the rhombus is (h - text) / h
            // of its full width, which must still fit the widest line.
            let text = text_block(label, NODE_FONT_PX, NODE_LINE_PX, DIAMOND_TEXT_MAX);
            let h = text.height + 30.0;
            let w = ((text.width + 12.0) * h / 30.0).max(h).ceil();
            (w, h, text.lines)
        }
        NodeShape::Circle => {
            let text = text_block(label, NODE_FONT_PX, NODE_LINE_PX, NODE_TEXT_MAX * 0.7);
            let d = (text.width + 24.0).max(text.height + 24.0).ceil();
            (d, d, text.lines)
        }
        NodeShape::Rect | NodeShape::Round | NodeShape::Stadium => {
            let text = text_block(label, NODE_FONT_PX, NODE_LINE_PX, NODE_TEXT_MAX);
            let w = (text.width + 2.0 * NODE_PAD_X).max(60.0).ceil();
            (w, text.height + 2.0 * NODE_PAD_Y, text.lines)
        }
    }
}

fn edge_label_block(label: &str) -> TextBlock {
    let mut block = text_block(label, EDGE_FONT_PX, EDGE_LINE_PX, EDGE_TEXT_MAX);
    block.width += 2.0 * LABEL_PAD_X;
    block.height += 2.0 * LABEL_PAD_Y;
    block
}

// ---------------------------------------------------------------------------
// Layered flow layout
// ---------------------------------------------------------------------------

/// A slot in a layer: a node, or a placeholder point of an edge that spans
/// several layers. Sizes are along the flow (`main`) and across it (`cross`).
struct Item {
    node: Option<usize>,
    layer: usize,
    main: f32,
    cross: f32,
    group: Option<usize>,
}

/// Marks the edges a depth-first walk finds closing a cycle, and returns the
/// order nodes were first reached in. Walks start at nodes nothing points to.
fn break_cycles(flow: &FlowDiagram, out: &[Vec<usize>]) -> (Vec<bool>, Vec<usize>) {
    let n = flow.nodes.len();
    let mut indegree = vec![0usize; n];
    for edge in flow.edges.iter().filter(|e| e.from != e.to) {
        indegree[edge.to] += 1;
    }
    let roots = (0..n).filter(|&v| indegree[v] == 0).chain(0..n);
    // 0 = unseen, 1 = on the walk's path, 2 = finished.
    let mut state = vec![0u8; n];
    let mut back = vec![false; flow.edges.len()];
    let mut order = Vec::with_capacity(n);
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for root in roots {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        order.push(root);
        stack.push((root, 0));
        while let Some(&(v, next)) = stack.last() {
            if let Some(&edge) = out[v].get(next) {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                let w = flow.edges[edge].to;
                match state[w] {
                    0 => {
                        state[w] = 1;
                        order.push(w);
                        stack.push((w, 0));
                    }
                    1 => back[edge] = true,
                    _ => {}
                }
            } else {
                state[v] = 2;
                stack.pop();
            }
        }
    }
    (back, order)
}

/// Longest-path layers over the forward edges, then sources move down next
/// to their nearest successor so a side input does not trail a long edge.
fn assign_layers(
    flow: &FlowDiagram,
    out: &[Vec<usize>],
    back: &[bool],
    order: &[usize],
) -> Vec<usize> {
    let n = flow.nodes.len();
    let mut indegree = vec![0usize; n];
    for (idx, edge) in flow.edges.iter().enumerate() {
        if !back[idx] {
            indegree[edge.to] += 1;
        }
    }
    let has_pred: Vec<bool> = indegree.iter().map(|&d| d > 0).collect();
    let mut queue: VecDeque<usize> = order
        .iter()
        .copied()
        .filter(|&v| indegree[v] == 0)
        .collect();
    let mut layer = vec![0usize; n];
    let mut topo = Vec::with_capacity(n);
    while let Some(v) = queue.pop_front() {
        topo.push(v);
        for &edge in out[v].iter().filter(|&&edge| !back[edge]) {
            let w = flow.edges[edge].to;
            layer[w] = layer[w].max(layer[v] + 1);
            indegree[w] -= 1;
            if indegree[w] == 0 {
                queue.push_back(w);
            }
        }
    }
    for &v in topo.iter().rev() {
        if has_pred[v] {
            continue;
        }
        if let Some(nearest) = out[v]
            .iter()
            .filter(|&&edge| !back[edge])
            .map(|&edge| layer[flow.edges[edge].to])
            .min()
        {
            layer[v] = nearest.saturating_sub(1);
        }
    }
    layer
}

/// For each node, its outermost subgraph: groups stay together in a layer.
fn outer_groups(flow: &FlowDiagram) -> Vec<Option<usize>> {
    let mut group = vec![None; flow.nodes.len()];
    for (idx, subgraph) in flow.subgraphs.iter().enumerate() {
        let mut root = idx;
        while let Some(parent) = flow.subgraphs[root].parent {
            root = parent;
        }
        for &node in &subgraph.nodes {
            group[node] = Some(root);
        }
    }
    group
}

fn order_layers(layers: &mut [Vec<usize>], preds: &[Vec<usize>], succs: &[Vec<usize>]) {
    let mut pos = vec![0.0f32; preds.len()];
    for layer in layers.iter() {
        for (k, &item) in layer.iter().enumerate() {
            pos[item] = k as f32;
        }
    }
    for sweep in 0..6 {
        let down = sweep % 2 == 0;
        let neighbors = if down { preds } else { succs };
        let range: Vec<usize> = if down {
            (1..layers.len()).collect()
        } else {
            (0..layers.len().saturating_sub(1)).rev().collect()
        };
        for k in range {
            let mut keyed: Vec<(f32, usize)> = layers[k]
                .iter()
                .map(|&item| {
                    let near = &neighbors[item];
                    let key = if near.is_empty() {
                        pos[item]
                    } else {
                        near.iter().map(|&j| pos[j]).sum::<f32>() / near.len() as f32
                    };
                    (key, item)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            layers[k] = keyed.into_iter().map(|(_, item)| item).collect();
            for (slot, &item) in layers[k].iter().enumerate() {
                pos[item] = slot as f32;
            }
        }
    }
}

/// Pulls each subgraph's members together where its first member sits.
fn gather_groups(layers: &mut [Vec<usize>], items: &[Item]) {
    for layer in layers.iter_mut() {
        let mut taken = vec![false; layer.len()];
        let mut out = Vec::with_capacity(layer.len());
        for a in 0..layer.len() {
            if taken[a] {
                continue;
            }
            let group = items[layer[a]].group;
            for b in a..layer.len() {
                if !taken[b] && (b == a || (group.is_some() && items[layer[b]].group == group)) {
                    taken[b] = true;
                    out.push(layer[b]);
                }
            }
        }
        *layer = out;
    }
}

fn separation(a: &Item, b: &Item) -> f32 {
    let gap = if a.node.is_none() || b.node.is_none() {
        DUMMY_SEP
    } else if a.group != b.group {
        GROUP_SEP
    } else {
        NODE_SEP
    };
    a.cross / 2.0 + b.cross / 2.0 + gap
}

/// Least-squares fit of `desired` under "nondecreasing" (pool adjacent violators).
fn isotonic(desired: &[f32]) -> Vec<f32> {
    let mut blocks: Vec<(f32, usize)> = Vec::with_capacity(desired.len());
    for &value in desired {
        blocks.push((value, 1));
        while blocks.len() >= 2 {
            let (sum2, n2) = blocks[blocks.len() - 1];
            let (sum1, n1) = blocks[blocks.len() - 2];
            if sum1 / n1 as f32 <= sum2 / n2 as f32 {
                break;
            }
            blocks.pop();
            if let Some(last) = blocks.last_mut() {
                *last = (sum1 + sum2, n1 + n2);
            }
        }
    }
    blocks
        .into_iter()
        .flat_map(|(sum, n)| std::iter::repeat_n(sum / n as f32, n))
        .collect()
}

/// Cross-axis centers: each layer packed and centered, then nudged toward its
/// neighbors in a few sweeps while keeping order and spacing.
fn place_cross(
    layers: &[Vec<usize>],
    items: &[Item],
    preds: &[Vec<usize>],
    succs: &[Vec<usize>],
) -> Vec<f32> {
    let mut center = vec![0.0f32; items.len()];
    let mut offsets: Vec<Vec<f32>> = Vec::with_capacity(layers.len());
    let mut totals = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut offset = Vec::with_capacity(layer.len());
        let mut at = 0.0;
        for (k, &item) in layer.iter().enumerate() {
            if k > 0 {
                at += separation(&items[layer[k - 1]], &items[item]);
            }
            offset.push(at);
        }
        let total = match (layer.first(), layer.last()) {
            (Some(&first), Some(&last)) => at + items[first].cross / 2.0 + items[last].cross / 2.0,
            _ => 0.0,
        };
        offsets.push(offset);
        totals.push(total);
    }
    let widest = totals.iter().copied().fold(0.0, f32::max);
    for (k, layer) in layers.iter().enumerate() {
        let Some(&first) = layer.first() else {
            continue;
        };
        let start = (widest - totals[k]) / 2.0 + items[first].cross / 2.0;
        for (slot, &item) in layer.iter().enumerate() {
            center[item] = start + offsets[k][slot];
        }
    }
    for sweep in 0..3 {
        let down = sweep % 2 == 0;
        let neighbors = if down { preds } else { succs };
        let range: Vec<usize> = if down {
            (1..layers.len()).collect()
        } else {
            (0..layers.len().saturating_sub(1)).rev().collect()
        };
        for k in range {
            let shifted: Vec<f32> = layers[k]
                .iter()
                .enumerate()
                .map(|(slot, &item)| {
                    let near = &neighbors[item];
                    let desired = if near.is_empty() {
                        center[item]
                    } else {
                        near.iter().map(|&j| center[j]).sum::<f32>() / near.len() as f32
                    };
                    desired - offsets[k][slot]
                })
                .collect();
            for ((slot, &item), fitted) in layers[k].iter().enumerate().zip(isotonic(&shifted)) {
                center[item] = fitted + offsets[k][slot];
            }
        }
    }
    center
}

fn subgraph_heights(flow: &FlowDiagram) -> Vec<usize> {
    let mut height = vec![0usize; flow.subgraphs.len()];
    for idx in (0..flow.subgraphs.len()).rev() {
        if let Some(parent) = flow.subgraphs[idx].parent {
            height[parent] = height[parent].max(height[idx] + 1);
        }
    }
    height
}

fn subgraph_depth(flow: &FlowDiagram, mut idx: usize) -> usize {
    let mut depth = 0;
    while let Some(parent) = flow.subgraphs[idx].parent {
        depth += 1;
        idx = parent;
    }
    depth
}

pub(crate) fn layout_flow(flow: &FlowDiagram) -> FlowLayout {
    let n = flow.nodes.len();
    let horizontal = matches!(flow.direction, Direction::LeftRight | Direction::RightLeft);
    let along = |w: f32, h: f32| if horizontal { (w, h) } else { (h, w) };

    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (idx, edge) in flow.edges.iter().enumerate() {
        out[edge.from].push(idx);
    }
    let (back, order) = break_cycles(flow, &out);
    let layer_of = assign_layers(flow, &out, &back, &order);
    let groups = outer_groups(flow);
    let boxes: Vec<(f32, f32, Vec<String>)> = flow
        .nodes
        .iter()
        .map(|node| node_box(node.shape, &node.label))
        .collect();

    let mut items: Vec<Item> = (0..n)
        .map(|v| {
            let (main, cross) = along(boxes[v].0, boxes[v].1);
            Item {
                node: Some(v),
                layer: layer_of[v],
                main,
                cross,
                group: groups[v],
            }
        })
        .collect();
    let mut chains: Vec<Option<Vec<usize>>> = Vec::with_capacity(flow.edges.len());
    for (idx, edge) in flow.edges.iter().enumerate() {
        if back[idx] {
            chains.push(None);
            continue;
        }
        let mut chain = vec![edge.from];
        for layer in layer_of[edge.from] + 1..layer_of[edge.to] {
            items.push(Item {
                node: None,
                layer,
                main: 0.0,
                cross: 0.0,
                group: None,
            });
            chain.push(items.len() - 1);
        }
        chain.push(edge.to);
        chains.push(Some(chain));
    }

    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); items.len()];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); items.len()];
    for chain in chains.iter().flatten() {
        for pair in chain.windows(2) {
            succs[pair[0]].push(pair[1]);
            preds[pair[1]].push(pair[0]);
        }
    }
    let layer_count = layer_of.iter().max().map_or(1, |&max| max + 1);
    let mut rank = vec![0usize; n];
    for (at, &v) in order.iter().enumerate() {
        rank[v] = at;
    }
    let mut initial: Vec<usize> = (0..items.len()).collect();
    initial.sort_by_key(|&item| items[item].node.map_or(n + item, |v| rank[v]));
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); layer_count];
    for item in initial {
        layers[items[item].layer].push(item);
    }
    order_layers(&mut layers, &preds, &succs);
    gather_groups(&mut layers, &items);
    let cross = place_cross(&layers, &items, &preds, &succs);

    // Along the flow: each layer is as deep as its deepest node, and each gap
    // is wide enough for the labels that sit in it.
    let depth: Vec<f32> = layers
        .iter()
        .map(|layer| {
            layer
                .iter()
                .map(|&item| items[item].main)
                .fold(0.0, f32::max)
        })
        .collect();
    let labels: Vec<Option<TextBlock>> = flow
        .edges
        .iter()
        .map(|edge| edge.label.as_deref().map(edge_label_block))
        .collect();
    let base_gap = LAYER_GAP
        + if flow.subgraphs.is_empty() {
            0.0
        } else {
            GROUP_LAYER_EXTRA
        };
    let mut gaps = vec![base_gap; layer_count];
    for (chain, label) in chains.iter().zip(&labels) {
        if let (Some(chain), Some(label)) = (chain, label) {
            let before = items[chain[chain.len() - 2]].layer;
            let (label_main, _) = along(label.width, label.height);
            gaps[before] = gaps[before].max(label_main + ELBOW + 2.0 * ARROW_ROOM);
        }
    }
    let mut start = vec![0.0f32; layer_count];
    for k in 1..layer_count {
        start[k] = start[k - 1] + depth[k - 1] + gaps[k - 1];
    }
    let mid = |item: usize| start[items[item].layer] + depth[items[item].layer] / 2.0;
    let near_side = |item: usize| mid(item) - items[item].main / 2.0;
    let far_side = |item: usize| mid(item) + items[item].main / 2.0;

    // Sources leaving the same layer turn at slightly different points so
    // their connectors do not run on top of each other.
    let mut elbow = vec![0.0f32; items.len()];
    for (k, layer) in layers.iter().enumerate() {
        let sources: Vec<usize> = layer
            .iter()
            .copied()
            .filter(|&item| !succs[item].is_empty())
            .collect();
        let spread = (gaps[k] * 0.25 / sources.len().max(1) as f32).min(6.0);
        for (slot, &item) in sources.iter().enumerate() {
            elbow[item] = start[k] + depth[k] + ELBOW + spread * slot as f32;
        }
    }

    let cross_max = items
        .iter()
        .enumerate()
        .map(|(item, it)| cross[item] + it.cross / 2.0)
        .fold(f32::MIN, f32::max);
    let back_labels = flow
        .edges
        .iter()
        .enumerate()
        .any(|(idx, edge)| back[idx] && edge.label.is_some());
    let lane_step = if back_labels { 26.0 } else { 12.0 };

    // Everything below is in (along, across) coordinates; map turns it into
    // screen pixels for the diagram's direction.
    let map = |(m, c): (f32, f32)| match flow.direction {
        Direction::LeftRight => (m, c),
        Direction::RightLeft => (-m, c),
        Direction::TopDown => (c, m),
        Direction::BottomUp => (c, -m),
    };
    let map_label = |center: (f32, f32), block: &TextBlock| PlacedLabel {
        rect: {
            let (x, y) = map(center);
            Rect::centered(x, y, block.width, block.height)
        },
        lines: block.lines.clone(),
    };

    let mut lane = 0usize;
    let mut edges = Vec::with_capacity(flow.edges.len());
    for (idx, edge) in flow.edges.iter().enumerate() {
        let (points, label_at) = match &chains[idx] {
            Some(chain) => {
                let first = chain[0];
                let last = chain[chain.len() - 1];
                let mut points = vec![(far_side(first), cross[first])];
                for pair in chain.windows(2) {
                    let turn = elbow[pair[0]];
                    points.push((turn, cross[pair[0]]));
                    points.push((turn, cross[pair[1]]));
                }
                let end = (near_side(last), cross[last]);
                let turn = elbow[chain[chain.len() - 2]];
                points.push(end);
                (points, ((turn + end.0) / 2.0, end.1))
            }
            None => {
                let (from, to) = (edge.from, edge.to);
                let lane_c = cross_max + LANE_FIRST + lane_step * lane as f32;
                lane += 1;
                let out_m = start[items[from].layer] + depth[items[from].layer] + BACK_EDGE_OUT;
                let in_m = start[items[to].layer] - BACK_EDGE_OUT;
                let points = vec![
                    (far_side(from), cross[from]),
                    (out_m, cross[from]),
                    (out_m, lane_c),
                    (in_m, lane_c),
                    (in_m, cross[to]),
                    (near_side(to), cross[to]),
                ];
                (points, ((out_m + in_m) / 2.0, lane_c))
            }
        };
        edges.push(PlacedEdge {
            points: simplify(points.into_iter().map(&map).collect()),
            stroke: edge.stroke,
            arrow_end: edge.arrow_end,
            arrow_start: edge.arrow_start,
            label: labels[idx].as_ref().map(|block| map_label(label_at, block)),
        });
    }

    let mut nodes: Vec<PlacedNode> = flow
        .nodes
        .iter()
        .enumerate()
        .map(|(v, node)| {
            let half_cross = items[v].cross / 2.0;
            PlacedNode {
                rect: Rect::from_corners(
                    map((near_side(v), cross[v] - half_cross)),
                    map((far_side(v), cross[v] + half_cross)),
                ),
                lines: boxes[v].2.clone(),
                shape: node.shape,
                status: node_status(&node.label),
            }
        })
        .collect();

    let heights = subgraph_heights(flow);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); flow.subgraphs.len()];
    for (idx, subgraph) in flow.subgraphs.iter().enumerate() {
        for &node in &subgraph.nodes {
            let mut group = Some(idx);
            while let Some(g) = group {
                members[g].push(node);
                group = flow.subgraphs[g].parent;
            }
        }
    }
    let mut placed_groups: Vec<(usize, PlacedGroup)> = Vec::new();
    for (idx, subgraph) in flow.subgraphs.iter().enumerate() {
        let mut extent = Extent::new();
        for &node in &members[idx] {
            extent.rect(&nodes[node].rect);
        }
        if members[idx].is_empty() {
            continue;
        }
        let pad = GROUP_PAD * (1 + heights[idx]) as f32;
        let title = if subgraph.title.is_empty() {
            0.0
        } else {
            GROUP_TITLE
        };
        placed_groups.push((
            subgraph_depth(flow, idx),
            PlacedGroup {
                rect: Rect {
                    x: extent.min.0 - pad,
                    y: extent.min.1 - pad - title,
                    w: extent.max.0 - extent.min.0 + 2.0 * pad,
                    h: extent.max.1 - extent.min.1 + 2.0 * pad + title,
                },
                title: subgraph.title.clone(),
            },
        ));
    }
    placed_groups.sort_by_key(|(depth, _)| *depth);
    let mut groups: Vec<PlacedGroup> = placed_groups.into_iter().map(|(_, g)| g).collect();

    let mut extent = Extent::new();
    for node in &nodes {
        extent.rect(&node.rect);
    }
    for group in &groups {
        extent.rect(&group.rect);
    }
    for edge in &edges {
        for &point in &edge.points {
            extent.point(point);
        }
        if let Some(label) = &edge.label {
            extent.rect(&label.rect);
        }
    }
    let ((dx, dy), width, height) = extent.finish();
    for node in &mut nodes {
        node.rect.translate(dx, dy);
    }
    for group in &mut groups {
        group.rect.translate(dx, dy);
    }
    for edge in &mut edges {
        for point in &mut edge.points {
            *point = (point.0 + dx, point.1 + dy);
        }
        if let Some(label) = &mut edge.label {
            label.rect.translate(dx, dy);
        }
    }
    FlowLayout {
        width,
        height,
        groups,
        edges,
        nodes,
    }
}

/// Drops repeated points and the middle of straight runs.
fn simplify(points: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for point in points {
        if out
            .last()
            .is_some_and(|last| (last.0 - point.0).abs() < 0.01 && (last.1 - point.1).abs() < 0.01)
        {
            continue;
        }
        if out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            let straight = ((a.0 - b.0).abs() < 0.01 && (b.0 - point.0).abs() < 0.01)
                || ((a.1 - b.1).abs() < 0.01 && (b.1 - point.1).abs() < 0.01);
            if straight {
                out.pop();
            }
        }
        out.push(point);
    }
    out
}

// ---------------------------------------------------------------------------
// Sequence layout
// ---------------------------------------------------------------------------

const PARTICIPANT_MIN_W: f32 = 84.0;
const PARTICIPANT_SPACING: f32 = 120.0;
const MESSAGE_TEXT_MAX: f32 = 240.0;
const NOTE_TEXT_MAX: f32 = 200.0;

/// Moves participant `hi` and everyone after it right until lifelines `lo`
/// and `hi` are at least `need` apart. Earlier gaps never shrink, so one pass is enough.
fn widen(centers: &mut [f32], lo: usize, hi: usize, need: f32) {
    let have = centers[hi] - centers[lo];
    if have < need {
        for center in &mut centers[hi..] {
            *center += need - have;
        }
    }
}

pub(crate) fn layout_sequence(sequence: &SequenceDiagram) -> SequenceLayout {
    let heads: Vec<TextBlock> = sequence
        .participants
        .iter()
        .map(|p| text_block(&p.label, NODE_FONT_PX, NODE_LINE_PX, 150.0))
        .collect();
    let widths: Vec<f32> = heads
        .iter()
        .map(|b| (b.width + 28.0).max(PARTICIPANT_MIN_W).ceil())
        .collect();
    let head_h = heads.iter().map(|b| b.height).fold(0.0, f32::max) + 16.0;
    let count = heads.len();

    let mut centers = vec![0.0f32; count];
    for i in 1..count {
        centers[i] = centers[i - 1]
            + (widths[i - 1] / 2.0 + widths[i] / 2.0 + 24.0).max(PARTICIPANT_SPACING);
    }
    let blocks: Vec<Option<TextBlock>> = sequence
        .items
        .iter()
        .map(|item| match item {
            SeqItem::Message { text, .. } if !text.is_empty() => Some(text_block(
                text,
                EDGE_FONT_PX,
                EDGE_LINE_PX,
                MESSAGE_TEXT_MAX,
            )),
            SeqItem::Message { .. } => None,
            SeqItem::Note { text, .. } => {
                Some(text_block(text, EDGE_FONT_PX, EDGE_LINE_PX, NOTE_TEXT_MAX))
            }
            SeqItem::Section { label } => Some(text_block(
                label,
                EDGE_FONT_PX,
                EDGE_LINE_PX,
                MESSAGE_TEXT_MAX,
            )),
        })
        .collect();
    for (item, block) in sequence.items.iter().zip(&blocks) {
        let label_w = block.as_ref().map_or(0.0, |b| b.width);
        match *item {
            SeqItem::Message { from, to, .. } if from != to => {
                widen(&mut centers, from.min(to), from.max(to), label_w + 36.0);
            }
            SeqItem::Message { from, .. } if from + 1 < count => {
                widen(&mut centers, from, from + 1, label_w + SELF_LOOP_W + 24.0);
            }
            SeqItem::Note {
                placement: NotePlacement::Right,
                from,
                ..
            } if from + 1 < count => {
                widen(&mut centers, from, from + 1, label_w + 40.0);
            }
            SeqItem::Note {
                placement: NotePlacement::Left,
                from,
                ..
            } if from > 0 => {
                widen(&mut centers, from - 1, from, label_w + 40.0);
            }
            _ => {}
        }
    }

    let participants: Vec<PlacedParticipant> = heads
        .into_iter()
        .zip(&widths)
        .zip(&centers)
        .map(|((head, &w), &center)| PlacedParticipant {
            rect: Rect::centered(center, head_h / 2.0, w, head_h),
            lines: head.lines,
        })
        .collect();
    let left = participants.first().map_or(0.0, |p| p.rect.x);

    let mut rows = Vec::with_capacity(sequence.items.len());
    let mut y = head_h + 14.0;
    for (item, block) in sequence.items.iter().zip(blocks) {
        match item {
            SeqItem::Message {
                from,
                to,
                dashed,
                arrow,
                ..
            } => {
                let label_h = block.as_ref().map_or(0.0, |b| b.height);
                let line_y = y + label_h + 5.0;
                let (from_x, to_x) = (centers[*from], centers[*to]);
                if from == to {
                    let label = block.map(|b| PlacedLabel {
                        rect: Rect {
                            x: from_x + 6.0,
                            y,
                            w: b.width,
                            h: b.height,
                        },
                        lines: b.lines,
                    });
                    rows.push(SequenceRow::SelfMessage {
                        x: from_x,
                        y: line_y,
                        dashed: *dashed,
                        arrow: *arrow,
                        label,
                    });
                    y = line_y + SELF_LOOP_H + 16.0;
                } else {
                    let label = block.map(|b| PlacedLabel {
                        rect: Rect::centered(
                            (from_x + to_x) / 2.0,
                            y + b.height / 2.0,
                            b.width,
                            b.height,
                        ),
                        lines: b.lines,
                    });
                    rows.push(SequenceRow::Message {
                        from_x,
                        to_x,
                        y: line_y,
                        dashed: *dashed,
                        arrow: *arrow,
                        label,
                    });
                    y = line_y + 16.0;
                }
            }
            SeqItem::Note {
                placement,
                from,
                to,
                ..
            } => {
                let Some(b) = block else { continue };
                let (a, z) = (
                    centers[*from].min(centers[*to]),
                    centers[*from].max(centers[*to]),
                );
                let h = b.height + 12.0;
                let w = match placement {
                    NotePlacement::Over => (b.width + 20.0).max(z - a + 40.0),
                    _ => b.width + 20.0,
                };
                let x = match placement {
                    NotePlacement::Over => (a + z) / 2.0 - w / 2.0,
                    NotePlacement::Right => a + 10.0,
                    NotePlacement::Left => a - 10.0 - w,
                };
                rows.push(SequenceRow::Note(PlacedLabel {
                    rect: Rect { x, y, w, h },
                    lines: b.lines,
                }));
                y += h + 12.0;
            }
            SeqItem::Section { .. } => {
                let Some(b) = block else { continue };
                let h = b.height + 4.0;
                rows.push(SequenceRow::Section {
                    y: y + h / 2.0,
                    label: PlacedLabel {
                        rect: Rect {
                            x: left,
                            y,
                            w: b.width + 16.0,
                            h,
                        },
                        lines: b.lines,
                    },
                });
                y += h + 10.0;
            }
        }
    }
    let lifeline_bottom = y.max(head_h + 24.0);

    let mut extent = Extent::new();
    for p in &participants {
        extent.rect(&p.rect);
    }
    extent.point((left, lifeline_bottom));
    for row in &rows {
        match row {
            SequenceRow::Message { label, .. } => {
                if let Some(label) = label {
                    extent.rect(&label.rect);
                }
            }
            SequenceRow::SelfMessage { x, y, label, .. } => {
                extent.point((x + SELF_LOOP_W, y + SELF_LOOP_H));
                if let Some(label) = label {
                    extent.rect(&label.rect);
                }
            }
            SequenceRow::Note(label) | SequenceRow::Section { label, .. } => {
                extent.rect(&label.rect)
            }
        }
    }
    let ((dx, dy), width, height) = extent.finish();
    let mut participants = participants;
    for p in &mut participants {
        p.rect.translate(dx, dy);
    }
    for row in &mut rows {
        match row {
            SequenceRow::Message {
                from_x,
                to_x,
                y,
                label,
                ..
            } => {
                *from_x += dx;
                *to_x += dx;
                *y += dy;
                if let Some(label) = label {
                    label.rect.translate(dx, dy);
                }
            }
            SequenceRow::SelfMessage { x, y, label, .. } => {
                *x += dx;
                *y += dy;
                if let Some(label) = label {
                    label.rect.translate(dx, dy);
                }
            }
            SequenceRow::Note(label) => label.rect.translate(dx, dy),
            SequenceRow::Section { y, label } => {
                *y += dy;
                label.rect.translate(dx, dy);
            }
        }
    }
    SequenceLayout {
        width,
        height,
        participants,
        lifeline_top: head_h + dy,
        lifeline_bottom: lifeline_bottom + dy,
        rows,
    }
}
