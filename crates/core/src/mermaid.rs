//! Pure-Rust Mermaid diagram parser, layout engine, and SVG exporter.
//! Supports flowchart/graph, sequenceDiagram, stateDiagram, pie, mindmap,
//! timeline, classDiagram, and erDiagram with zero external dependencies.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

/// Semantic colour role resolved by the renderer (GPUI theme or SVG palette).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    NodeBg,
    NodeBorder,
    AccentBg,
    AccentBorder,
    SubgraphBg,
    SubgraphBorder,
    Edge,
    LabelBg,
    Text,
    MutedText,
    Series(u8),
    Custom(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Center,
    Left,
}

#[derive(Clone, Debug)]
pub enum Primitive {
    RoundRect { x: f32, y: f32, w: f32, h: f32, r: f32, fill: Option<Role>, stroke: Option<(Role, f32)>, dashed: bool },
    Polygon { pts: Vec<(f32, f32)>, fill: Option<Role>, stroke: Option<(Role, f32)> },
    Circle { cx: f32, cy: f32, r: f32, fill: Option<Role>, stroke: Option<(Role, f32)> },
    Cylinder { x: f32, y: f32, w: f32, h: f32, fill: Role, stroke: Role },
    PieWedge { cx: f32, cy: f32, r: f32, start_rad: f32, end_rad: f32, fill: Role },
    Line { x1: f32, y1: f32, x2: f32, y2: f32, color: Role, width: f32, dashed: bool },
    Cubic { p0: (f32, f32), c1: (f32, f32), c2: (f32, f32), p3: (f32, f32), color: Role, width: f32, dashed: bool },
    Text { x: f32, y: f32, lines: Vec<String>, size: f32, bold: bool, color: Role, align: TextAlign },
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Primitive>,
}

// ---- Detection & fence unwrapping

/// Strips an outer ```` ```mermaid ... ``` ```` (or `~~~mermaid ... ~~~`) fence
/// from `text`, returning the inner source. Handles pasted code blocks whose
/// body itself contains a Markdown Mermaid fence.
pub fn strip_fence(text: &str) -> Option<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let first_idx = lines.iter().position(|l| !l.trim().is_empty())?;
    let first = lines[first_idx].trim();
    let fc = first.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = first.chars().take_while(|&c| c == fc).count();
    if n < 3 {
        return None;
    }
    let info = first[n..].trim();
    if !info.eq_ignore_ascii_case("mermaid") && !info.eq_ignore_ascii_case("mmd") {
        return None;
    }
    let last_idx = lines.iter().rposition(|l| !l.trim().is_empty())?;
    if last_idx <= first_idx {
        return None;
    }
    let last = lines[last_idx].trim();
    let has_close = last.chars().count() >= n && last.chars().all(|c| c == fc);
    let end_idx = if has_close { last_idx } else { last_idx + 1 };
    if end_idx <= first_idx + 1 {
        return None;
    }
    // Slice directly from `text` to avoid allocating.
    let base = text.as_ptr() as usize;
    let start_ptr = lines[first_idx + 1].as_ptr() as usize - base;
    let last_line = lines[end_idx - 1];
    let end_ptr = last_line.as_ptr() as usize - base + last_line.len();
    text.get(start_ptr..end_ptr).map(str::trim).filter(|s| !s.is_empty())
}

fn first_content_line(src: &str) -> Option<&str> {
    let mut lines = src.lines().peekable();
    while let Some(l) = lines.peek() {
        let t = l.trim();
        if t.is_empty() || t.starts_with("%%") {
            lines.next();
            continue;
        }
        // Skip optional YAML frontmatter (`--- ... ---`).
        if t == "---" {
            lines.next();
            for l2 in lines.by_ref() {
                if l2.trim() == "---" {
                    break;
                }
            }
            continue;
        }
        return Some(t);
    }
    None
}

fn has_directive(src: &str) -> bool {
    let Some(line) = first_content_line(src) else {
        return false;
    };
    let head = line.split_whitespace().next().unwrap_or("");
    let rest = line[head.len()..].trim();
    match head {
        "flowchart" => true,
        "graph" => matches!(rest.split_whitespace().next(), Some("TD" | "TB" | "BT" | "LR" | "RL")),
        "sequenceDiagram" | "stateDiagram" | "stateDiagram-v2" | "classDiagram" | "erDiagram" | "mindmap" | "timeline" => true,
        "pie" => rest.is_empty() || rest.starts_with("showData") || rest.starts_with("title"),
        _ => false,
    }
}

/// Extracts Mermaid source from a code block if it should be rendered as a
/// diagram: either `lang` is Mermaid, or the body is wrapped in a
/// ```` ```mermaid ```` fence, or it is a Plain Text block starting with a
/// Mermaid diagram header.
pub fn extract<'a>(lang: &str, text: &'a str) -> Option<&'a str> {
    if lang.eq_ignore_ascii_case("mermaid") || lang.eq_ignore_ascii_case("mmd") {
        let s = strip_fence(text).unwrap_or(text).trim();
        return (!s.is_empty()).then_some(s);
    }
    if let Some(inner) = strip_fence(text) {
        return Some(inner);
    }
    if (lang.is_empty() || lang.eq_ignore_ascii_case("plain text") || lang.eq_ignore_ascii_case("plaintext")) && has_directive(text) {
        let s = text.trim();
        return (!s.is_empty()).then_some(s);
    }
    None
}

/// Fast check used by row hashing so Mermaid blocks re-measure when edited.
pub fn is_candidate(lang: &str, text: &str) -> bool {
    extract(lang, text).is_some()
}

/// Extracts and parses a code block into a `Diagram`.
pub fn parse_code(lang: &str, text: &str) -> Option<Diagram> {
    parse(extract(lang, text)?)
}

// ---- AST

#[derive(Clone, Debug)]
pub enum Diagram {
    Flow(FlowGraph),
    Sequence(SeqDiagram),
    Pie(PieChart),
    Mindmap(Mindmap),
    Timeline(Timeline),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Td,
    Bt,
    Lr,
    Rl,
}

