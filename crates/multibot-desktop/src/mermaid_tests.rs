use super::*;

/// The `/ketchup` progress diagram from Valentin's screenshot (O6elf.png).
const KETCHUP: &str = r#"flowchart LR
  S1["1. Two leads and sorted board (done)"] --> S2["2. Fast merges and live tests (done)"]
  S2 --> S3["3. Drain open pull requests (now)"]
  S3 --> S4["4. Trim checks and test map (next)"]
  S4 --> S5["5. Scale up to six workers"]"#;

const BRANCHING_TD: &str = r#"flowchart TD
  A[Start] --> B{Is it working?}
  B -->|Yes| C[Ship it (now)]
  B -- No --> D[Debug (blocked)]
  D --> B
  C -.-> E((Done))
  C ==> F(["Celebrate"])"#;

const STATE: &str = r#"stateDiagram-v2
    [*] --> Idle
    Idle --> Running : start
    Running --> Idle : stop
    Running --> Failed : crash
    state "Waiting for review" as Review
    Running --> Review
    Review --> [*]
    Failed --> [*]"#;

const SEQUENCE: &str = r#"sequenceDiagram
    participant U as User
    participant D as Desktop
    participant V as VPS daemon
    U->>D: Type prompt
    D->>V: send(prompt)
    V-->>D: stream tokens
    D-->>U: render reply
    Note over D,V: WebSocket over SSH
    loop Every 30s
        D->>V: ping
    end
    V->>V: compact history"#;

fn flow(source: &str) -> FlowDiagram {
    match parse(source) {
        Some(Diagram::Flow(flow)) => flow,
        other => panic!("expected a flow diagram, got {other:?}"),
    }
}

fn labels(flow: &FlowDiagram) -> Vec<&str> {
    flow.nodes.iter().map(|n| n.label.as_str()).collect()
}

fn edge_ids(flow: &FlowDiagram) -> Vec<(&str, &str)> {
    flow.edges
        .iter()
        .map(|e| (flow.nodes[e.from].id.as_str(), flow.nodes[e.to].id.as_str()))
        .collect()
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() - 0.5
        && b.x < a.right() - 0.5
        && a.y < b.bottom() - 0.5
        && b.y < a.bottom() - 0.5
}

/// Every card sits inside the drawing and no two cards overlap.
fn assert_clean_layout(layout: &FlowLayout) {
    for (i, a) in layout.nodes.iter().enumerate() {
        assert!(
            a.rect.x >= 0.0 && a.rect.y >= 0.0,
            "node {i} off the top-left: {:?}",
            a.rect
        );
        assert!(
            a.rect.right() <= layout.width && a.rect.bottom() <= layout.height,
            "node {i} outside {}x{}: {:?}",
            layout.width,
            layout.height,
            a.rect
        );
        for (j, b) in layout.nodes.iter().enumerate().skip(i + 1) {
            assert!(
                !overlaps(&a.rect, &b.rect),
                "nodes {i} and {j} overlap: {:?} {:?}",
                a.rect,
                b.rect
            );
        }
    }
    for edge in &layout.edges {
        for &(x, y) in &edge.points {
            assert!((0.0..=layout.width).contains(&x) && (0.0..=layout.height).contains(&y));
        }
    }
}

#[test]
fn ketchup_flowchart_lr_parses_every_step_in_order() {
    let flow = flow(KETCHUP);
    assert_eq!(flow.direction, Direction::LeftRight);
    assert_eq!(
        labels(&flow),
        [
            "1. Two leads and sorted board (done)",
            "2. Fast merges and live tests (done)",
            "3. Drain open pull requests (now)",
            "4. Trim checks and test map (next)",
            "5. Scale up to six workers",
        ]
    );
    assert_eq!(
        edge_ids(&flow),
        [("S1", "S2"), ("S2", "S3"), ("S3", "S4"), ("S4", "S5")]
    );
    assert!(
        flow.edges
            .iter()
            .all(|e| e.arrow_end && e.stroke == EdgeStroke::Solid)
    );
}

