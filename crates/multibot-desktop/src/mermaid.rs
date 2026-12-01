//! Mermaid diagrams in chat, drawn natively with no browser engine.
//!
//! This module parses the subset agents write (`flowchart`/`graph`,
//! `stateDiagram`, `sequenceDiagram`) into plain data, and `mermaid_layout.rs`
//! places it in pixels. Nothing here touches GPUI: the markdown parser calls
//! [`prepare`] on a background task and `chat_mermaid.rs` draws the result.
//! Anything outside the subset returns `None`, so the chat keeps showing the
//! ordinary code block.

use std::collections::HashMap;

#[path = "mermaid_layout.rs"]
mod layout;
pub(crate) use layout::*;

const MAX_SOURCE_BYTES: usize = 32 * 1024;
const MAX_NODES: usize = 150;
const MAX_EDGES: usize = 300;
const MAX_SUBGRAPHS: usize = 40;
const MAX_PARTICIPANTS: usize = 24;
const MAX_SEQUENCE_ITEMS: usize = 250;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    LeftRight,
    RightLeft,
    TopDown,
    BottomUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeShape {
    Rect,
    Round,
    Stadium,
    Circle,
    Diamond,
    /// The filled dot of a state diagram's `[*]` start.
    Start,
    /// The ringed dot of a state diagram's `[*]` end.
    End,
}