impl Dir {
    fn horizontal(self) -> bool {
        matches!(self, Dir::Lr | Dir::Rl)
    }
    fn reversed(self) -> bool {
        matches!(self, Dir::Bt | Dir::Rl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeShape {
    Rect,
    Rounded,
    Stadium,
    Diamond,
    Circle,
    DoubleCircle,
    Cylinder,
    Hexagon,
    Subroutine,
    StartDot,
    EndDot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NodeStyle {
    pub fill: Option<u32>,
    pub stroke: Option<u32>,
    pub color: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: NodeShape,
    pub style: NodeStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeStyle {
    Solid,
    Dotted,
    Thick,
}

#[derive(Clone, Debug)]
pub struct FlowEdge {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub style: EdgeStyle,
    pub arrow_end: bool,
    pub arrow_start: bool,
}

#[derive(Clone, Debug)]
pub struct Subgraph {
    pub title: String,
    pub nodes: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct FlowGraph {
    pub dir: Dir,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub subgraphs: Vec<Subgraph>,
}

#[derive(Clone, Debug)]
pub struct SeqParticipant {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub enum SeqItem {
    Message { from: usize, to: usize, label: String, dashed: bool, open: bool },
    Note { from: usize, to: usize, pos: NotePos, text: String },
    BlockStart { kind: String, label: String },
    BlockElse { label: String },
    BlockEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotePos {
    Left,
    Right,
    Over,
}

#[derive(Clone, Debug)]
pub struct SeqDiagram {
    pub participants: Vec<SeqParticipant>,
    pub items: Vec<SeqItem>,
}

#[derive(Clone, Debug)]
pub struct PieChart {
    pub title: Option<String>,
    pub show_data: bool,
    pub slices: Vec<(String, f64)>,
}

#[derive(Clone, Debug)]
pub struct MindNode {
    pub label: String,
    pub children: Vec<MindNode>,
}

#[derive(Clone, Debug)]
pub struct Mindmap {
    pub root: MindNode,
}

#[derive(Clone, Debug)]
pub struct TimelineEntry {
    pub period: String,
    pub events: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Timeline {
    pub title: Option<String>,
    pub entries: Vec<TimelineEntry>,
}

// ---- Parser

pub fn parse(src: &str) -> Option<Diagram> {
    let clean = strip_frontmatter_and_comments(src);
    let first = clean.first()?.trim();
    let head = first.split_whitespace().next().unwrap_or("");
    let rest = first[head.len()..].trim();
    match head {
        "flowchart" | "graph" => parse_flowchart(rest, &clean[1..]).map(Diagram::Flow),
        "sequenceDiagram" => parse_sequence(&clean[1..]).map(Diagram::Sequence),
        "stateDiagram" | "stateDiagram-v2" => parse_state(&clean[1..]).map(Diagram::Flow),
        "pie" => parse_pie(rest, &clean[1..]).map(Diagram::Pie),
        "mindmap" => parse_mindmap(&clean[1..]).map(Diagram::Mindmap),
        "timeline" => parse_timeline(&clean[1..]).map(Diagram::Timeline),
        "classDiagram" => parse_class(&clean[1..]).map(Diagram::Flow),
        "erDiagram" => parse_er(&clean[1..]).map(Diagram::Flow),
        _ => None,
    }
}

fn strip_frontmatter_and_comments(src: &str) -> Vec<String> {
    let mut lines: Vec<&str> = src.lines().collect();
    // Skip leading blank/comment lines before checking frontmatter.
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with("%%") {
            i += 1;
            continue;
        }
        if t == "---" {
            i += 1;
            while i < lines.len() && lines[i].trim() != "---" {
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            continue;
        }
        break;
    }
    lines.drain(..i);
    let mut out = Vec::new();
    for line in lines {
        let stripped = strip_line_comment(line);
        if !stripped.trim().is_empty() {
            out.push(stripped.to_string());
        }
    }
    out
}

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quote = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
            in_quote = !in_quote;
        } else if !in_quote && bytes[i] == b'%' && bytes.get(i + 1) == Some(&b'%') {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn clean_label(s: &str) -> String {
    let s = s.trim();
    let s = if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('`') && s.ends_with('`'))) {
        &s[1..s.len() - 1]
    } else {
        s
    };
    let s = s
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("<BR/>", "\n")
        .replace("<BR>", "\n")
        .replace("\\n", "\n")
        .replace("\\\"", "\"")
        .replace("#quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    s.trim().to_string()
}

fn parse_hex_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() == 6 {
        u32::from_str_radix(s, 16).ok()
    } else if s.len() == 3 {
        let b = s.as_bytes();
        let d = |c: u8| char::from(c).to_digit(16);
        let (r, g, bl) = (d(b[0])?, d(b[1])?, d(b[2])?);
        Some(((r * 17) << 16) | ((g * 17) << 8) | (bl * 17))
    } else {
        None
    }
}

fn parse_style_props(props: &str) -> NodeStyle {
    let mut st = NodeStyle::default();
    for part in props.split(',') {
        let Some((k, v)) = part.split_once(':') else { continue };
        match k.trim() {
            "fill" => st.fill = parse_hex_color(v),
            "stroke" => st.stroke = parse_hex_color(v),
            "color" => st.color = parse_hex_color(v),
            _ => {}
        }
    }
    st
}

/// Split statements on `;` outside quotes and brackets.
fn split_statements(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_quote = false;
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            '[' | '(' | '{' if !in_quote => depth += 1,
            ']' | ')' | '}' if !in_quote => depth = (depth - 1).max(0),
            ';' if !in_quote && depth == 0 => {
                let s = line[start..i].trim();
                if !s.is_empty() {
                    out.push(s);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = line[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

// ---- Flowchart parser

struct FlowBuilder {
    dir: Dir,
    nodes: Vec<FlowNode>,
    index: HashMap<String, usize>,
    edges: Vec<FlowEdge>,
    subgraphs: Vec<Subgraph>,
    sg_stack: Vec<usize>,
    classes: HashMap<String, NodeStyle>,
    pending_styles: Vec<(String, NodeStyle)>,
    pending_classes: Vec<(String, String)>,
}

impl FlowBuilder {
    fn new(dir: Dir) -> Self {
        Self {
            dir,
            nodes: Vec::new(),
            index: HashMap::new(),
            edges: Vec::new(),
            subgraphs: Vec::new(),
            sg_stack: Vec::new(),
            classes: HashMap::new(),
            pending_styles: Vec::new(),
            pending_classes: Vec::new(),
        }
    }

    fn upsert(&mut self, id: &str, label: Option<String>, shape: Option<NodeShape>, class: Option<String>) -> usize {
        let idx = if let Some(&i) = self.index.get(id) {
            if let Some(l) = label {
                self.nodes[i].label = l;
            }
            if let Some(s) = shape {
                self.nodes[i].shape = s;
            }
            i
        } else {
            let i = self.nodes.len();
            self.nodes.push(FlowNode {
                id: id.to_string(),
                label: label.unwrap_or_else(|| id.to_string()),
                shape: shape.unwrap_or(NodeShape::Rect),
                style: NodeStyle::default(),
            });
            self.index.insert(id.to_string(), i);
            i
        };
        if let Some(cls) = class {
            self.pending_classes.push((id.to_string(), cls));
        }
        for &sg in &self.sg_stack {
            if !self.subgraphs[sg].nodes.contains(&idx) {
                self.subgraphs[sg].nodes.push(idx);
            }
        }
        idx
    }

    fn finish(mut self) -> Option<FlowGraph> {
        for (id, cls) in self.pending_classes {
            if let Some(&st) = self.classes.get(&cls)
                && let Some(&i) = self.index.get(&id)
            {
                apply_style(&mut self.nodes[i].style, st);
            }
        }
        for (id, st) in self.pending_styles {
            if let Some(&i) = self.index.get(&id) {
                apply_style(&mut self.nodes[i].style, st);
            }
        }
        self.subgraphs.retain(|sg| !sg.nodes.is_empty());
        if self.nodes.is_empty() {
            return None;
        }
        Some(FlowGraph { dir: self.dir, nodes: self.nodes, edges: self.edges, subgraphs: self.subgraphs })
    }
}

fn apply_style(dst: &mut NodeStyle, src: NodeStyle) {
    if src.fill.is_some() { dst.fill = src.fill; }
    if src.stroke.is_some() { dst.stroke = src.stroke; }
    if src.color.is_some() { dst.color = src.color; }
}

fn parse_flowchart(dir_str: &str, lines: &[String]) -> Option<FlowGraph> {
    let dir = match dir_str.split_whitespace().next().unwrap_or("TD") {
        "LR" => Dir::Lr,
        "RL" => Dir::Rl,
        "BT" => Dir::Bt,
        _ => Dir::Td,
    };
    let mut b = FlowBuilder::new(dir);
    for raw in lines {
        for stmt in split_statements(raw) {
            let t = stmt.trim();
            if t.is_empty() {
                continue;
            }
            if t == "end" {
                b.sg_stack.pop();
                continue;
            }
            if let Some(rest) = t.strip_prefix("subgraph").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) {
                let title = parse_subgraph_title(rest.trim());
                let sg_id = b.subgraphs.len();
                b.subgraphs.push(Subgraph { title, nodes: Vec::new() });
                b.sg_stack.push(sg_id);
                continue;
            }
            if let Some(rest) = t.strip_prefix("direction").filter(|r| r.starts_with(char::is_whitespace)) {
                if b.sg_stack.is_empty() {
                    b.dir = match rest.trim() {
                        "LR" => Dir::Lr,
                        "RL" => Dir::Rl,
                        "BT" => Dir::Bt,
                        _ => Dir::Td,
                    };
                }
                continue;
            }
            if let Some(rest) = t.strip_prefix("style").filter(|r| r.starts_with(char::is_whitespace)) {
                let rest = rest.trim();
                if let Some((id, props)) = rest.split_once(char::is_whitespace) {
                    b.pending_styles.push((id.trim().to_string(), parse_style_props(props)));
                }
                continue;
            }
            if let Some(rest) = t.strip_prefix("classDef").filter(|r| r.starts_with(char::is_whitespace)) {
                let rest = rest.trim();
                if let Some((name, props)) = rest.split_once(char::is_whitespace) {
                    b.classes.insert(name.trim().to_string(), parse_style_props(props));
                }
                continue;
            }
            if let Some(rest) = t.strip_prefix("class").filter(|r| r.starts_with(char::is_whitespace)) {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() >= 2 {
                    let cls = parts[1].to_string();
                    for id in parts[0].split(',') {
                        let id = id.trim();
                        if !id.is_empty() {
                            b.pending_classes.push((id.to_string(), cls.clone()));
                        }
                    }
                }
                continue;
            }
            if t.starts_with("linkStyle ") || t.starts_with("click ") || t.starts_with("accTitle") || t.starts_with("accDescr") {
                continue;
            }
            parse_flow_statement(t, &mut b);
        }
    }
    b.finish()
}

fn parse_subgraph_title(rest: &str) -> String {
    if rest.is_empty() {
        return String::new();
    }
    // `id [Title]` or `id["Title"]`
    if let Some(lb) = rest.find('[')
        && rest.ends_with(']')
    {
        return clean_label(&rest[lb + 1..rest.len() - 1]);
    }
    clean_label(rest)
}

#[derive(Clone, Debug)]
struct EdgeOp {
    style: EdgeStyle,
    arrow_start: bool,
    arrow_end: bool,
    label: Option<String>,
}

/// Parses a chain like `A["foo"] -->|yes| B{"bar"} & C["baz"] --> D`.
fn parse_flow_statement(stmt: &str, b: &mut FlowBuilder) {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut ops: Vec<EdgeOp> = Vec::new();
    let mut rest = stmt.trim();
    while !rest.is_empty() {
        let mut group = Vec::new();
        loop {
            rest = rest.trim_start();
            let Some((node_idx, after)) = consume_node(rest, b) else {
                break;
            };
            group.push(node_idx);
            rest = after.trim_start();
            if let Some(r) = rest.strip_prefix('&') {
                rest = r;
            } else {
                break;
            }
        }
        if group.is_empty() {
            break;
        }
        groups.push(group);
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some((op, after)) = consume_edge_op(rest) {
            ops.push(op);
            rest = after.trim_start();
        } else {
            break;
        }
    }
    for (i, op) in ops.into_iter().enumerate() {
        let Some(froms) = groups.get(i) else { break };
        let Some(tos) = groups.get(i + 1) else { break };
        for &f in froms {
            for &t in tos {
                b.edges.push(FlowEdge {
                    from: f,
                    to: t,
                    label: op.label.clone(),
                    style: op.style,
                    arrow_end: op.arrow_end,
                    arrow_start: op.arrow_start,
                });
            }
        }
    }
}

fn consume_node<'a>(s: &'a str, b: &mut FlowBuilder) -> Option<(usize, &'a str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    // Read node identifier up to whitespace or shape opener or edge starter.
    let mut id_end = 0;
    for (i, c) in s.char_indices() {
        if c.is_whitespace() || matches!(c, '[' | '(' | '{' | '&' | ';' | '<' | '=' | '|' | ':') {
            break;
        }
        // Stop before edge operators starting with `-` (e.g. `-->`, `---`, `-.->`, `-- text -->`).
        if c == '-' && i > 0 {
            let rem = &s[i..];
            if rem.starts_with("-->") || rem.starts_with("---") || rem.starts_with("-.") || rem.starts_with("-- ") || rem.starts_with("--o") || rem.starts_with("--x") {
                break;
            }
        }
        id_end = i + c.len_utf8();
    }
    if id_end == 0 {
        return None;
    }
    let id = &s[..id_end];
    let mut rest = &s[id_end..];
    let mut label = None;
    let mut shape = None;

    // Optional shape bracket right after the id.
    let shape_delims: &[(&str, &str, NodeShape)] = &[
        ("(((", ")))", NodeShape::DoubleCircle),
        ("((", "))", NodeShape::Circle),
        ("([", "])", NodeShape::Stadium),
        ("[[", "]]", NodeShape::Subroutine),
        ("[(", ")]", NodeShape::Cylinder),
        ("{{", "}}", NodeShape::Hexagon),
        ("[/", "/]", NodeShape::Rect),
        ("[\\", "\\]", NodeShape::Rect),
        ("[/", "\\]", NodeShape::Rect),
        ("[\\", "/]", NodeShape::Rect),
        ("[", "]", NodeShape::Rect),
        ("(", ")", NodeShape::Rounded),
        ("{", "}", NodeShape::Diamond),
    ];
    for &(open, close, sh) in shape_delims {
        if let Some(after_open) = rest.strip_prefix(open) {
            if let Some((inner, after_close)) = take_balanced(after_open, open, close) {
                label = Some(clean_label(inner));
                shape = Some(sh);
                rest = after_close;
            }
            break;
        }
    }

    // Optional `:::className` suffix.
    let mut class = None;
    if let Some(after_cls) = rest.strip_prefix(":::") {
        let cls_end = after_cls.find(|c: char| c.is_whitespace() || matches!(c, '&' | ';' | '-')).unwrap_or(after_cls.len());
        if cls_end > 0 {
            class = Some(after_cls[..cls_end].to_string());
            rest = &after_cls[cls_end..];
        }
    }

    let idx = b.upsert(id, label, shape, class);
    Some((idx, rest))
}

/// Finds the matching `close` delimiter respecting double-quoted strings.
fn take_balanced<'a>(s: &'a str, open: &str, close: &str) -> Option<(&'a str, &'a str)> {
    let mut in_quote = false;
    let mut i = 0;
    let bytes = s.as_bytes();
    let mut nest = 0usize;
    let open_ch = open.chars().next()?;
    let close_ch = close.chars().next()?;
    while i < bytes.len() {
        let ch = s[i..].chars().next()?;
        if ch == '"' && (i == 0 || bytes[i - 1] != b'\\') {
            in_quote = !in_quote;
            i += 1;
            continue;
        }
        if !in_quote {
            if nest == 0 && s[i..].starts_with(close) {
                return Some((&s[..i], &s[i + close.len()..]));
            }
            if open.len() == 1 && close.len() == 1 {
                if ch == open_ch {
                    nest += 1;
                } else if ch == close_ch && nest > 0 {
                    nest -= 1;
                }
            }
        }
        i += ch.len_utf8();
    }
    None
}

fn consume_edge_op(s: &str) -> Option<(EdgeOp, &str)> {
    let s = s.trim_start();

    // 1. Inline-label forms: `-- text -->`, `-- text ---`, `-. text .->`, `-. text .-`, `== text ==>`, `== text ===`
    let inline_patterns: &[(&str, &str, EdgeStyle, bool)] = &[
        ("-- ", "-->", EdgeStyle::Solid, true),
        ("-- ", "---", EdgeStyle::Solid, false),
        ("-. ", ".->", EdgeStyle::Dotted, true),
        ("-. ", ".-", EdgeStyle::Dotted, false),
        ("== ", "==>", EdgeStyle::Thick, true),
        ("== ", "===", EdgeStyle::Thick, false),
    ];
    for &(start, end, style, arrow) in inline_patterns {
        if let Some(after) = s.strip_prefix(start)
            && let Some(pos) = after.find(end)
        {
            let lbl = clean_label(&after[..pos]);
            let rest = &after[pos + end.len()..];
            return Some((
                EdgeOp { style, arrow_start: false, arrow_end: arrow, label: (!lbl.is_empty()).then_some(lbl) },
                rest,
            ));
        }
    }

    // 2. Direct arrow tokens, longest match first.
    let tokens: &[(&str, EdgeStyle, bool, bool)] = &[
        ("<-->", EdgeStyle::Solid, true, true),
        ("o--o", EdgeStyle::Solid, false, false),
        ("x--x", EdgeStyle::Solid, false, false),
        ("<==>", EdgeStyle::Thick, true, true),
        ("<-.->", EdgeStyle::Dotted, true, true),
        ("-..->", EdgeStyle::Dotted, false, true),
        ("-.->", EdgeStyle::Dotted, false, true),
        ("-.-", EdgeStyle::Dotted, false, false),
        ("---->", EdgeStyle::Solid, false, true),
        ("--->", EdgeStyle::Solid, false, true),
        ("-->", EdgeStyle::Solid, false, true),
        ("--o", EdgeStyle::Solid, false, true),
        ("--x", EdgeStyle::Solid, false, true),
        ("----", EdgeStyle::Solid, false, false),
        ("---", EdgeStyle::Solid, false, false),
        ("===>", EdgeStyle::Thick, false, true),
        ("==>", EdgeStyle::Thick, false, true),
        ("===", EdgeStyle::Thick, false, false),
        ("~~~", EdgeStyle::Dotted, false, false),
    ];
    for &(tok, style, a_start, a_end) in tokens {
        if let Some(mut rest) = s.strip_prefix(tok) {
            rest = rest.trim_start();
            let mut label = None;
            if let Some(after_pipe) = rest.strip_prefix('|')
                && let Some(end_pipe) = after_pipe.find('|')
            {
                let lbl = clean_label(&after_pipe[..end_pipe]);
                if !lbl.is_empty() {
                    label = Some(lbl);
                }
                rest = &after_pipe[end_pipe + 1..];
            }
            return Some((EdgeOp { style, arrow_start: a_start, arrow_end: a_end, label }, rest));
        }
    }
    None
}

// ---- State diagram parser (reuses FlowGraph)

fn parse_state(lines: &[String]) -> Option<FlowGraph> {
    let mut b = FlowBuilder::new(Dir::Td);
    let mut start_count = 0usize;
    let mut end_count = 0usize;
    for raw in lines {
        let t = raw.trim();
        if t.is_empty() || t == "{" || t == "}" || t.starts_with("note ") || t == "end note" {
            continue;
        }
        if let Some(rest) = t.strip_prefix("direction").filter(|r| r.starts_with(char::is_whitespace)) {
            b.dir = match rest.trim() {
                "LR" => Dir::Lr,
                "RL" => Dir::Rl,
                "BT" => Dir::Bt,
                _ => Dir::Td,
            };
            continue;
        }
        if let Some(rest) = t.strip_prefix("state ") {
            // `state "Description" as S1`
            if let Some((desc, id)) = rest.split_once(" as ") {
                let id = id.trim().trim_end_matches('{').trim();
                b.upsert(id, Some(clean_label(desc)), Some(NodeShape::Rounded), None);
            }
            continue;
        }
        if let Some((lhs, rhs)) = t.split_once("-->") {
            let from_raw = lhs.trim();
            let (to_raw, label) = match rhs.split_once(':') {
                Some((to, lbl)) => (to.trim(), Some(clean_label(lbl)).filter(|s| !s.is_empty())),
                None => (rhs.trim(), None),
            };
            let from = if from_raw == "[*]" {
                start_count += 1;
                b.upsert(&format!("__start_{start_count}"), Some(String::new()), Some(NodeShape::StartDot), None)
            } else {
                b.upsert(from_raw, None, Some(NodeShape::Rounded), None)
            };
            let to = if to_raw == "[*]" {
                end_count += 1;
                b.upsert(&format!("__end_{end_count}"), Some(String::new()), Some(NodeShape::EndDot), None)
            } else {
                b.upsert(to_raw, None, Some(NodeShape::Rounded), None)
            };
            b.edges.push(FlowEdge { from, to, label, style: EdgeStyle::Solid, arrow_end: true, arrow_start: false });
        } else if let Some((id, desc)) = t.split_once(':') {
            let id = id.trim();
            if !id.is_empty() && !id.contains(' ') {
                let lbl = clean_label(desc);
                b.upsert(id, Some(format!("{id}\n{lbl}")), Some(NodeShape::Rounded), None);
            }
        }
    }
    b.finish()
}

// ---- Class & ER diagram parsers (reuses FlowGraph)

fn parse_class(lines: &[String]) -> Option<FlowGraph> {
    let mut b = FlowBuilder::new(Dir::Td);
    let mut cur_class: Option<String> = None;
    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    for raw in lines {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if t == "}" {
            cur_class = None;
            continue;
        }
        if let Some(ref c) = cur_class {
            members.entry(c.clone()).or_default().push(t.to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("class ") {
            let name = rest.trim_end_matches('{').split_whitespace().next().unwrap_or("");
            if !name.is_empty() {
                b.upsert(name, None, Some(NodeShape::Rect), None);
                if rest.contains('{') {
                    cur_class = Some(name.to_string());
                }
            }
            continue;
        }
        let rels: &[(&str, EdgeStyle, bool, bool)] = &[
            ("<|--", EdgeStyle::Solid, true, false),
            ("--|>", EdgeStyle::Solid, false, true),
            ("<|..", EdgeStyle::Dotted, true, false),
            ("..|>", EdgeStyle::Dotted, false, true),
            ("*--", EdgeStyle::Solid, true, false),
            ("--*", EdgeStyle::Solid, false, true),
            ("o--", EdgeStyle::Solid, true, false),
            ("--o", EdgeStyle::Solid, false, true),
            ("<--", EdgeStyle::Solid, true, false),
            ("-->", EdgeStyle::Solid, false, true),
            ("<..", EdgeStyle::Dotted, true, false),
            ("..>", EdgeStyle::Dotted, false, true),
            ("--", EdgeStyle::Solid, false, false),
            ("..", EdgeStyle::Dotted, false, false),
        ];
        let mut matched = false;
        for &(tok, style, a_start, a_end) in rels {
            if let Some((l, r)) = t.split_once(tok) {
                let from_id = l.split_whitespace().next().unwrap_or("").trim_matches('"');
                let (r_part, lbl) = match r.split_once(':') {
                    Some((a, b)) => (a, Some(clean_label(b)).filter(|s| !s.is_empty())),
                    None => (r, None),
                };
                let to_id = r_part.split_whitespace().last().unwrap_or("").trim_matches('"');
                if !from_id.is_empty() && !to_id.is_empty() {
                    let f = b.upsert(from_id, None, Some(NodeShape::Rect), None);
                    let to = b.upsert(to_id, None, Some(NodeShape::Rect), None);
                    b.edges.push(FlowEdge { from: f, to, label: lbl, style, arrow_end: a_end, arrow_start: a_start });
                    matched = true;
                }
                break;
            }
        }
        if !matched && let Some((id, member)) = t.split_once(':') {
            let id = id.trim();
            if !id.is_empty() && !id.contains(' ') {
                b.upsert(id, None, Some(NodeShape::Rect), None);
                members.entry(id.to_string()).or_default().push(member.trim().to_string());
            }
        }
    }
    for (id, ms) in members {
        if let Some(&idx) = b.index.get(&id) {
            let mut lbl = id;
            for m in ms.into_iter().take(6) {
                lbl.push('\n');
                lbl.push_str(&m);
            }
            b.nodes[idx].label = lbl;
        }
    }
    b.finish()
}

fn parse_er(lines: &[String]) -> Option<FlowGraph> {
    let mut b = FlowBuilder::new(Dir::Lr);
    let mut cur_ent: Option<String> = None;
    let mut fields: HashMap<String, Vec<String>> = HashMap::new();
    for raw in lines {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if t == "}" {
            cur_ent = None;
            continue;
        }
        if let Some(ref e) = cur_ent {
            fields.entry(e.clone()).or_default().push(t.to_string());
            continue;
        }
        if let Some(name) = t.strip_suffix('{').map(str::trim).filter(|s| !s.is_empty() && !s.contains(' ')) {
            b.upsert(name, None, Some(NodeShape::Rect), None);
            cur_ent = Some(name.to_string());
            continue;
        }
        // `A ||--o{ B : places`
        if let Some((rel_part, lbl_part)) = t.split_once(':') {
            let parts: Vec<&str> = rel_part.split_whitespace().collect();
            if parts.len() >= 3 {
                let from_id = parts[0];
                let rel = parts[1];
                let to_id = parts[2];
                let style = if rel.contains("..") { EdgeStyle::Dotted } else { EdgeStyle::Solid };
                let f = b.upsert(from_id, None, Some(NodeShape::Rect), None);
                let to = b.upsert(to_id, None, Some(NodeShape::Rect), None);
                let lbl = clean_label(lbl_part);
                b.edges.push(FlowEdge { from: f, to, label: (!lbl.is_empty()).then_some(lbl), style, arrow_end: true, arrow_start: false });
            }
        }
    }
    for (id, fs) in fields {
        if let Some(&idx) = b.index.get(&id) {
            let mut lbl = id;
            for f in fs.into_iter().take(6) {
                lbl.push('\n');
                lbl.push_str(&f);
            }
            b.nodes[idx].label = lbl;
        }
    }
    b.finish()
}

// ---- Sequence diagram parser

fn parse_sequence(lines: &[String]) -> Option<SeqDiagram> {
    let mut participants: Vec<SeqParticipant> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut items: Vec<SeqItem> = Vec::new();

    let ensure = |id: &str, label: Option<String>, ps: &mut Vec<SeqParticipant>, idx: &mut HashMap<String, usize>| -> usize {
        if let Some(&i) = idx.get(id) {
            if let Some(l) = label {
                ps[i].label = l;
            }
            i
        } else {
            let i = ps.len();
            ps.push(SeqParticipant { id: id.to_string(), label: label.unwrap_or_else(|| id.to_string()) });
            idx.insert(id.to_string(), i);
            i
        }
    };

    for raw in lines {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("autonumber") || t.starts_with("activate ") || t.starts_with("deactivate ") {
            continue;
        }
        if let Some(rest) = t.strip_prefix("participant ").or_else(|| t.strip_prefix("actor ")) {
            if let Some((id, lbl)) = rest.split_once(" as ") {
                ensure(id.trim(), Some(clean_label(lbl)), &mut participants, &mut index);
            } else {
                let id = rest.trim();
                ensure(id, None, &mut participants, &mut index);
            }
            continue;
        }
        if t == "end" {
            items.push(SeqItem::BlockEnd);
            continue;
        }
        if let Some(rest) = t.strip_prefix("else").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) {
            items.push(SeqItem::BlockElse { label: clean_label(rest) });
            continue;
        }
        let block_kw = ["loop", "alt", "opt", "par", "critical", "break", "rect"].iter().find(|&&kw| {
            t == kw || t.strip_prefix(kw).is_some_and(|r| r.starts_with(char::is_whitespace))
        });
        if let Some(&kw) = block_kw {
            let lbl = clean_label(t[kw.len()..].trim());
            items.push(SeqItem::BlockStart { kind: kw.to_string(), label: lbl });
            continue;
        }
        if let Some(rest) = t.strip_prefix("Note ").or_else(|| t.strip_prefix("note ")) {
            if let Some((where_part, text)) = rest.split_once(':') {
                let wp = where_part.trim();
                let (pos, targets) = if let Some(r) = wp.strip_prefix("left of ").or_else(|| wp.strip_prefix("Left of ")) {
                    (NotePos::Left, r)
                } else if let Some(r) = wp.strip_prefix("right of ").or_else(|| wp.strip_prefix("Right of ")) {
                    (NotePos::Right, r)
                } else if let Some(r) = wp.strip_prefix("over ").or_else(|| wp.strip_prefix("Over ")) {
                    (NotePos::Over, r)
                } else {
                    continue;
                };
                let ids: Vec<&str> = targets.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
                if let Some(&first) = ids.first() {
                    let a = ensure(first, None, &mut participants, &mut index);
                    let b = ids.get(1).map(|&id| ensure(id, None, &mut participants, &mut index)).unwrap_or(a);
                    items.push(SeqItem::Note { from: a, to: b, pos, text: clean_label(text) });
                }
            }
            continue;
        }
        // Messages: `A->>B: text`, `A-->>B: text`, `A->B: text`, `A-->B: text`, `A-xB: text`, `A-)B: text`
        let arrows: &[(&str, bool, bool)] = &[
            ("-->>", true, false),
            ("->>", false, false),
            ("-->", true, true),
            ("->", false, true),
            ("--x", true, false),
            ("-x", false, false),
            ("--)", true, false),
            ("-)", false, false),
        ];
        for &(tok, dashed, open) in arrows {
            if let Some((lhs, rhs)) = t.split_once(tok) {
                let from_id = lhs.trim();
                let (to_part, msg) = match rhs.split_once(':') {
                    Some((a, b)) => (a, clean_label(b)),
                    None => (rhs, String::new()),
                };
                let to_id = to_part.trim().trim_start_matches(['+', '-']).trim();
                if !from_id.is_empty() && !to_id.is_empty() {
                    let from = ensure(from_id, None, &mut participants, &mut index);
                    let to = ensure(to_id, None, &mut participants, &mut index);
                    items.push(SeqItem::Message { from, to, label: msg, dashed, open });
                }
                break;
            }
        }
    }

    if participants.is_empty() {
        return None;
    }
    Some(SeqDiagram { participants, items })
}

// ---- Pie parser

fn parse_pie(header_rest: &str, lines: &[String]) -> Option<PieChart> {
    let show_data = header_rest.contains("showData");
    let mut title = header_rest.split_once("title").map(|(_, t)| clean_label(t)).filter(|s| !s.is_empty());
    let mut slices = Vec::new();
    for raw in lines {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("title ") {
            title = Some(clean_label(rest));
            continue;
        }
        if let Some((lbl, val)) = t.split_once(':')
            && let Ok(v) = val.trim().parse::<f64>()
            && v > 0.0
        {
            slices.push((clean_label(lbl), v));
        }
    }
    if slices.is_empty() {
        return None;
    }
    Some(PieChart { title, show_data, slices })
}

// ---- Mindmap parser

fn strip_mind_shape(s: &str) -> String {
    let s = s.trim();
    for (o, c) in [("((", "))"), ("(", ")"), ("[", "]"), ("{{", "}}"), ("))", "((")] {
        if let Some(inner) = s.strip_prefix(o).and_then(|r| r.strip_suffix(c)) {
            return clean_label(inner);
        }
    }
    // `root((Title))`
    if let Some(p) = s.find("((")
        && s.ends_with("))")
    {
        return clean_label(&s[p + 2..s.len() - 2]);
    }
    clean_label(s)
}

fn parse_mindmap(lines: &[String]) -> Option<Mindmap> {
    let mut entries: Vec<(usize, String)> = Vec::new();
    for raw in lines {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("::icon(") {
            continue;
        }
        let ind = raw.chars().take_while(|c| matches!(c, ' ' | '\t')).map(|c| if c == '\t' { 4 } else { 1 }).sum();
        entries.push((ind, strip_mind_shape(t)));
    }
    if entries.is_empty() {
        return None;
    }
    fn build(entries: &[(usize, String)], i: &mut usize) -> MindNode {
        let (ind, ref label) = entries[*i];
        *i += 1;
        let mut children = Vec::new();
        while *i < entries.len() && entries[*i].0 > ind {
            children.push(build(entries, i));
        }
        MindNode { label: label.clone(), children }
    }
    let mut i = 0;
    let root = build(&entries, &mut i);
    Some(Mindmap { root })
}

// ---- Timeline parser

fn parse_timeline(lines: &[String]) -> Option<Timeline> {
    let mut title = None;
    let mut entries: Vec<TimelineEntry> = Vec::new();
    for raw in lines {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("title ") {
            title = Some(clean_label(rest));
            continue;
        }
        if t.starts_with("section ") {
            continue;
        }
        if let Some(rest) = t.strip_prefix(':') {
            if let Some(last) = entries.last_mut() {
                for ev in rest.split(':').map(clean_label).filter(|s| !s.is_empty()) {
                    last.events.push(ev);
                }
            }
            continue;
        }
        let parts: Vec<String> = t.split(':').map(clean_label).collect();
        if let Some((period, evs)) = parts.split_first()
            && !period.is_empty()
        {
            entries.push(TimelineEntry {
                period: period.clone(),
                events: evs.iter().filter(|s| !s.is_empty()).cloned().collect(),
            });
        }
    }
    if entries.is_empty() {
        return None;
    }
    Some(Timeline { title, entries })
}

// ---- Text measurement fallback (for SVG export & unit tests)

pub fn estimate_text(text: &str, font_size: f32, bold: bool) -> (f32, f32) {
    let mut max_w = 0.0f32;
    let lines: Vec<&str> = text.split('\n').collect();
    let bold_scale = if bold { 1.05 } else { 1.0 };
    for line in &lines {
        let w: f32 = line
            .chars()
            .map(|c| {
                if c.is_ascii() {
                    if matches!(c, 'i' | 'l' | 'I' | '1' | '.' | ',' | ':' | ';' | '|' | ' ') { 0.36 } else { 0.60 }
                } else {
                    1.02
                }
            })
            .sum::<f32>()
            * font_size
            * bold_scale;
        max_w = max_w.max(w);
    }
    let line_h = (font_size * 1.42).round();
    (max_w.ceil(), (lines.len().max(1) as f32) * line_h)
}

// ---- Layout engine

pub fn layout(diagram: &Diagram, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Scene {
    match diagram {
        Diagram::Flow(g) => layout_flow(g, measure),
        Diagram::Sequence(s) => layout_sequence(s, measure),
        Diagram::Pie(p) => layout_pie(p, measure),
        Diagram::Mindmap(m) => layout_mindmap(m, measure),
        Diagram::Timeline(t) => layout_timeline(t, measure),
    }
}

pub fn layout_estimated(diagram: &Diagram) -> Scene {
    layout(diagram, &estimate_text)
}

fn measure_lines(text: &str, font_size: f32, bold: bool, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> (f32, f32, Vec<String>) {
    let lines: Vec<String> = text.split('\n').map(|s| s.trim().to_string()).collect();
    let mut w = 0.0f32;
    let mut line_h = (font_size * 1.42).round();
    for l in &lines {
        let (lw, lh) = measure(if l.is_empty() { " " } else { l }, font_size, bold);
        w = w.max(lw);
        line_h = line_h.max(lh);
    }
    (w, line_h * lines.len().max(1) as f32, lines)
}

// ---- Flowchart layout (Sugiyama-style layered DAG)

fn layout_flow(g: &FlowGraph, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Scene {
    let n = g.nodes.len();
    let font_size = 13.5f32;

    // 1. Measure every node box.
    let mut node_sizes: Vec<(f32, f32)> = Vec::with_capacity(n);
    let mut node_lines: Vec<Vec<String>> = Vec::with_capacity(n);
    for node in &g.nodes {
        match node.shape {
            NodeShape::StartDot | NodeShape::EndDot => {
                node_sizes.push((22., 22.));
                node_lines.push(vec![]);
            }
            _ => {
                let (tw, th, lines) = measure_lines(&node.label, font_size, false, measure);
                let (w, h) = match node.shape {
                    NodeShape::Diamond => ((tw + 44.).max(92.), (th + 34.).max(56.)),
                    NodeShape::Circle | NodeShape::DoubleCircle => {
                        let d = (tw.max(th) + 30.).max(52.);
                        (d, d)
                    }
                    NodeShape::Cylinder => ((tw + 38.).max(96.), (th + 30.).max(48.)),
                    NodeShape::Hexagon => ((tw + 48.).max(100.), (th + 22.).max(40.)),
                    _ => ((tw + 36.).max(88.), (th + 20.).max(38.)),
                };
                node_sizes.push((w.ceil(), h.ceil()));
                node_lines.push(lines);
            }
        }
    }

    // 2. Break cycles via DFS to identify back-edges.
    let mut adj: Vec<Vec<usize>> = vec![vec![]; n];
    for (ei, e) in g.edges.iter().enumerate() {
        if e.from != e.to {
            adj[e.from].push(ei);
        }
    }
    let mut state = vec![0u8; n]; // 0=unvisited, 1=on-stack, 2=done
    let mut back_edge = vec![false; g.edges.len()];
    fn dfs(u: usize, g: &FlowGraph, adj: &[Vec<usize>], state: &mut [u8], back: &mut [bool]) {
        state[u] = 1;
        for &ei in &adj[u] {
            let v = g.edges[ei].to;
            if state[v] == 1 {
                back[ei] = true;
            } else if state[v] == 0 {
                dfs(v, g, adj, state, back);
            }
        }
        state[u] = 2;
    }
    // Start from roots (zero in-degree) first, then any remaining nodes.
    let mut in_deg = vec![0usize; n];
    for e in &g.edges {
        if e.from != e.to {
            in_deg[e.to] += 1;
        }
    }
    for i in 0..n {
        if in_deg[i] == 0 && state[i] == 0 {
            dfs(i, g, &adj, &mut state, &mut back_edge);
        }
    }
    for i in 0..n {
        if state[i] == 0 {
            dfs(i, g, &adj, &mut state, &mut back_edge);
        }
    }

    // 3. Longest-path layer assignment on DAG edges.
    let mut dag_in = vec![0usize; n];
    let mut dag_out: Vec<Vec<usize>> = vec![vec![]; n];
    for (ei, e) in g.edges.iter().enumerate() {
        if e.from != e.to && !back_edge[ei] {
            dag_out[e.from].push(e.to);
            dag_in[e.to] += 1;
        }
    }
    let mut layer = vec![0usize; n];
    let mut q: VecDeque<usize> = (0..n).filter(|&i| dag_in[i] == 0).collect();
    while let Some(u) = q.pop_front() {
        for &v in &dag_out[u] {
            layer[v] = layer[v].max(layer[u] + 1);
            dag_in[v] -= 1;
            if dag_in[v] == 0 {
                q.push_back(v);
            }
        }
    }
    let max_layer = layer.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![vec![]; max_layer + 1];
    for (i, &l) in layer.iter().enumerate() {
        layers[l].push(i);
    }

    // 4. Crossing reduction (barycenter sweeps).
    let mut parents: Vec<Vec<usize>> = vec![vec![]; n];
    let mut children: Vec<Vec<usize>> = vec![vec![]; n];
    for (ei, e) in g.edges.iter().enumerate() {
        if e.from != e.to && !back_edge[ei] {
            children[e.from].push(e.to);
            parents[e.to].push(e.from);
        }
    }
    let mut order_in_layer = vec![0usize; n];
    let sync_order = |layers: &[Vec<usize>], ord: &mut [usize]| {
        for lay in layers {
            for (pos, &u) in lay.iter().enumerate() {
                ord[u] = pos;
            }
        }
    };
    sync_order(&layers, &mut order_in_layer);
    for _ in 0..4 {
        for l in 1..layers.len() {
            layers[l].sort_by(|&a, &b| {
                let avg = |u: usize| {
                    let ps = &parents[u];
                    if ps.is_empty() { order_in_layer[u] as f32 } else { ps.iter().map(|&p| order_in_layer[p] as f32).sum::<f32>() / ps.len() as f32 }
                };
                avg(a).total_cmp(&avg(b)).then_with(|| a.cmp(&b))
            });
            sync_order(&layers, &mut order_in_layer);
        }
        for l in (0..layers.len().saturating_sub(1)).rev() {
            layers[l].sort_by(|&a, &b| {
                let avg = |u: usize| {
                    let cs = &children[u];
                    if cs.is_empty() { order_in_layer[u] as f32 } else { cs.iter().map(|&c| order_in_layer[c] as f32).sum::<f32>() / cs.len() as f32 }
                };
                avg(a).total_cmp(&avg(b)).then_with(|| a.cmp(&b))
            });
            sync_order(&layers, &mut order_in_layer);
        }
    }

    if g.dir.reversed() {
        layers.reverse();
    }

    // 5. Coordinate assignment (primary axis = flow direction, cross axis = within layer).
    let horiz = g.dir.horizontal();
    let has_labels = g.edges.iter().any(|e| e.label.is_some());
    let layer_gap = if horiz { if has_labels { 64. } else { 44. } } else if has_labels { 46. } else { 32. };
    let node_gap = if horiz { 24. } else { 28. };
    let pad = 20.0f32;

    // Cross-axis span of each layer.
    let layer_cross: Vec<f32> = layers
        .iter()
        .map(|lay| {
            let sum: f32 = lay.iter().map(|&u| if horiz { node_sizes[u].1 } else { node_sizes[u].0 }).sum();
            sum + node_gap * lay.len().saturating_sub(1) as f32
        })
        .collect();
    let max_cross = layer_cross.iter().copied().fold(0.0f32, f32::max);

    let layer_main: Vec<f32> = layers
        .iter()
        .map(|lay| lay.iter().map(|&u| if horiz { node_sizes[u].0 } else { node_sizes[u].1 }).fold(0.0f32, f32::max))
        .collect();

    // Extra padding if subgraphs exist.
    let sg_pad_x = if g.subgraphs.is_empty() { 0. } else { 18. };
    let sg_pad_top = if g.subgraphs.is_empty() { 0. } else { 28. };

    // Center coordinates (cx, cy) of each node.
    let mut pos = vec![(0.0f32, 0.0f32); n];
    let mut main_cursor = pad + sg_pad_top;
    for (li, lay) in layers.iter().enumerate() {
        let span = layer_cross[li];
        let mut cross_cursor = pad + sg_pad_x + (max_cross - span) / 2.;
        for &u in lay {
            let (w, h) = node_sizes[u];
            if horiz {
                let cx = main_cursor + layer_main[li] / 2.;
                let cy = cross_cursor + h / 2.;
                pos[u] = (cx, cy);
                cross_cursor += h + node_gap;
            } else {
                let cx = cross_cursor + w / 2.;
                let cy = main_cursor + layer_main[li] / 2.;
                pos[u] = (cx, cy);
                cross_cursor += w + node_gap;
            }
        }
        main_cursor += layer_main[li] + layer_gap;
    }

    let mut items = Vec::new();
    let mut max_x = 0.0f32;
    let mut max_y = 0.0f32;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut track = |x0: f32, y0: f32, x1: f32, y1: f32| {
        min_x = min_x.min(x0.min(x1));
        min_y = min_y.min(y0.min(y1));
        max_x = max_x.max(x0.max(x1));
        max_y = max_y.max(y0.max(y1));
    };

    // 6. Emit subgraph boxes behind everything.
    for sg in &g.subgraphs {
        let (mut sx0, mut sy0, mut sx1, mut sy1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &u in &sg.nodes {
            let (cx, cy) = pos[u];
            let (w, h) = node_sizes[u];
            sx0 = sx0.min(cx - w / 2.);
            sy0 = sy0.min(cy - h / 2.);
            sx1 = sx1.max(cx + w / 2.);
            sy1 = sy1.max(cy + h / 2.);
        }
        if sx0.is_finite() {
            let top_extra = if sg.title.is_empty() { 14. } else { 30. };
            let (x, y, w, h) = (sx0 - 16., sy0 - top_extra, (sx1 - sx0) + 32., (sy1 - sy0) + top_extra + 14.);
            track(x, y, x + w, y + h);
            items.push(Primitive::RoundRect {
                x, y, w, h, r: 10.,
                fill: Some(Role::SubgraphBg),
                stroke: Some((Role::SubgraphBorder, 1.)),
                dashed: true,
            });
            if !sg.title.is_empty() {
                items.push(Primitive::Text {
                    x: x + 12.,
                    y: y + 15.,
                    lines: vec![sg.title.clone()],
                    size: 12.,
                    bold: true,
                    color: Role::MutedText,
                    align: TextAlign::Left,
                });
            }
        }
    }

    // 7. Emit edges (under nodes, labels over edges).
    let mut edge_labels: Vec<Primitive> = Vec::new();
    let mut back_count = 0usize;
    for (ei, e) in g.edges.iter().enumerate() {
        let (fx, fy) = pos[e.from];
        let (tx, ty) = pos[e.to];
        let (fw, fh) = node_sizes[e.from];
        let (tw, th) = node_sizes[e.to];
        let stroke_w = match e.style {
            EdgeStyle::Thick => 2.5,
            _ => 1.5,
        };
        let dashed = e.style == EdgeStyle::Dotted;

        let (p0, c1, c2, p3, mid) = if e.from == e.to {
            // Self-loop on the right side of the node.
            let p0 = (fx + fw / 2., fy - fh * 0.18);
            let p3 = (fx + fw / 2., fy + fh * 0.18);
            let ox = fx + fw / 2. + 36.;
            let c1 = (ox, fy - fh * 0.65);
            let c2 = (ox, fy + fh * 0.65);
            track(p0.0, c1.1, ox, c2.1);
            (p0, c1, c2, p3, (ox - 6., fy))
        } else if back_edge[ei] {
            // Route cycle back-edges smoothly around the right/bottom side.
            back_count += 1;
            let offset = 28. + (back_count as f32) * 18.;
            if horiz {
                let p0 = (fx, fy + fh / 2.);
                let p3 = (tx, ty + th / 2.);
                let by = (fy + fh / 2.).max(ty + th / 2.) + offset;
                let c1 = (fx, by);
                let c2 = (tx, by);
                track(p0.0, p0.1, p3.0, by);
                (p0, c1, c2, p3, ((fx + tx) / 2., by - 6.))
            } else {
                let p0 = (fx + fw / 2., fy);
                let p3 = (tx + tw / 2., ty);
                let rx = (fx + fw / 2.).max(tx + tw / 2.) + offset;
                let c1 = (rx, fy);
                let c2 = (rx, ty);
                track(p0.0, p0.1, rx, p3.1);
                (p0, c1, c2, p3, (rx - 4., (fy + ty) / 2.))
            }
        } else if horiz {
            let go_right = tx >= fx;
            let p0 = if go_right { (fx + fw / 2., fy) } else { (fx - fw / 2., fy) };
            let p3 = if go_right { (tx - tw / 2., ty) } else { (tx + tw / 2., ty) };
            let mx = (p0.0 + p3.0) / 2.;
            (p0, (mx, p0.1), (mx, p3.1), p3, (mx, (p0.1 + p3.1) / 2.))
        } else {
            let go_down = ty >= fy;
            let p0 = if go_down { (fx, fy + fh / 2.) } else { (fx, fy - fh / 2.) };
            let p3 = if go_down { (tx, ty - th / 2.) } else { (tx, ty + th / 2.) };
            let my = (p0.1 + p3.1) / 2.;
            (p0, (p0.0, my), (p3.0, my), p3, ((p0.0 + p3.0) / 2., my))
        };

        track(p0.0, p0.1, p3.0, p3.1);
        let straight = (p0.0 - p3.0).abs() < 0.5 && (c1.0 - p0.0).abs() < 0.5
            || (p0.1 - p3.1).abs() < 0.5 && (c1.1 - p0.1).abs() < 0.5;
        // Shorten shaft slightly so the arrowhead tip meets the node border cleanly.
        let end_pt = if e.arrow_end { pull_back(p3, c2, 5.5) } else { p3 };
        let start_pt = if e.arrow_start { pull_back(p0, c1, 5.5) } else { p0 };
        if straight {
            items.push(Primitive::Line { x1: start_pt.0, y1: start_pt.1, x2: end_pt.0, y2: end_pt.1, color: Role::Edge, width: stroke_w, dashed });
        } else {
            items.push(Primitive::Cubic { p0: start_pt, c1, c2, p3: end_pt, color: Role::Edge, width: stroke_w, dashed });
        }
        if e.arrow_end {
            items.push(arrow_head(c2, p3, Role::Edge));
        }
        if e.arrow_start {
            items.push(arrow_head(c1, p0, Role::Edge));
        }
        if let Some(ref lbl) = e.label {
            let (lw, lh, lines) = measure_lines(lbl, 11.5, false, measure);
            let (bw, bh) = (lw + 12., lh + 4.);
            track(mid.0 - bw / 2., mid.1 - bh / 2., mid.0 + bw / 2., mid.1 + bh / 2.);
            edge_labels.push(Primitive::RoundRect {
                x: mid.0 - bw / 2., y: mid.1 - bh / 2., w: bw, h: bh, r: 4.,
                fill: Some(Role::LabelBg), stroke: None, dashed: false,
            });
            edge_labels.push(Primitive::Text {
                x: mid.0, y: mid.1, lines, size: 11.5, bold: false, color: Role::MutedText, align: TextAlign::Center,
            });
        }
    }

    // 8. Emit nodes.
    for (i, node) in g.nodes.iter().enumerate() {
        let (cx, cy) = pos[i];
        let (w, h) = node_sizes[i];
        let (x, y) = (cx - w / 2., cy - h / 2.);
        track(x, y, x + w, y + h);
        let fill = node.style.fill.map(Role::Custom).unwrap_or(Role::NodeBg);
        let border = node.style.stroke.map(Role::Custom).unwrap_or(Role::NodeBorder);
        let text_col = node.style.color.map(Role::Custom).unwrap_or(Role::Text);

        match node.shape {
            NodeShape::StartDot => {
                items.push(Primitive::Circle { cx, cy, r: 9., fill: Some(Role::AccentBorder), stroke: None });
            }
            NodeShape::EndDot => {
                items.push(Primitive::Circle { cx, cy, r: 10., fill: Some(Role::NodeBg), stroke: Some((Role::AccentBorder, 1.5)) });
                items.push(Primitive::Circle { cx, cy, r: 5.5, fill: Some(Role::AccentBorder), stroke: None });
            }
            NodeShape::Rect => {
                items.push(Primitive::RoundRect { x, y, w, h, r: 7., fill: Some(fill), stroke: Some((border, 1.25)), dashed: false });
            }
            NodeShape::Rounded => {
                items.push(Primitive::RoundRect { x, y, w, h, r: 14., fill: Some(fill), stroke: Some((border, 1.25)), dashed: false });
            }
            NodeShape::Stadium => {
                items.push(Primitive::RoundRect { x, y, w, h, r: h / 2., fill: Some(fill), stroke: Some((border, 1.25)), dashed: false });
            }
            NodeShape::Subroutine => {
                items.push(Primitive::RoundRect { x, y, w, h, r: 6., fill: Some(fill), stroke: Some((border, 1.25)), dashed: false });
                items.push(Primitive::Line { x1: x + 8., y1: y, x2: x + 8., y2: y + h, color: border, width: 1.25, dashed: false });
                items.push(Primitive::Line { x1: x + w - 8., y1: y, x2: x + w - 8., y2: y + h, color: border, width: 1.25, dashed: false });
            }
            NodeShape::Diamond => {
                let pts = vec![(cx, y), (x + w, cy), (cx, y + h), (x, cy)];
                let dfill = node.style.fill.map(Role::Custom).unwrap_or(Role::AccentBg);
                let dborder = node.style.stroke.map(Role::Custom).unwrap_or(Role::AccentBorder);
                items.push(Primitive::Polygon { pts, fill: Some(dfill), stroke: Some((dborder, 1.25)) });
            }
            NodeShape::Circle => {
                items.push(Primitive::Circle { cx, cy, r: w / 2., fill: Some(fill), stroke: Some((border, 1.25)) });
            }
            NodeShape::DoubleCircle => {
                items.push(Primitive::Circle { cx, cy, r: w / 2., fill: Some(fill), stroke: Some((border, 1.25)) });
                items.push(Primitive::Circle { cx, cy, r: w / 2. - 4., fill: None, stroke: Some((border, 1.1)) });
            }
            NodeShape::Hexagon => {
                let dx = 14.0f32.min(w * 0.2);
                let pts = vec![(x + dx, y), (x + w - dx, y), (x + w, cy), (x + w - dx, y + h), (x + dx, y + h), (x, cy)];
                items.push(Primitive::Polygon { pts, fill: Some(fill), stroke: Some((border, 1.25)) });
            }
            NodeShape::Cylinder => {
                items.push(Primitive::Cylinder { x, y, w, h, fill, stroke: border });
            }
        }
        if !node_lines[i].is_empty() {
            items.push(Primitive::Text {
                x: cx, y: cy, lines: node_lines[i].clone(), size: font_size, bold: false, color: text_col, align: TextAlign::Center,
            });
        }
    }
    items.extend(edge_labels);

    normalize_scene(items, min_x, min_y, max_x, max_y, pad)
}

fn pull_back(tip: (f32, f32), from: (f32, f32), dist: f32) -> (f32, f32) {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.001 {
        return tip;
    }
    let d = dist.min(len * 0.5);
    (tip.0 - dx / len * d, tip.1 - dy / len * d)
}

fn arrow_head(from: (f32, f32), tip: (f32, f32), color: Role) -> Primitive {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let (px, py) = (-uy, ux);
    let l = 8.5f32;
    let w = 4.2f32;
    let base = (tip.0 - ux * l, tip.1 - uy * l);
    let left = (base.0 + px * w, base.1 + py * w);
    let right = (base.0 - px * w, base.1 - py * w);
    Primitive::Polygon { pts: vec![tip, left, right], fill: Some(color), stroke: None }
}

fn normalize_scene(mut items: Vec<Primitive>, min_x: f32, min_y: f32, max_x: f32, max_y: f32, pad: f32) -> Scene {
    if !min_x.is_finite() || !min_y.is_finite() {
        return Scene { width: 100., height: 60., items };
    }
    let dx = pad - min_x;
    let dy = pad - min_y;
    if dx.abs() > 0.01 || dy.abs() > 0.01 {
        for it in &mut items {
            shift_primitive(it, dx, dy);
        }
    }
    Scene {
        width: ((max_x - min_x) + pad * 2.).ceil().max(80.),
        height: ((max_y - min_y) + pad * 2.).ceil().max(48.),
        items,
    }
}

fn shift_primitive(p: &mut Primitive, dx: f32, dy: f32) {
    match p {
        Primitive::RoundRect { x, y, .. } | Primitive::Cylinder { x, y, .. } | Primitive::Text { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        Primitive::Circle { cx, cy, .. } | Primitive::PieWedge { cx, cy, .. } => {
            *cx += dx;
            *cy += dy;
        }
        Primitive::Polygon { pts, .. } => {
            for (x, y) in pts {
                *x += dx;
                *y += dy;
            }
        }
        Primitive::Line { x1, y1, x2, y2, .. } => {
            *x1 += dx;
            *y1 += dy;
            *x2 += dx;
            *y2 += dy;
        }
        Primitive::Cubic { p0, c1, c2, p3, .. } => {
            for pt in [p0, c1, c2, p3] {
                pt.0 += dx;
                pt.1 += dy;
            }
        }
    }
}

// ---- Sequence diagram layout

fn layout_sequence(s: &SeqDiagram, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Scene {
    let pad = 20.0f32;
    let box_h = 36.0f32;
    let mut widths: Vec<f32> = Vec::with_capacity(s.participants.len());
    let mut labels: Vec<Vec<String>> = Vec::with_capacity(s.participants.len());
    for p in &s.participants {
        let (tw, _, lines) = measure_lines(&p.label, 13., true, measure);
        widths.push((tw + 32.).max(88.));
        labels.push(lines);
    }

    // Ensure enough gap between adjacent participants for message labels.
    let mut gaps = vec![44.0f32; s.participants.len().saturating_sub(1)];
    for it in &s.items {
        if let SeqItem::Message { from, to, label, .. } = it
            && from != to
            && !label.is_empty()
        {
            let (lw, _, _) = measure_lines(label, 12., false, measure);
            let (a, b) = ((*from).min(*to), (*from).max(*to));
            if b == a + 1 {
                let need = (lw + 32.) - (widths[a] + widths[b]) / 2.;
                gaps[a] = gaps[a].max(need.max(40.));
            }
        }
    }

    let mut cx: Vec<f32> = Vec::with_capacity(s.participants.len());
    let mut cursor = pad;
    for i in 0..s.participants.len() {
        cx.push(cursor + widths[i] / 2.);
        cursor += widths[i] + gaps.get(i).copied().unwrap_or(0.);
    }
    let mut max_x = cursor + pad;

    let top_y = pad;
    let mut y = top_y + box_h + 26.;
    let mut body_items = Vec::new();
    let mut frame_items = Vec::new();
    let mut frame_stack: Vec<(String, String, f32, Vec<(f32, String)>)> = Vec::new();

    for it in &s.items {
        match it {
            SeqItem::Message { from, to, label, dashed, open } => {
                let (x1, x2) = (cx[*from], cx[*to]);
                if from == to {
                    // Self-message loop.
                    let loop_w = 46.;
                    let loop_h = 26.;
                    if !label.is_empty() {
                        let (lw, _, lines) = measure_lines(label, 12., false, measure);
                        max_x = max_x.max(x1 + loop_w + lw + 24.);
                        body_items.push(Primitive::Text {
                            x: x1 + loop_w + 8., y: y + loop_h / 2., lines, size: 12., bold: false, color: Role::Text, align: TextAlign::Left,
                        });
                    }
                    body_items.push(Primitive::Line { x1, y1: y, x2: x1 + loop_w, y2: y, color: Role::Edge, width: 1.4, dashed: *dashed });
                    body_items.push(Primitive::Line { x1: x1 + loop_w, y1: y, x2: x1 + loop_w, y2: y + loop_h, color: Role::Edge, width: 1.4, dashed: *dashed });
                    body_items.push(Primitive::Line { x1: x1 + loop_w, y1: y + loop_h, x2: x1 + 5., y2: y + loop_h, color: Role::Edge, width: 1.4, dashed: *dashed });
                    body_items.push(arrow_head((x1 + loop_w, y + loop_h), (x1, y + loop_h), Role::Edge));
                    y += loop_h + 24.;
                } else {
                    if !label.is_empty() {
                        let (_, lh, lines) = measure_lines(label, 12., false, measure);
                        body_items.push(Primitive::Text {
                            x: (x1 + x2) / 2., y: y - lh / 2. - 4., lines, size: 12., bold: false, color: Role::Text, align: TextAlign::Center,
                        });
                    }
                    let end = if *open { (x2, y) } else { pull_back((x2, y), (x1, y), 5.5) };
                    body_items.push(Primitive::Line { x1, y1: y, x2: end.0, y2: end.1, color: Role::Edge, width: 1.4, dashed: *dashed });
                    body_items.push(arrow_head((x1, y), (x2, y), Role::Edge));
                    y += 42.;
                }
            }
            SeqItem::Note { from, to, pos, text } => {
                let (tw, th, lines) = measure_lines(text, 12., false, measure);
                let (bw, bh) = ((tw + 20.).max(72.), th + 14.);
                let nx = match pos {
                    NotePos::Left => cx[*from] - bw - 14.,
                    NotePos::Right => cx[*from] + 14.,
                    NotePos::Over => (cx[*from] + cx[*to]) / 2. - bw / 2.,
                };
                max_x = max_x.max(nx + bw + pad);
                body_items.push(Primitive::RoundRect {
                    x: nx, y: y - 10., w: bw, h: bh, r: 5.,
                    fill: Some(Role::AccentBg), stroke: Some((Role::AccentBorder, 1.)), dashed: false,
                });
                body_items.push(Primitive::Text {
                    x: nx + bw / 2., y: y - 10. + bh / 2., lines, size: 12., bold: false, color: Role::Text, align: TextAlign::Center,
                });
                y += bh + 18.;
            }
            SeqItem::BlockStart { kind, label } => {
                frame_stack.push((kind.clone(), label.clone(), y - 14., Vec::new()));
                y += 22.;
            }
            SeqItem::BlockElse { label } => {
                if let Some(top) = frame_stack.last_mut() {
                    top.3.push((y - 12., label.clone()));
                }
                y += 22.;
            }
            SeqItem::BlockEnd => {
                if let Some((kind, label, start_y, elses)) = frame_stack.pop() {
                    let fx0 = (cx.first().copied().unwrap_or(pad) - 56.).max(pad * 0.5);
                    let fx1 = cx.last().copied().unwrap_or(pad) + 56.;
                    let fy1 = y - 8.;
                    frame_items.push(Primitive::RoundRect {
                        x: fx0, y: start_y, w: fx1 - fx0, h: (fy1 - start_y).max(28.), r: 6.,
                        fill: Some(Role::SubgraphBg), stroke: Some((Role::SubgraphBorder, 1.)), dashed: false,
                    });
                    let tag = if label.is_empty() { kind } else { format!("{kind} [{label}]") };
                    frame_items.push(Primitive::Text {
                        x: fx0 + 10., y: start_y + 12., lines: vec![tag], size: 11., bold: true, color: Role::MutedText, align: TextAlign::Left,
                    });
                    for (ey, el) in elses {
                        frame_items.push(Primitive::Line { x1: fx0, y1: ey, x2: fx1, y2: ey, color: Role::SubgraphBorder, width: 1., dashed: true });
                        if !el.is_empty() {
                            frame_items.push(Primitive::Text {
                                x: fx0 + 10., y: ey + 11., lines: vec![format!("[{el}]")], size: 11., bold: false, color: Role::MutedText, align: TextAlign::Left,
                            });
                        }
                    }
                    y += 14.;
                }
            }
        }
    }

    let bottom_y = y;
    let mut items = Vec::new();
    items.extend(frame_items);
    // Lifelines
    for &x in &cx {
        items.push(Primitive::Line { x1: x, y1: top_y + box_h, x2: x, y2: bottom_y, color: Role::SubgraphBorder, width: 1.2, dashed: true });
    }
    // Top & bottom participant boxes
    for (i, &x) in cx.iter().enumerate() {
        let w = widths[i];
        for by in [top_y, bottom_y] {
            items.push(Primitive::RoundRect {
                x: x - w / 2., y: by, w, h: box_h, r: 7.,
                fill: Some(Role::NodeBg), stroke: Some((Role::NodeBorder, 1.25)), dashed: false,
            });
            items.push(Primitive::Text {
                x, y: by + box_h / 2., lines: labels[i].clone(), size: 13., bold: true, color: Role::Text, align: TextAlign::Center,
            });
        }
    }
    items.extend(body_items);
    Scene { width: max_x.ceil().max(180.), height: (bottom_y + box_h + pad).ceil(), items }
}

// ---- Pie chart layout

fn layout_pie(p: &PieChart, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Scene {
    let pad = 20.0f32;
    let title_h = if p.title.is_some() { 30. } else { 0. };
    let r = 82.0f32;
    let cx = pad + r + 8.;
    let cy = pad + title_h + r + 8.;
    let total: f64 = p.slices.iter().map(|(_, v)| *v).sum::<f64>().max(1e-9);

    let mut items = Vec::new();
    if let Some(ref title) = p.title {
        items.push(Primitive::Text {
            x: cx, y: pad + 12., lines: vec![title.clone()], size: 14., bold: true, color: Role::Text, align: TextAlign::Center,
        });
    }

    let mut angle = -std::f32::consts::FRAC_PI_2;
    let legend_x = cx + r + 32.;
    let legend_row = 24.0f32;
    let legend_top = cy - (p.slices.len() as f32 * legend_row) / 2. + legend_row / 2.;
    let mut max_legend_w = 0.0f32;

    for (i, (lbl, val)) in p.slices.iter().enumerate() {
        let frac = (*val / total) as f32;
        let sweep = frac * std::f32::consts::TAU;
        let role = Role::Series((i % 7) as u8);
        items.push(Primitive::PieWedge { cx, cy, r, start_rad: angle, end_rad: angle + sweep, fill: role });
        angle += sweep;

        let ly = legend_top + i as f32 * legend_row;
        items.push(Primitive::RoundRect { x: legend_x, y: ly - 6., w: 12., h: 12., r: 3., fill: Some(role), stroke: None, dashed: false });
        let pct = (frac * 100.).round() as i32;
        let text = if p.show_data { format!("{lbl} ({val}, {pct}%)") } else { format!("{lbl} ({pct}%)") };
        let (tw, _, _) = measure_lines(&text, 12.5, false, measure);
        max_legend_w = max_legend_w.max(tw);
        items.push(Primitive::Text {
            x: legend_x + 20., y: ly, lines: vec![text], size: 12.5, bold: false, color: Role::Text, align: TextAlign::Left,
        });
    }

    let w = (legend_x + 20. + max_legend_w + pad).ceil();
    let h = ((cy + r + pad).max(legend_top + p.slices.len() as f32 * legend_row + pad)).ceil();
    Scene { width: w, height: h, items }
}

// ---- Mindmap layout (left-to-right tree)

fn layout_mindmap(m: &Mindmap, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Scene {
    struct Placed {
        lines: Vec<String>,
        w: f32,
        h: f32,
        sub_h: f32,
        depth: usize,
        branch: u8,
        children: Vec<Placed>,
    }
    let v_gap = 12.0f32;
    let h_gap = 38.0f32;

    fn build_placed(n: &MindNode, depth: usize, branch: u8, v_gap: f32, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Placed {
        let size = if depth == 0 { 14. } else { 13. };
        let (tw, th, lines) = measure_lines(&n.label, size, depth == 0, measure);
        let (w, h) = ((tw + 28.).max(72.), (th + 16.).max(34.));
        let children: Vec<Placed> = n
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| build_placed(c, depth + 1, if depth == 0 { (i % 7) as u8 } else { branch }, v_gap, measure))
            .collect();
        let children_h: f32 = children.iter().map(|c| c.sub_h).sum::<f32>() + v_gap * children.len().saturating_sub(1) as f32;
        let sub_h = h.max(children_h);
        Placed { lines, w, h, sub_h, depth, branch, children }
    }

    fn emit(p: &Placed, x: f32, y_top: f32, items: &mut Vec<Primitive>, max_x: &mut f32, h_gap: f32, v_gap: f32) -> (f32, f32) {
        let cy = y_top + p.sub_h / 2.;
        let cx = x + p.w / 2.;
        *max_x = max_x.max(x + p.w);
        let child_x = x + p.w + h_gap;
        let children_h: f32 = p.children.iter().map(|c| c.sub_h).sum::<f32>() + v_gap * p.children.len().saturating_sub(1) as f32;
        let mut cy_cur = cy - children_h / 2.;
        for c in &p.children {
            let (ccx, ccy) = emit(c, child_x, cy_cur, items, max_x, h_gap, v_gap);
            let p0 = (x + p.w, cy);
            let p3 = (ccx - c.w / 2., ccy);
            let mx = (p0.0 + p3.0) / 2.;
            items.push(Primitive::Cubic { p0, c1: (mx, p0.1), c2: (mx, p3.1), p3, color: Role::Edge, width: 1.4, dashed: false });
            cy_cur += c.sub_h + v_gap;
        }
        let (fill, stroke, r) = if p.depth == 0 {
            (Role::AccentBg, Role::AccentBorder, p.h / 2.)
        } else if p.depth == 1 {
            (Role::NodeBg, Role::Series(p.branch), 8.)
        } else {
            (Role::NodeBg, Role::NodeBorder, 6.)
        };
        items.push(Primitive::RoundRect {
            x, y: cy - p.h / 2., w: p.w, h: p.h, r,
            fill: Some(fill), stroke: Some((stroke, if p.depth <= 1 { 1.6 } else { 1.1 })), dashed: false,
        });
        items.push(Primitive::Text {
            x: cx, y: cy, lines: p.lines.clone(), size: if p.depth == 0 { 14. } else { 13. }, bold: p.depth == 0, color: Role::Text, align: TextAlign::Center,
        });
        (cx, cy)
    }

    let pad = 20.0f32;
    let tree = build_placed(&m.root, 0, 0, v_gap, measure);
    let mut items = Vec::new();
    let mut max_x = 0.0f32;
    emit(&tree, pad, pad, &mut items, &mut max_x, h_gap, v_gap);
    Scene { width: (max_x + pad).ceil(), height: (tree.sub_h + pad * 2.).ceil(), items }
}

// ---- Timeline layout

fn layout_timeline(t: &Timeline, measure: &dyn Fn(&str, f32, bool) -> (f32, f32)) -> Scene {
    let pad = 20.0f32;
    let title_h = if t.title.is_some() { 30. } else { 0. };
    let col_gap = 20.0f32;
    let ev_gap = 10.0f32;

    let mut col_ws = Vec::with_capacity(t.entries.len());
    let mut measured: Vec<(Vec<String>, Vec<(Vec<String>, f32)>)> = Vec::with_capacity(t.entries.len());
    for e in &t.entries {
        let (pw, _, plines) = measure_lines(&e.period, 13., true, measure);
        let mut w = (pw + 28.).max(108.);
        let mut evs = Vec::new();
        for ev in &e.events {
            let (ew, eh, elines) = measure_lines(ev, 12.5, false, measure);
            w = w.max(ew + 24.);
            evs.push((elines, (eh + 16.).max(34.)));
        }
        col_ws.push(w.ceil());
        measured.push((plines, evs));
    }

    let spine_y = pad + title_h + 18.;
    let mut items = Vec::new();
    let mut x = pad;
    let mut max_y = spine_y + 44.;
    let first_cx = x + col_ws.first().copied().unwrap_or(0.) / 2.;
    let mut last_cx = first_cx;

    for (i, (plines, evs)) in measured.into_iter().enumerate() {
        let w = col_ws[i];
        let cx = x + w / 2.;
        last_cx = cx;
        let role = Role::Series((i % 7) as u8);
        // Period header card
        items.push(Primitive::RoundRect { x, y: spine_y, w, h: 36., r: 8., fill: Some(Role::AccentBg), stroke: Some((role, 1.5)), dashed: false });
        items.push(Primitive::Text { x: cx, y: spine_y + 18., lines: plines, size: 13., bold: true, color: Role::Text, align: TextAlign::Center });

        let mut ey = spine_y + 36. + 14.;
        for (elines, eh) in evs {
            items.push(Primitive::Line { x1: cx, y1: ey - 14., x2: cx, y2: ey, color: Role::SubgraphBorder, width: 1.2, dashed: false });
            items.push(Primitive::RoundRect { x, y: ey, w, h: eh, r: 6., fill: Some(Role::NodeBg), stroke: Some((Role::NodeBorder, 1.1)), dashed: false });
            items.push(Primitive::Text { x: cx, y: ey + eh / 2., lines: elines, size: 12.5, bold: false, color: Role::Text, align: TextAlign::Center });
            ey += eh + ev_gap;
            max_y = max_y.max(ey);
        }
        x += w + col_gap;
    }

    let total_w = (x - col_gap + pad).ceil().max(140.);
    if let Some(ref title) = t.title {
        items.push(Primitive::Text {
            x: total_w / 2., y: pad + 10., lines: vec![title.clone()], size: 14., bold: true, color: Role::Text, align: TextAlign::Center,
        });
    }
    if t.entries.len() > 1 {
        items.insert(0, Primitive::Line { x1: first_cx, y1: spine_y + 18., x2: last_cx, y2: spine_y + 18., color: Role::Edge, width: 1.8, dashed: false });
    }
    Scene { width: total_w, height: (max_y + pad).ceil(), items }
}

// ---- SVG export (for HTML / PDF / Print)

pub fn to_svg(scene: &Scene) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.1} {:.1}\" width=\"{:.1}\" height=\"{:.1}\" style=\"max-width:100%;height:auto;display:block;margin:0 auto;font-family:-apple-system,BlinkMacSystemFont,'PingFang SC','Microsoft YaHei',sans-serif\">",
        scene.width, scene.height, scene.width, scene.height
    );
    let col = |r: Role| -> String {
        match r {
            Role::NodeBg => "#ffffff".into(),
            Role::NodeBorder => "#d0d5dd".into(),
            Role::AccentBg => "#eff6ff".into(),
            Role::AccentBorder => "#3b82f6".into(),
            Role::SubgraphBg => "#f8fafc".into(),
            Role::SubgraphBorder => "#cbd5e1".into(),
            Role::Edge => "#64748b".into(),
            Role::LabelBg => "#ffffff".into(),
            Role::Text => "#1f2329".into(),
            Role::MutedText => "#646a73".into(),
            Role::Series(i) => ["#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#ec4899", "#06b6d4"][(i as usize) % 7].into(),
            Role::Custom(hex) => format!("#{hex:06x}"),
        }
    };
    for it in &scene.items {
        match it {
            Primitive::RoundRect { x, y, w, h, r, fill, stroke, dashed } => {
                let f = fill.map_or("none".into(), col);
                let (st, sw) = stroke.map_or(("none".into(), 0.), |(c, w)| (col(c), w));
                let da = if *dashed { " stroke-dasharray=\"5 4\"" } else { "" };
                let _ = write!(s, "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"{r:.1}\" fill=\"{f}\" stroke=\"{st}\" stroke-width=\"{sw:.2}\"{da}/>");
            }
            Primitive::Polygon { pts, fill, stroke } => {
                let f = fill.map_or("none".into(), col);
                let (st, sw) = stroke.map_or(("none".into(), 0.), |(c, w)| (col(c), w));
                let pstr: String = pts.iter().map(|(x, y)| format!("{x:.1},{y:.1}")).collect::<Vec<_>>().join(" ");
                let _ = write!(s, "<polygon points=\"{pstr}\" fill=\"{f}\" stroke=\"{st}\" stroke-width=\"{sw:.2}\"/>");
            }
            Primitive::Circle { cx, cy, r, fill, stroke } => {
                let f = fill.map_or("none".into(), col);
                let (st, sw) = stroke.map_or(("none".into(), 0.), |(c, w)| (col(c), w));
                let _ = write!(s, "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{f}\" stroke=\"{st}\" stroke-width=\"{sw:.2}\"/>");
            }
            Primitive::Cylinder { x, y, w, h, fill, stroke } => {
                let f = col(*fill);
                let st = col(*stroke);
                let ry = 7.0f32.min(h * 0.2);
                let rx = w / 2.;
                let cx = x + rx;
                let _ = write!(
                    s,
                    "<path d=\"M {x:.1} {:.1} L {x:.1} {:.1} A {rx:.1} {ry:.1} 0 0 0 {:.1} {:.1} L {:.1} {:.1} Z\" fill=\"{f}\" stroke=\"{st}\" stroke-width=\"1.25\"/>",
                    y + ry, y + h - ry, x + w, y + h - ry, x + w, y + ry
                );
                let _ = write!(s, "<ellipse cx=\"{cx:.1}\" cy=\"{:.1}\" rx=\"{rx:.1}\" ry=\"{ry:.1}\" fill=\"{f}\" stroke=\"{st}\" stroke-width=\"1.25\"/>", y + ry);
            }
            Primitive::PieWedge { cx, cy, r, start_rad, end_rad, fill } => {
                let f = col(*fill);
                let sweep = end_rad - start_rad;
                if sweep >= std::f32::consts::TAU - 0.001 {
                    let _ = write!(s, "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{f}\" stroke=\"#ffffff\" stroke-width=\"1.5\"/>");
                } else {
                    let (x1, y1) = (cx + r * start_rad.cos(), cy + r * start_rad.sin());
                    let (x2, y2) = (cx + r * end_rad.cos(), cy + r * end_rad.sin());
                    let large = usize::from(sweep > std::f32::consts::PI);
                    let _ = write!(s, "<path d=\"M {cx:.1} {cy:.1} L {x1:.1} {y1:.1} A {r:.1} {r:.1} 0 {large} 1 {x2:.1} {y2:.1} Z\" fill=\"{f}\" stroke=\"#ffffff\" stroke-width=\"1.5\"/>");
                }
            }
            Primitive::Line { x1, y1, x2, y2, color, width, dashed } => {
                let da = if *dashed { " stroke-dasharray=\"5 4\"" } else { "" };
                let _ = write!(s, "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{}\" stroke-width=\"{width:.2}\"{da}/>", col(*color));
            }
            Primitive::Cubic { p0, c1, c2, p3, color, width, dashed } => {
                let da = if *dashed { " stroke-dasharray=\"5 4\"" } else { "" };
                let _ = write!(
                    s,
                    "<path d=\"M {:.1} {:.1} C {:.1} {:.1}, {:.1} {:.1}, {:.1} {:.1}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{width:.2}\"{da}/>",
                    p0.0, p0.1, c1.0, c1.1, c2.0, c2.1, p3.0, p3.1, col(*color)
                );
            }
            Primitive::Text { x, y, lines, size, bold, color, align } => {
                let anchor = match align {
                    TextAlign::Center => "middle",
                    TextAlign::Left => "start",
                };
                let weight = if *bold { " font-weight=\"600\"" } else { "" };
                let lh = (size * 1.42).round();
                let start_y = y - (lines.len().saturating_sub(1) as f32) * lh / 2.;
                let c = col(*color);
                for (i, line) in lines.iter().enumerate() {
                    let ly = start_y + i as f32 * lh;
                    let _ = write!(
                        s,
                        "<text x=\"{x:.1}\" y=\"{ly:.1}\" text-anchor=\"{anchor}\" dominant-baseline=\"central\" font-size=\"{size:.1}\"{weight} fill=\"{c}\">{}</text>",
                        esc_svg(line)
                    );
                }
            }
        }
    }
    s.push_str("</svg>");
    s
}

fn esc_svg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_FLOW: &str = r#"```mermaid
flowchart TD
    A["明确业务目标"] --> B["调研与流程梳理"]
    B --> C["业务建模与产品规划"]
    C --> D["核心方案与异常设计"]
    D --> E["研发、测试与上线"]
    E --> F["推广与效果验证"]
```"#;

    #[test]
    fn extracts_nested_fenced_mermaid_in_plain_text_block() {
        let src = extract("Plain Text", SAMPLE_FLOW).expect("should detect fenced mermaid");
        assert!(src.starts_with("flowchart TD"));
        assert!(!src.contains("```"));
        let Diagram::Flow(g) = parse(src).expect("should parse flowchart") else { panic!("expected flow") };
        assert_eq!(g.dir, Dir::Td);
        assert_eq!(g.nodes.len(), 6);
        assert_eq!(g.edges.len(), 5);
        assert_eq!(g.nodes[0].label, "明确业务目标");
        assert_eq!(g.nodes[5].label, "推广与效果验证");
        let scene = layout_estimated(&Diagram::Flow(g));
        assert!(scene.width > 120. && scene.height > 300.);
        let svg = to_svg(&scene);
        assert!(svg.contains("明确业务目标"));
        assert!(svg.contains("<svg"));
    }

    #[test]
    fn parses_plain_text_mermaid_without_fence() {
        let raw = "flowchart LR\n  A[\"开始\"] -->|通过| B{\"审批\"}\n  B -->|是| C([上线])\n  B -->|否| A";
        let Diagram::Flow(g) = parse_code("Plain Text", raw).expect("should parse") else { panic!() };
        assert_eq!(g.dir, Dir::Lr);
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.edges.len(), 3);
        assert_eq!(g.nodes[1].shape, NodeShape::Diamond);
        assert_eq!(g.nodes[2].shape, NodeShape::Stadium);
        assert_eq!(g.edges[0].label.as_deref(), Some("通过"));
        let scene = layout_estimated(&Diagram::Flow(g));
        assert!(scene.width > 200. && scene.height > 80.);
    }

    #[test]
    fn ignores_ordinary_plain_text_code() {
        assert!(extract("Plain Text", "hello world\nfoo -> bar").is_none());
        assert!(extract("Rust", "fn main() { println!(\"flowchart TD\"); }").is_none());
    }

    #[test]
    fn parses_sequence_pie_mindmap_timeline_state() {
        let seq = "sequenceDiagram\n  participant U as 用户\n  participant S as 服务\n  U->>S: 请求\n  S-->>U: 响应";
        let d = parse(seq).expect("seq");
        assert!(matches!(d, Diagram::Sequence(_)));
        assert!(layout_estimated(&d).height > 100.);

        let pie = "pie showData\n  title 占比\n  \"A\" : 60\n  \"B\" : 40";
        let d = parse(pie).expect("pie");
        assert!(matches!(d, Diagram::Pie(_)));
        assert!(layout_estimated(&d).width > 200.);

        let mm = "mindmap\n  root((核心))\n    分支A\n      子项1\n    分支B";
        let d = parse(mm).expect("mindmap");
        assert!(matches!(d, Diagram::Mindmap(_)));
        assert!(layout_estimated(&d).width > 200.);

        let tl = "timeline\n  title 里程碑\n  Q1 : 调研 : 建模\n  Q2 : 上线";
        let d = parse(tl).expect("timeline");
        assert!(matches!(d, Diagram::Timeline(_)));
        assert!(layout_estimated(&d).width > 200.);

        let st = "stateDiagram-v2\n  [*] --> 待处理\n  待处理 --> 已完成 : 确认\n  已完成 --> [*]";
        let d = parse(st).expect("state");
        assert!(matches!(d, Diagram::Flow(_)));
        assert!(layout_estimated(&d).height > 150.);
    }
}