#[test]
fn ketchup_pipeline_renders_as_wrapping_steps_with_status_hints() {
    let prepared = prepare(KETCHUP).expect("ketchup diagram renders");
    assert_eq!(prepared.title, "Flowchart");
    let DiagramBody::Chain(steps) = prepared.body else {
        panic!("a plain LR pipeline should wrap as steps");
    };
    let statuses: Vec<_> = steps.iter().map(|s| s.status).collect();
    assert_eq!(
        statuses,
        [
            Some(NodeStatus::Done),
            Some(NodeStatus::Done),
            Some(NodeStatus::Now),
            Some(NodeStatus::Next),
            None,
        ]
    );
    assert!(steps[0].link.is_none());
    assert!(steps[1..].iter().all(|s| s.link.is_some()));
}

#[test]
fn branching_td_parses_shapes_labels_strokes_and_the_cycle() {
    let flow = flow(BRANCHING_TD);
    assert_eq!(flow.direction, Direction::TopDown);
    let shape = |id: &str| flow.nodes.iter().find(|n| n.id == id).unwrap().shape;
    assert_eq!(shape("A"), NodeShape::Rect);
    assert_eq!(shape("B"), NodeShape::Diamond);
    assert_eq!(shape("E"), NodeShape::Circle);
    assert_eq!(shape("F"), NodeShape::Stadium);
    assert_eq!(
        labels(&flow),
        [
            "Start",
            "Is it working?",
            "Ship it (now)",
            "Debug (blocked)",
            "Done",
            "Celebrate"
        ]
    );
    assert_eq!(
        edge_ids(&flow),
        [
            ("A", "B"),
            ("B", "C"),
            ("B", "D"),
            ("D", "B"),
            ("C", "E"),
            ("C", "F")
        ]
    );
    let edge_labels: Vec<_> = flow.edges.iter().map(|e| e.label.as_deref()).collect();
    assert_eq!(
        edge_labels,
        [None, Some("Yes"), Some("No"), None, None, None]
    );
    assert_eq!(flow.edges[4].stroke, EdgeStroke::Dotted);
    assert_eq!(flow.edges[5].stroke, EdgeStroke::Thick);
}

#[test]
fn branching_td_layout_layers_top_down_and_routes_the_cycle_outside_the_cards() {
    let prepared = prepare(BRANCHING_TD).unwrap();
    let DiagramBody::Flow(layout) = &prepared.body else {
        panic!("branching diagram uses the layered layout");
    };
    assert_clean_layout(layout);
    let center_y = |i: usize| layout.nodes[i].rect.y + layout.nodes[i].rect.h / 2.0;
    // A, then B, then C and D side by side, then E and F.
    assert!(center_y(0) < center_y(1));
    assert!(center_y(1) < center_y(2));
    assert!((center_y(2) - center_y(3)).abs() < 0.5);
    assert!(layout.nodes[2].rect.x != layout.nodes[3].rect.x);
    assert!(center_y(4) > center_y(2) && (center_y(4) - center_y(5)).abs() < 0.5);
    // D --> B goes back up: it runs in a lane right of every card.
    let rightmost = layout
        .nodes
        .iter()
        .map(|n| n.rect.right())
        .fold(0.0, f32::max);
    assert!(layout.edges[3].points.iter().any(|p| p.0 > rightmost));
    // Forward edges leave the bottom of their source and enter the top of their target.
    let a_to_b = &layout.edges[0];
    assert!((a_to_b.points.first().unwrap().1 - layout.nodes[0].rect.bottom()).abs() < 0.01);
    assert!((a_to_b.points.last().unwrap().1 - layout.nodes[1].rect.y).abs() < 0.01);
    // Labelled edges carry their label boxes; statuses come from the labels.
    assert!(layout.edges[1].label.is_some() && layout.edges[2].label.is_some());
    assert_eq!(layout.nodes[2].status, Some(NodeStatus::Now));
    assert_eq!(layout.nodes[3].status, Some(NodeStatus::Blocked));
}

#[test]
fn cycles_without_a_start_node_and_self_loops_lay_out_without_hanging() {
    for source in [
        "graph LR; A-->B; B-->C; C-->A",
        "flowchart TD\n  A --> A\n  A --> B\n  B --> A",
        "flowchart RL\n  A --> B --> C --> A",
        "flowchart BT\n  A --> B\n  B --> C\n  C --> B",
    ] {
        let prepared = prepare(source).unwrap_or_else(|| panic!("{source} should render"));
        let DiagramBody::Flow(layout) = &prepared.body else {
            panic!("{source} has a cycle, so it is not a pipeline");
        };
        assert_clean_layout(layout);
    }
}