/// Progress hints agents put in step labels, such as `Ship it (now)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeStatus {
    Done,
    Now,
    Next,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EdgeStroke {
    Solid,
    Dotted,
    Thick,
    /// `~~~`: shapes the layout but is not drawn.
    Invisible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowKind {
    Flowchart,
    State,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: NodeShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlowEdge {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub stroke: EdgeStroke,
    pub arrow_end: bool,
    pub arrow_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Subgraph {
    pub title: String,
    /// Nodes declared directly inside this subgraph, not in a nested one.
    pub nodes: Vec<usize>,
    /// Always a lower index than this subgraph.
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlowDiagram {
    pub kind: FlowKind,
    pub direction: Direction,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub subgraphs: Vec<Subgraph>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Participant {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeqArrow {
    Filled,
    Open,
    Cross,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotePlacement {
    Left,
    Right,
    Over,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SeqItem {
    Message {
        from: usize,
        to: usize,
        text: String,
        dashed: bool,
        arrow: SeqArrow,
    },
    Note {
        placement: NotePlacement,
        from: usize,
        to: usize,
        text: String,
    },
    /// `loop`, `alt`, `else`, `opt`, `par` and friends, shown as a divider.
    Section { label: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SequenceDiagram {
    pub participants: Vec<Participant>,
    pub items: Vec<SeqItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Diagram {
    Flow(FlowDiagram),
    Sequence(SequenceDiagram),
}

impl Diagram {
    pub(crate) fn title(&self) -> &'static str {
        match self {
            Diagram::Flow(flow) if flow.kind == FlowKind::State => "State",
            Diagram::Flow(_) => "Flowchart",
            Diagram::Sequence(_) => "Sequence",
        }
    }
}

/// A parsed diagram, already laid out, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PreparedDiagram {
    pub title: &'static str,
    pub body: DiagramBody,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DiagramBody {
    /// A straight left-to-right pipeline; drawn as wrapping cards so long
    /// step lists fit the bubble without sideways scrolling.
    Chain(Vec<ChainStep>),
    Flow(FlowLayout),
    Sequence(SequenceLayout),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChainStep {
    pub label: String,
    pub status: Option<NodeStatus>,
    /// The link arriving at this step; `None` for the first step.
    pub link: Option<ChainLink>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChainLink {
    pub label: Option<String>,
    pub stroke: EdgeStroke,
}

/// Parses and lays out a Mermaid source, or `None` when the chat should show
/// the plain code block instead.
pub(crate) fn prepare(source: &str) -> Option<PreparedDiagram> {
    let diagram = parse(source)?;
    let body = match &diagram {
        Diagram::Flow(flow) => match chain_steps(flow) {
            Some(steps) => DiagramBody::Chain(steps),
            None => DiagramBody::Flow(layout_flow(flow)),
        },
        Diagram::Sequence(sequence) => DiagramBody::Sequence(layout_sequence(sequence)),
    };
    Some(PreparedDiagram {
        title: diagram.title(),
        body,
    })
}

/// Whether a fenced block's source ends with its closing fence. A block still
/// streaming in has none yet and stays a code block until it closes.
pub(crate) fn fence_is_closed(fenced: &str) -> bool {
    let lines: Vec<&str> = fenced
        .lines()
        .map(strip_container_prefix)
        .filter(|line| !line.is_empty())
        .collect();
    let (Some(open), Some(close)) = (lines.first(), lines.last()) else {
        return false;
    };
    if lines.len() < 2 {
        return false;
    }
    let Some(marker @ ('`' | '~')) = open.chars().next() else {
        return false;
    };
    let open_len = open.chars().take_while(|&c| c == marker).count();
    close.chars().all(|c| c == marker) && close.chars().count() >= open_len
}

fn strip_container_prefix(line: &str) -> &str {
    line.trim_start_matches(|c: char| c == '>' || c.is_whitespace())
        .trim_end()
}

pub(crate) fn node_status(label: &str) -> Option<NodeStatus> {
    let lower = label.to_lowercase();
    if lower.contains("(blocked)") || lower.contains("(failed)") {
        Some(NodeStatus::Blocked)
    } else if lower.contains("(now)") || lower.contains("(in progress)") {
        Some(NodeStatus::Now)
    } else if lower.contains("(done)") {
        Some(NodeStatus::Done)
    } else if lower.contains("(next)") {
        Some(NodeStatus::Next)
    } else {
        None
    }
}

pub(crate) fn parse(source: &str) -> Option<Diagram> {
    if source.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let lines = meaningful_lines(source);
    let (header, body) = lines.split_first()?;
    let (keyword, rest) = split_word(header);
    match keyword.trim_end_matches(';') {
        "flowchart" | "graph" => parse_flowchart(rest, body).map(Diagram::Flow),
        "stateDiagram" | "stateDiagram-v2" if rest.is_empty() => {
            parse_state(body).map(Diagram::Flow)
        }
        "sequenceDiagram" if rest.is_empty() => parse_sequence(body).map(Diagram::Sequence),
        _ => None,
    }
}

/// Trimmed, non-empty lines without `%%` comments or YAML front matter.
fn meaningful_lines(source: &str) -> Vec<&str> {
    let mut lines = source.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut out = Vec::new();
    let mut first = lines.next();
    if first == Some("---") {
        if !lines.by_ref().any(|line| line == "---") {
            return out;
        }
        first = lines.next();
    }
    for line in first.into_iter().chain(lines) {
        if !line.starts_with("%%") {
            out.push(line);
        }
    }
    out
}

fn split_word(s: &str) -> (&str, &str) {
    match s.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (s, ""),
    }
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn parse_direction(word: &str) -> Option<Direction> {
    match word
        .trim()
        .trim_end_matches(';')
        .to_ascii_uppercase()
        .as_str()
    {
        "" | "TD" | "TB" => Some(Direction::TopDown),
        "LR" => Some(Direction::LeftRight),
        "RL" => Some(Direction::RightLeft),
        "BT" => Some(Direction::BottomUp),
        _ => None,
    }
}

/// Cleans a label: quotes, `<br>`, simple tags, entities and `**` go away.
fn clean_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let quoted = trimmed.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    let ticked = trimmed.strip_prefix('`').and_then(|t| t.strip_suffix('`'));
    let text = quoted.or(ticked).unwrap_or(trimmed);
    let text = strip_simple_tags(text)
        .replace("#quot;", "\"")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("**", "");
    text.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_simple_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let tag = after
            .find('>')
            .filter(|&close| close <= 12)
            .and_then(|close| simple_tag_name(&after[..close]).map(|name| (close, name)));
        match tag {
            Some((close, name)) => {
                if name.eq_ignore_ascii_case("br") {
                    out.push('\n');
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn simple_tag_name(inner: &str) -> Option<&str> {
    let name = inner
        .trim()
        .trim_start_matches('/')
        .trim_end_matches('/')
        .trim();
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic())).then_some(name)
}

/// Splits on `;` outside quotes and brackets; drops empty statements.
fn split_statements(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quoted, mut start) = (0i32, false, 0);
    for (at, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '[' | '(' | '{' if !quoted => depth += 1,
            ']' | ')' | '}' if !quoted => depth -= 1,
            ';' if !quoted && depth <= 0 => {
                out.push(line[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(line[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

struct Cursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn is_done(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek_nth(&self, n: usize) -> Option<char> {
        self.rest().chars().nth(n)
    }

    fn bump(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }

    fn eat(&mut self, s: &str) -> bool {
        let found = self.rest().starts_with(s);
        if found {
            self.pos += s.len();
        }
        found
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    fn take_while(&mut self, keep: impl Fn(char) -> bool) -> &'a str {
        let start = self.pos;
        while self.peek().is_some_and(&keep) {
            self.bump();
        }
        &self.src[start..self.pos]
    }
}

struct Link {
    label: Option<String>,
    stroke: EdgeStroke,
    arrow_end: bool,
    arrow_start: bool,
}

struct FlowBuilder {
    kind: FlowKind,
    direction: Direction,
    default_shape: NodeShape,
    nodes: Vec<FlowNode>,
    member: Vec<Option<usize>>,
    index: HashMap<String, usize>,
    edges: Vec<FlowEdge>,
    subgraphs: Vec<Subgraph>,
    stack: Vec<usize>,
    /// State diagrams: composite state node -> the subgraph it opened.
    composites: HashMap<usize, usize>,
}

impl FlowBuilder {
    fn new(kind: FlowKind, direction: Direction) -> Self {
        Self {
            kind,
            direction,
            default_shape: match kind {
                FlowKind::Flowchart => NodeShape::Rect,
                FlowKind::State => NodeShape::Round,
            },
            nodes: Vec::new(),
            member: Vec::new(),
            index: HashMap::new(),
            edges: Vec::new(),
            subgraphs: Vec::new(),
            stack: Vec::new(),
            composites: HashMap::new(),
        }
    }

    fn node_ref(&mut self, id: &str, def: Option<(String, NodeShape)>) -> Option<usize> {
        let idx = match self.index.get(id) {
            Some(&idx) => idx,
            None => {
                if self.nodes.len() >= MAX_NODES {
                    return None;
                }
                self.nodes.push(FlowNode {
                    id: id.to_string(),
                    label: id.to_string(),
                    shape: self.default_shape,
                });
                self.member.push(None);
                self.index.insert(id.to_string(), self.nodes.len() - 1);
                self.nodes.len() - 1
            }
        };
        if let Some((label, shape)) = def {
            self.nodes[idx].label = label;
            self.nodes[idx].shape = shape;
        }
        if self.member[idx].is_none() {
            self.member[idx] = self.stack.last().copied();
        }
        Some(idx)
    }

    fn push_edge(&mut self, from: usize, to: usize, link: &Link) -> Option<()> {
        if self.edges.len() >= MAX_EDGES {
            return None;
        }
        self.edges.push(FlowEdge {
            from,
            to,
            label: link.label.clone(),
            stroke: link.stroke,
            arrow_end: link.arrow_end,
            arrow_start: link.arrow_start,
        });
        Some(())
    }

    fn open_subgraph(&mut self, title: String) -> Option<usize> {
        if self.subgraphs.len() >= MAX_SUBGRAPHS {
            return None;
        }
        self.subgraphs.push(Subgraph {
            title,
            nodes: Vec::new(),
            parent: self.stack.last().copied(),
        });
        let idx = self.subgraphs.len() - 1;
        self.stack.push(idx);
        Some(idx)
    }

    fn finish(mut self) -> Option<FlowDiagram> {
        if self.nodes.is_empty() {
            return None;
        }
        for (node, group) in self.member.iter().enumerate() {
            if let Some(group) = *group {
                self.subgraphs[group].nodes.push(node);
            }
        }
        Some(FlowDiagram {
            kind: self.kind,
            direction: self.direction,
            nodes: self.nodes,
            edges: self.edges,
            subgraphs: self.subgraphs,
        })
    }

    // ---- flowchart ----

    fn flow_statement(&mut self, stmt: &str) -> Option<()> {
        let (word, rest) = split_word(stmt);
        match word {
            "subgraph" => return self.open_subgraph(subgraph_title(rest)).map(|_| ()),
            "end" if rest.is_empty() => {
                self.stack.pop();
                return Some(());
            }
            "classDef" | "class" | "style" | "linkStyle" | "click" | "direction" | "title"
            | "accTitle" | "accTitle:" | "accDescr" | "accDescr:" => return Some(()),
            _ => {}
        }
        let mut cur = Cursor::new(stmt);
        let mut prev = self.node_group(&mut cur)?;
        loop {
            cur.skip_ws();
            if cur.is_done() {
                return Some(());
            }
            let link = parse_link(&mut cur)?;
            cur.skip_ws();
            let next = self.node_group(&mut cur)?;
            for &from in &prev {
                for &to in &next {
                    self.push_edge(from, to, &link)?;
                }
            }
            prev = next;
        }
    }

    fn node_group(&mut self, cur: &mut Cursor<'_>) -> Option<Vec<usize>> {
        let mut nodes = vec![self.flow_node(cur)?];
        loop {
            let save = cur.pos;
            cur.skip_ws();
            if cur.eat("&") {
                cur.skip_ws();
                nodes.push(self.flow_node(cur)?);
            } else {
                cur.pos = save;
                return Some(nodes);
            }
        }
    }

    fn flow_node(&mut self, cur: &mut Cursor<'_>) -> Option<usize> {
        let id = take_node_id(cur)?;
        let def = parse_shape(cur)?;
        if cur.eat(":::") {
            cur.take_while(|c| c.is_alphanumeric() || c == '_' || c == '-');
        }
        self.node_ref(id, def)
    }

    // ---- state diagram ----

    fn state_ref(&mut self, raw: &str, is_source: bool) -> Option<usize> {
        let id = raw.trim();
        let id = id.split(":::").next().unwrap_or(id).trim();
        if id == "[*]" {
            let scope = self
                .stack
                .last()
                .map_or_else(|| "root".to_string(), usize::to_string);
            let (key, shape) = if is_source {
                (format!("[*]start#{scope}"), NodeShape::Start)
            } else {
                (format!("[*]end#{scope}"), NodeShape::End)
            };
            return self.node_ref(&key, Some((String::new(), shape)));
        }
        if id.is_empty() || id.contains(char::is_whitespace) || id.contains(['[', ']', '"']) {
            return None;
        }
        self.node_ref(id, None)
    }

    fn state_declaration(&mut self, rest: &str) -> Option<()> {
        let mut rest = rest.trim();
        let opens = rest.ends_with('{');
        if opens {
            rest = rest[..rest.len() - 1].trim_end();
        }
        let (id, label, shape) = if let Some(quoted) = rest.strip_prefix('"') {
            let end = quoted.find('"')?;
            let after = quoted[end + 1..].trim_start();
            let id = after.strip_prefix("as")?;
            if !id.starts_with(char::is_whitespace) {
                return None;
            }
            (id.trim(), Some(clean_label(&quoted[..end])), None)
        } else if let Some((id, kind)) = rest.split_once("<<") {
            let kind = kind.trim_end_matches(">>").trim().to_ascii_lowercase();
            let shape = if kind == "choice" {
                NodeShape::Diamond
            } else {
                NodeShape::Rect
            };
            (id.trim(), Some(String::new()), Some(shape))
        } else {
            (rest, None, None)
        };
        let idx = self.state_ref(id, true)?;
        if let Some(label) = label {
            self.nodes[idx].label = label;
        }
        if let Some(shape) = shape {
            self.nodes[idx].shape = shape;
        }
        if opens {
            let title = self.nodes[idx].label.clone();
            let group = self.open_subgraph(title)?;
            self.composites.insert(idx, group);
        }
        Some(())
    }

    fn describe_state(&mut self, id: &str, description: &str) -> Option<()> {
        let idx = self.state_ref(id, true)?;
        let description = clean_label(description);
        if description.is_empty() {
            return Some(());
        }
        let node = &mut self.nodes[idx];
        if node.label == node.id {
            node.label = description;
        } else {
            node.label = format!("{}\n{description}", node.label);
        }
        Some(())
    }

    /// Edges into or out of a composite state attach to its inner `[*]`
    /// start and end (or its first and last inner state), and the composite
    /// then shows only as its titled box.
    fn finish_state(mut self) -> Option<FlowDiagram> {
        let mut groups: Vec<usize> = self.composites.values().copied().collect();
        groups.sort_unstable();
        for group in groups {
            // Re-read each time: removing a node shifts the indices after it.
            let Some(node) = self
                .composites
                .iter()
                .find(|&(_, &g)| g == group)
                .map(|(&n, _)| n)
            else {
                continue;
            };
            let inner: Vec<usize> = (0..self.nodes.len())
                .filter(|&i| self.member[i] == Some(group))
                .collect();
            let entry = inner
                .iter()
                .copied()
                .find(|&i| self.nodes[i].shape == NodeShape::Start)
                .or_else(|| {
                    inner
                        .iter()
                        .copied()
                        .find(|&i| self.nodes[i].shape != NodeShape::End)
                });
            let exit = inner
                .iter()
                .copied()
                .find(|&i| self.nodes[i].shape == NodeShape::End)
                .or_else(|| {
                    inner
                        .iter()
                        .copied()
                        .rev()
                        .find(|&i| self.nodes[i].shape != NodeShape::Start)
                });
            for edge in &mut self.edges {
                if edge.to == node
                    && let Some(entry) = entry
                {
                    edge.to = entry;
                }
                if edge.from == node
                    && let Some(exit) = exit
                {
                    edge.from = exit;
                }
            }
            if !self.edges.iter().any(|e| e.from == node || e.to == node) {
                self.remove_node(node);
            }
        }
        self.finish()
    }

    fn remove_node(&mut self, node: usize) {
        self.nodes.remove(node);
        self.member.remove(node);
        self.edges.retain(|e| e.from != node && e.to != node);
        let shift = |i: usize| if i > node { i - 1 } else { i };
        for edge in &mut self.edges {
            edge.from = shift(edge.from);
            edge.to = shift(edge.to);
        }
        self.composites = self
            .composites
            .drain()
            .filter(|&(n, _)| n != node)
            .map(|(n, g)| (shift(n), g))
            .collect();
        self.index = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
    }
}

fn subgraph_title(rest: &str) -> String {
    let rest = rest.trim();
    if let Some(open) = rest.find('[')
        && let Some(inner) = rest[open + 1..].strip_suffix(']')
    {
        return clean_label(inner);
    }
    clean_label(rest)
}

fn take_node_id<'a>(cur: &mut Cursor<'a>) -> Option<&'a str> {
    let start = cur.pos;
    while let Some(c) = cur.peek() {
        let joins = (c == '-' || c == '.')
            && cur
                .peek_nth(1)
                .is_some_and(|next| next.is_alphanumeric() || next == '_');
        if c.is_alphanumeric() || c == '_' || joins {
            cur.bump();
        } else {
            break;
        }
    }
    let id = &cur.src[start..cur.pos];
    (!id.is_empty()).then_some(id)
}

/// Openers, longest first, with their closers and the shape drawn.
const SHAPES: &[(&str, &[&str], NodeShape)] = &[
    ("(((", &[")))"], NodeShape::Circle),
    ("((", &["))"], NodeShape::Circle),
    ("([", &["])"], NodeShape::Stadium),
    ("[[", &["]]"], NodeShape::Rect),
    ("[(", &[")]"], NodeShape::Rect),
    ("[/", &["/]", "\\]"], NodeShape::Rect),
    ("[\\", &["\\]", "/]"], NodeShape::Rect),
    ("{{", &["}}"], NodeShape::Rect),
    ("[", &["]"], NodeShape::Rect),
    ("(", &[")"], NodeShape::Round),
    ("{", &["}"], NodeShape::Diamond),
    (">", &["]"], NodeShape::Rect),
];

/// Outer `None` is a syntax error; inner `None` is a bare node reference.
fn parse_shape(cur: &mut Cursor<'_>) -> Option<Option<(String, NodeShape)>> {
    let Some(&(open, closers, shape)) = SHAPES
        .iter()
        .find(|(open, _, _)| cur.rest().starts_with(open))
    else {
        return Some(None);
    };
    cur.pos += open.len();
    let body = cur.rest();
    let (raw, consumed) = if let Some(quoted) = body.strip_prefix('"') {
        let end = quoted.find('"')?;
        let after = &quoted[end + 1..];
        let trimmed = after.trim_start();
        let closer = closers.iter().find(|c| trimmed.starts_with(*c))?;
        (
            &quoted[..end],
            1 + end + 1 + (after.len() - trimmed.len()) + closer.len(),
        )
    } else {
        let (at, closer) = closers
            .iter()
            .filter_map(|c| body.find(c).map(|at| (at, *c)))
            .min_by_key(|(at, _)| *at)?;
        (&body[..at], at + closer.len())
    };
    cur.pos += consumed;
    Some(Some((clean_label(raw), shape)))
}

fn is_link_char(c: char) -> bool {
    matches!(c, '-' | '=' | '.' | '~')
}

fn is_open_run(run: &str) -> bool {
    run.len() >= 3
        && (run.chars().all(|c| c == '-')
            || run.chars().all(|c| c == '=')
            || run.chars().all(|c| c == '~')
            || (run.starts_with('-') && run.ends_with('-') && run.contains('.')))
}

fn stroke_of(run: &str) -> EdgeStroke {
    if run.contains('~') {
        EdgeStroke::Invisible
    } else if run.contains('.') {
        EdgeStroke::Dotted
    } else if run.contains('=') {
        EdgeStroke::Thick
    } else {
        EdgeStroke::Solid
    }
}

fn eat_link_head(cur: &mut Cursor<'_>) -> bool {
    match cur.peek() {
        Some('>') => {
            cur.bump();
            true
        }
        Some('o' | 'x')
            if cur
                .peek_nth(1)
                .is_none_or(|next| next.is_whitespace() || next == '|') =>
        {
            cur.bump();
            true
        }
        _ => false,
    }
}

/// Where the closing half of `-- text -->` starts: (offset, length, has head).
fn find_link_close(rest: &str) -> Option<(usize, usize, bool)> {
    let mut chars = rest.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if !is_link_char(c) {
            continue;
        }
        let run_len = rest[at..].chars().take_while(|&c| is_link_char(c)).count();
        let run = &rest[at..at + run_len];
        if run_len >= 2 && rest[at + run_len..].starts_with('>') {
            return Some((at, run_len + 1, true));
        }
        if is_open_run(run) {
            return Some((at, run_len, false));
        }
        for _ in 1..run_len {
            chars.next();
        }
    }
    None
}

fn parse_link(cur: &mut Cursor<'_>) -> Option<Link> {
    let arrow_start = cur.eat("<");
    let run = cur.take_while(is_link_char);
    if run.is_empty() {
        return None;
    }
    let mut stroke = stroke_of(run);
    let mut label = None;
    let arrow_end = if eat_link_head(cur) {
        true
    } else if is_open_run(run) {
        false
    } else if matches!(run, "--" | "==" | "-.") {
        let rest = cur.rest();
        let (at, len, head) = find_link_close(rest)?;
        label = Some(clean_label(&rest[..at])).filter(|l| !l.is_empty());
        let close = &rest[at..at + len];
        if close.contains('.') {
            stroke = EdgeStroke::Dotted;
        } else if close.contains('=') {
            stroke = EdgeStroke::Thick;
        }
        cur.pos += at + len;
        head
    } else {
        return None;
    };
    let save = cur.pos;
    cur.skip_ws();
    if cur.eat("|") {
        let rest = cur.rest();
        let end = rest.find('|')?;
        let text = clean_label(&rest[..end]);
        cur.pos += end + 1;
        if !text.is_empty() {
            label = Some(text);
        }
    } else {
        cur.pos = save;
    }
    Some(Link {
        label,
        stroke,
        arrow_end,
        arrow_start,
    })
}

fn parse_flowchart(header_rest: &str, lines: &[&str]) -> Option<FlowDiagram> {
    let mut head = split_statements(header_rest).into_iter();
    let direction = parse_direction(head.next().unwrap_or(""))?;
    let mut builder = FlowBuilder::new(FlowKind::Flowchart, direction);
    for stmt in head.chain(lines.iter().flat_map(|line| split_statements(line))) {
        builder.flow_statement(stmt)?;
    }
    builder.finish()
}

fn parse_state(lines: &[&str]) -> Option<FlowDiagram> {
    let mut builder = FlowBuilder::new(FlowKind::State, Direction::TopDown);
    let mut in_note = false;
    for &line in lines {
        if in_note {
            in_note = !line.eq_ignore_ascii_case("end note");
            continue;
        }
        if strip_prefix_ignore_case(line, "note ").is_some() {
            in_note = !line.contains(':');
            continue;
        }
        let (word, rest) = split_word(line);
        match word {
            "direction" => {
                if builder.stack.is_empty() {
                    builder.direction = parse_direction(rest)?;
                }
                continue;
            }
            "classDef" | "class" | "style" | "hide" | "scale" | "title" | "accTitle:"
            | "accDescr:" => continue,
            "}" => {
                builder.stack.pop();
                continue;
            }
            "state" => {
                builder.state_declaration(rest)?;
                continue;
            }
            _ => {}
        }
        if line.chars().all(|c| c == '-' || c == '|') {
            continue;
        }
        if let Some((left, right)) = line.split_once("-->") {
            let (target, label) = match right.split_once(':') {
                Some((target, label)) => (target, Some(clean_label(label))),
                None => (right, None),
            };
            let from = builder.state_ref(left, true)?;
            let to = builder.state_ref(target, false)?;
            let link = Link {
                label: label.filter(|l| !l.is_empty()),
                stroke: EdgeStroke::Solid,
                arrow_end: true,
                arrow_start: false,
            };
            builder.push_edge(from, to, &link)?;
        } else if let Some((id, description)) = line.split_once(':') {
            builder.describe_state(id, description)?;
        } else {
            builder.state_ref(line, true)?;
        }
    }
    builder.finish_state()
}

/// Arrow tokens, longest first. `x` and `)` ends come last so a name such as
/// `Web-xyz` is not mistaken for a cross arrow when a real arrow follows.
const SEQ_ARROWS: &[(&str, bool, SeqArrow)] = &[
    ("<<-->>", true, SeqArrow::Filled),
    ("<<->>", false, SeqArrow::Filled),
    ("-->>", true, SeqArrow::Filled),
    ("->>", false, SeqArrow::Filled),
    ("-->", true, SeqArrow::Open),
    ("->", false, SeqArrow::Open),
    ("--x", true, SeqArrow::Cross),
    ("-x", false, SeqArrow::Cross),
    ("--)", true, SeqArrow::Filled),
    ("-)", false, SeqArrow::Filled),
];

fn find_seq_arrow(line: &str) -> Option<(usize, &'static str, bool, SeqArrow)> {
    for pass in [true, false] {
        for (at, _) in line.char_indices().skip(1) {
            let found = SEQ_ARROWS
                .iter()
                .filter(|(token, _, _)| token.contains('>') == pass)
                .find(|(token, _, _)| line[at..].starts_with(token));
            if let Some(&(token, dashed, arrow)) = found {
                return Some((at, token, dashed, arrow));
            }
        }
    }
    None
}

#[derive(Default)]
struct SequenceBuilder {
    participants: Vec<Participant>,
    items: Vec<SeqItem>,
}

impl SequenceBuilder {
    fn participant(&mut self, id: &str) -> Option<usize> {
        let id = id.trim().trim_matches('"');
        if id.is_empty() {
            return None;
        }
        if let Some(idx) = self.participants.iter().position(|p| p.id == id) {
            return Some(idx);
        }
        if self.participants.len() >= MAX_PARTICIPANTS {
            return None;
        }
        self.participants.push(Participant {
            id: id.to_string(),
            label: clean_label(id),
        });
        Some(self.participants.len() - 1)
    }

    fn push(&mut self, item: SeqItem) -> Option<()> {
        if self.items.len() >= MAX_SEQUENCE_ITEMS {
            return None;
        }
        self.items.push(item);
        Some(())
    }

    fn declare(&mut self, rest: &str) -> Option<()> {
        let (id, label) = match rest.split_once(" as ") {
            Some((id, label)) => (id, clean_label(label)),
            None => (rest, String::new()),
        };
        let idx = self.participant(id)?;
        if !label.is_empty() {
            self.participants[idx].label = label;
        }
        Some(())
    }

    fn note(&mut self, rest: &str) -> Option<()> {
        let (place, text) = rest.split_once(':')?;
        let place = place.trim();
        let (placement, who) = if let Some(who) = strip_prefix_ignore_case(place, "right of ") {
            (NotePlacement::Right, who)
        } else if let Some(who) = strip_prefix_ignore_case(place, "left of ") {
            (NotePlacement::Left, who)
        } else {
            (
                NotePlacement::Over,
                strip_prefix_ignore_case(place, "over ")?,
            )
        };
        let mut ids = who.split(',');
        let from = self.participant(ids.next()?)?;
        let to = match ids.next() {
            Some(id) => self.participant(id)?,
            None => from,
        };
        self.push(SeqItem::Note {
            placement,
            from,
            to,
            text: clean_label(text),
        })
    }

    fn message(&mut self, line: &str) -> Option<()> {
        let (at, token, dashed, arrow) = find_seq_arrow(line)?;
        let right = &line[at + token.len()..];
        let (to, text) = right.split_once(':').unwrap_or((right, ""));
        let from = self.participant(&line[..at])?;
        let to = self.participant(to.trim().trim_start_matches(['+', '-']))?;
        self.push(SeqItem::Message {
            from,
            to,
            text: clean_label(text),
            dashed,
            arrow,
        })
    }
}

fn parse_sequence(lines: &[&str]) -> Option<SequenceDiagram> {
    let mut builder = SequenceBuilder::default();
    for &line in lines {
        let (word, rest) = split_word(line);
        let keyword = word.to_ascii_lowercase();
        match keyword.as_str() {
            "participant" | "actor" => builder.declare(rest)?,
            "create" => builder.declare(split_word(rest).1)?,
            "loop" | "alt" | "else" | "opt" | "par" | "and" | "critical" | "option" | "break" => {
                let label = match clean_label(rest) {
                    text if text.is_empty() => keyword.clone(),
                    text => format!("{keyword} {text}"),
                };
                builder.push(SeqItem::Section { label })?
            }
            "note" => builder.note(rest)?,
            "autonumber" | "activate" | "deactivate" | "destroy" | "title" | "end" | "box"
            | "rect" | "link" | "links" | "properties" | "details" | "acctitle:" | "accdescr:" => {}
            _ => builder.message(line)?,
        }
    }
    (!builder.participants.is_empty()).then_some(SequenceDiagram {
        participants: builder.participants,
        items: builder.items,
    })
}

/// The steps of a plain left-to-right pipeline (A --> B --> C), if that is
/// all the flowchart is.
fn chain_steps(flow: &FlowDiagram) -> Option<Vec<ChainStep>> {
    let n = flow.nodes.len();
    if flow.direction != Direction::LeftRight
        || !flow.subgraphs.is_empty()
        || n < 2
        || flow.edges.len() != n - 1
        || flow.nodes.iter().any(|node| {
            !matches!(
                node.shape,
                NodeShape::Rect | NodeShape::Round | NodeShape::Stadium
            )
        })
    {
        return None;
    }
    let mut next: Vec<Option<usize>> = vec![None; n];
    let mut has_pred = vec![false; n];
    for (idx, edge) in flow.edges.iter().enumerate() {
        if edge.from == edge.to
            || edge.arrow_start
            || next[edge.from].is_some()
            || has_pred[edge.to]
        {
            return None;
        }
        next[edge.from] = Some(idx);
        has_pred[edge.to] = true;
    }
    let mut node = (0..n).find(|&i| !has_pred[i])?;
    let mut steps = Vec::with_capacity(n);
    let mut link = None;
    loop {
        if steps.len() == n {
            return None;
        }
        let label = flow.nodes[node].label.clone();
        steps.push(ChainStep {
            status: node_status(&label),
            label,
            link: link.take(),
        });
        let Some(edge) = next[node].map(|idx| &flow.edges[idx]) else {
            break;
        };
        link = Some(ChainLink {
            label: edge.label.clone(),
            stroke: edge.stroke,
        });
        node = edge.to;
    }
    (steps.len() == n).then_some(steps)
}

#[cfg(test)]
#[path = "mermaid_tests.rs"]
mod tests;