#[test]
fn right_to_left_and_bottom_up_mirror_the_flow() {
    let lr = flow("flowchart LR\n A --> B --> C\n A --> C");
    let rl = flow("flowchart RL\n A --> B --> C\n A --> C");
    let bt = flow("flowchart BT\n A --> B --> C\n A --> C");
    let (lr, rl, bt) = (layout_flow(&lr), layout_flow(&rl), layout_flow(&bt));
    assert!(lr.nodes[0].rect.x < lr.nodes[2].rect.x);
    assert!(rl.nodes[0].rect.x > rl.nodes[2].rect.x);
    assert!(bt.nodes[0].rect.y > bt.nodes[2].rect.y);
}

#[test]
fn large_tangled_graphs_stay_bounded_and_never_overlap() {
    let mut source = String::from("flowchart TD\n");
    let mut seed = 7u32;
    for i in 0..MAX_NODES {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let target = (seed >> 8) as usize % MAX_NODES;
        source.push_str(&format!("  N{i}[Step {i}] --> N{target}\n"));
    }
    let prepared = prepare(&source).expect("150 nodes is within the cap");
    let DiagramBody::Flow(layout) = &prepared.body else {
        panic!("tangled graph uses the layered layout");
    };
    assert_eq!(layout.nodes.len(), MAX_NODES);
    assert_clean_layout(layout);

    source.push_str("  Extra --> N0\n");
    assert!(parse(&source).is_none(), "one node over the cap falls back");
}

#[test]
fn subgraphs_group_their_members_in_separate_boxes() {
    let source = r#"flowchart LR
  subgraph Desktop["Desktop app"]
    UI[Chat UI] --> Store[(Store)]
  end
  subgraph VPS
    D[multibotd]
  end
  Store --> D"#;
    let flow = flow(source);
    assert_eq!(flow.subgraphs.len(), 2);
    assert_eq!(flow.subgraphs[0].title, "Desktop app");
    assert_eq!(flow.subgraphs[1].title, "VPS");
    assert_eq!(flow.subgraphs[0].nodes, [0, 1]);
    assert_eq!(flow.subgraphs[1].nodes, [2]);
    let layout = layout_flow(&flow);
    assert_clean_layout(&layout);
    assert_eq!(layout.groups.len(), 2);
    let contains = |outer: &Rect, inner: &Rect| {
        outer.x <= inner.x
            && outer.y <= inner.y
            && outer.right() >= inner.right()
            && outer.bottom() >= inner.bottom()
    };
    assert!(contains(&layout.groups[0].rect, &layout.nodes[0].rect));
    assert!(contains(&layout.groups[0].rect, &layout.nodes[1].rect));
    assert!(contains(&layout.groups[1].rect, &layout.nodes[2].rect));
    assert!(!overlaps(&layout.groups[0].rect, &layout.groups[1].rect));
}

#[test]
fn flowchart_syntax_variants_agents_write() {
    let flow = flow(
        "%%{init: {'theme':'dark'}}%%\ngraph TD;\n  A[\"Line one<br/>Line two\"] & B --> C;\n  C -. maybe .-> D\n  D --- E\n  E ~~~ F\n  F <--> G\n  G --o H:::hot\n  classDef hot fill:#f96\n  class A hot\n  style B fill:#f9f\n  linkStyle 0 stroke:#ff3\n  click A \"https://example.com\"\n  %% trailing comment",
    );
    assert_eq!(flow.direction, Direction::TopDown);
    assert_eq!(flow.nodes[0].label, "Line one\nLine two");
    assert_eq!(
        edge_ids(&flow),
        [
            ("A", "C"),
            ("B", "C"),
            ("C", "D"),
            ("D", "E"),
            ("E", "F"),
            ("F", "G"),
            ("G", "H")
        ]
    );
    let e = &flow.edges;
    assert_eq!(
        (e[2].stroke, e[2].label.as_deref()),
        (EdgeStroke::Dotted, Some("maybe"))
    );
    assert!(!e[3].arrow_end);
    assert_eq!(e[4].stroke, EdgeStroke::Invisible);
    assert!(e[5].arrow_start && e[5].arrow_end);
    assert!(e[6].arrow_end);
    assert_eq!(flow.nodes[7].id, "H");
}

#[test]
fn state_diagram_parses_start_end_transitions_and_aliases() {
    let flow = flow(STATE);
    assert_eq!(flow.kind, FlowKind::State);
    assert_eq!(flow.direction, Direction::TopDown);
    let start = flow
        .nodes
        .iter()
        .filter(|n| n.shape == NodeShape::Start)
        .count();
    let end = flow
        .nodes
        .iter()
        .filter(|n| n.shape == NodeShape::End)
        .count();
    assert_eq!((start, end), (1, 1), "one [*] start and one shared [*] end");
    let review = flow.nodes.iter().find(|n| n.id == "Review").unwrap();
    assert_eq!(review.label, "Waiting for review");
    let transitions: Vec<_> = flow
        .edges
        .iter()
        .filter_map(|e| e.label.as_deref())
        .collect();
    assert_eq!(transitions, ["start", "stop", "crash"]);
    assert_eq!(flow.edges.len(), 7);

    let prepared = prepare(STATE).unwrap();
    assert_eq!(prepared.title, "State");
    let DiagramBody::Flow(layout) = &prepared.body else {
        panic!("state diagrams use the layered layout");
    };
    assert_clean_layout(layout);
}

#[test]
fn composite_states_become_boxes_with_edges_on_their_inner_states() {
    let flow = flow(
        "stateDiagram-v2\n  [*] --> Active\n  state Active {\n    [*] --> Working\n    Working --> Paused : pause\n    Paused --> Working : resume\n  }\n  Active --> [*]\n  note right of Active : a note\n  note left of Active\n    a long note\n  end note",
    );
    assert!(
        flow.nodes.iter().all(|n| n.id != "Active"),
        "the composite is its box, not a card"
    );
    assert_eq!(flow.subgraphs.len(), 1);
    assert_eq!(flow.subgraphs[0].title, "Active");
    assert_eq!(flow.subgraphs[0].nodes.len(), 3);
    let ids = edge_ids(&flow);
    assert!(ids.contains(&("[*]start#root", "[*]start#0")));
    assert!(ids.contains(&("Paused", "[*]end#root")));
}

#[test]
fn sequence_diagram_parses_participants_messages_notes_and_blocks() {
    let Some(Diagram::Sequence(seq)) = parse(SEQUENCE) else {
        panic!("expected a sequence diagram");
    };
    let names: Vec<_> = seq.participants.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(names, ["User", "Desktop", "VPS daemon"]);
    assert_eq!(seq.items.len(), 8);
    assert_eq!(
        seq.items[1],
        SeqItem::Message {
            from: 1,
            to: 2,
            text: "send(prompt)".into(),
            dashed: false,
            arrow: SeqArrow::Filled,
        }
    );
    assert!(matches!(
        seq.items[2],
        SeqItem::Message {
            from: 2,
            to: 1,
            dashed: true,
            ..
        }
    ));
    assert_eq!(
        seq.items[4],
        SeqItem::Note {
            placement: NotePlacement::Over,
            from: 1,
            to: 2,
            text: "WebSocket over SSH".into(),
        }
    );
    assert_eq!(
        seq.items[5],
        SeqItem::Section {
            label: "loop Every 30s".into()
        }
    );
    assert!(matches!(
        seq.items[7],
        SeqItem::Message { from: 2, to: 2, .. }
    ));

    let implicit = match parse(
        "sequenceDiagram\n  Alice->>+Bob: Hi\n  Bob--x-Alice: Bye\n  Bob-)Carol: async",
    ) {
        Some(Diagram::Sequence(seq)) => seq,
        other => panic!("implicit participants should parse, got {other:?}"),
    };
    let ids: Vec<_> = implicit
        .participants
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(ids, ["Alice", "Bob", "Carol"]);
    assert!(matches!(
        implicit.items[1],
        SeqItem::Message {
            arrow: SeqArrow::Cross,
            dashed: true,
            ..
        }
    ));
}

#[test]
fn sequence_layout_puts_messages_on_lifelines_in_order() {
    let prepared = prepare(SEQUENCE).unwrap();
    assert_eq!(prepared.title, "Sequence");
    let DiagramBody::Sequence(layout) = &prepared.body else {
        panic!("expected a sequence layout");
    };
    let xs: Vec<f32> = layout.participants.iter().map(|p| p.center_x()).collect();
    assert!(xs.windows(2).all(|w| w[0] < w[1]));
    let on_lifeline = |x: f32| xs.iter().any(|l| (l - x).abs() < 0.01);
    let mut last_y = layout.lifeline_top;
    for row in &layout.rows {
        let y = match row {
            SequenceRow::Message {
                from_x,
                to_x,
                y,
                label,
                ..
            } => {
                assert!(on_lifeline(*from_x) && on_lifeline(*to_x));
                if let Some(label) = label {
                    let span = from_x.min(*to_x)..=from_x.max(*to_x);
                    assert!(span.contains(&label.rect.x) && span.contains(&label.rect.right()));
                }
                *y
            }
            SequenceRow::SelfMessage { x, y, .. } => {
                assert!(on_lifeline(*x));
                *y
            }
            SequenceRow::Note(label) | SequenceRow::Section { label, .. } => label.rect.y,
        };
        assert!(y > last_y, "rows run top to bottom");
        last_y = y;
    }
    assert!(layout.lifeline_bottom >= last_y);
    assert!(
        layout
            .participants
            .iter()
            .all(|p| p.rect.right() <= layout.width)
    );
}

#[test]
fn unsupported_or_malformed_sources_fall_back_to_the_code_block() {
    for source in [
        "",
        "   \n\n",
        "gantt\n  title Plan\n  section A\n  Task :a1, 2024-01-01, 3d",
        "pie title Pets\n  \"Dogs\" : 386",
        "erDiagram\n  CUSTOMER ||--o{ ORDER : places",
        "flowchart XY\n  A --> B",
        "flowchart LR\n  A -->",
        "flowchart TD\n  A[unclosed --> B",
        "flowchart TD\n  A --> B C D",
        "stateDiagram-v2\n  this is not a state",
        "sequenceDiagram\n  Alice says hi to Bob",
        "sequenceDiagram",
        "---\ntitle: unclosed front matter\nflowchart LR\n A --> B",
    ] {
        assert!(
            prepare(source).is_none(),
            "{source:?} should stay a code block"
        );
    }
}

#[test]
fn front_matter_and_comments_are_skipped() {
    let flow = flow("---\ntitle: Pipeline\n---\n%% a comment\nflowchart LR\n  A --> B");
    assert_eq!(edge_ids(&flow), [("A", "B")]);
}

#[test]
fn only_closed_fences_render_so_streaming_blocks_stay_code() {
    assert!(fence_is_closed("```mermaid\nflowchart LR\n  A --> B\n```"));
    assert!(fence_is_closed(
        "```mermaid\nflowchart LR\n  A --> B\n```\n"
    ));
    assert!(fence_is_closed("~~~mermaid\ngraph TD\n  A --> B\n~~~"));
    assert!(fence_is_closed("  > ```mermaid\n  > graph TD\n  > ```"));
    assert!(!fence_is_closed("```mermaid\nflowchart LR\n  A --> B"));
    assert!(!fence_is_closed("```mermaid\nflowchart LR\n  A --> B\n``"));
    assert!(!fence_is_closed("````mermaid\nflowchart LR\n```"));
    assert!(!fence_is_closed("```mermaid"));
}

#[test]
fn status_hints_read_from_labels() {
    assert_eq!(node_status("Merge (done)"), Some(NodeStatus::Done));
    assert_eq!(node_status("CI (NOW)"), Some(NodeStatus::Now));
    assert_eq!(node_status("Release (next)"), Some(NodeStatus::Next));
    assert_eq!(node_status("Deploy (blocked)"), Some(NodeStatus::Blocked));
    assert_eq!(node_status("Deploy (failed)"), Some(NodeStatus::Blocked));
    assert_eq!(node_status("Plain step"), None);
}

#[test]
fn long_labels_wrap_inside_cards() {
    let block = text_block(
        "A very long step label that keeps going well past the width of one card",
        NODE_FONT_PX,
        NODE_LINE_PX,
        176.0,
    );
    assert!(block.lines.len() >= 2);
    assert!(block.width <= 176.0);
    assert_eq!(block.height, NODE_LINE_PX * block.lines.len() as f32);
    let unbroken = text_block(
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        NODE_FONT_PX,
        NODE_LINE_PX,
        100.0,
    );
    assert!(unbroken.lines.len() >= 2 && unbroken.width <= 100.0);
}
