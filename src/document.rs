use ego_tree::NodeRef;
use scraper::{ElementRef, Html, Node};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Markdown,
    Plain,
    Html,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ink {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    pub baseline_shift: i8,
    pub mono: bool,
    pub muted: bool,
    pub link: Option<Arc<str>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub ink: Ink,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub spans: Vec<Span>,
    pub align: Align,
    pub colspan: usize,
    pub rowspan: usize,
    pub column: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TableRow {
    pub cells: Vec<Cell>,
    pub header: bool,
}

#[derive(Debug, PartialEq)]
pub enum Body {
    Text(Vec<Span>),
    Rule,
    Blank(usize),
    Image {
        source: String,
        alt: String,
        ratio: Option<f32>,
    },
    Table(Vec<TableRow>),
}

#[derive(Debug, PartialEq)]
pub struct Block {
    pub body: Body,
    pub heading: u8,
    pub code: bool,
    pub continued: bool,
    pub continues: bool,
    pub depth: u8,
    pub quote: u8,
    pub marker: String,
    pub anchors: Vec<String>,
}

#[derive(Default)]
struct Flow {
    spans: Vec<Span>,
    space: Option<Ink>,
}

impl Flow {
    fn push(&mut self, s: &str, ink: &Ink) {
        if s.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut().filter(|span| span.ink == *ink) {
            last.text.push_str(s);
        } else {
            self.spans.push(Span {
                text: s.to_owned(),
                ink: ink.clone(),
            });
        }
    }

    fn text(&mut self, s: &str, ink: &Ink) {
        for run in s.split_inclusive([' ', '\n', '\r', '\t', '\x0c']) {
            let text = run.trim_end_matches([' ', '\n', '\r', '\t', '\x0c']);
            if !text.is_empty() {
                if let Some(space) = self.space.take()
                    && self
                        .spans
                        .last()
                        .is_some_and(|span| !span.text.ends_with('\n'))
                {
                    self.push(" ", &space);
                }
                self.push(text, ink);
            }
            if text.len() != run.len() && self.space.is_none() {
                self.space = Some(ink.clone());
            }
        }
    }
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    flow: Flow,
    depth: u8,
    quote: u8,
    heading: u8,
    marker: String,
    anchors: Vec<String>,
    used_anchors: HashSet<String>,
    next_anchor_suffix: HashMap<String, usize>,
    local_images: bool,
    web_images: bool,
}

type Dom<'a> = NodeRef<'a, Node>;

fn ignored(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "style"
            | "head"
            | "template"
            | "iframe"
            | "object"
            | "embed"
            | "svg"
            | "math"
            | "noscript"
            | "title"
    )
}

fn link_target(s: &str) -> Option<Arc<str>> {
    let clean = s.trim();
    if clean.is_empty() || clean.chars().any(char::is_control) {
        return None;
    }
    let lower = clean.to_ascii_lowercase();
    if clean.starts_with('#')
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
    {
        Some(clean.into())
    } else {
        None
    }
}

fn raw_text(node: Dom<'_>, into: &mut String) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if let Node::Text(text) = node.value() {
            into.push_str(text);
        } else if node
            .value()
            .as_element()
            .is_some_and(|e| e.name() == "br" && e.attr("hidden").is_none())
        {
            into.push('\n');
        } else if !node
            .value()
            .as_element()
            .is_some_and(|e| ignored(e.name()) || e.attr("hidden").is_some())
        {
            stack.extend(node.children().rev());
        }
    }
}

impl Builder {
    fn emit(&mut self, body: Body, code: bool) {
        self.blocks.push(Block {
            body,
            heading: self.heading,
            code,
            continued: false,
            continues: false,
            depth: self.depth,
            quote: self.quote,
            marker: std::mem::take(&mut self.marker),
            anchors: std::mem::take(&mut self.anchors),
        });
    }

    fn flush(&mut self) {
        if !self.flow.spans.is_empty() {
            let flow = std::mem::take(&mut self.flow);
            self.emit(Body::Text(flow.spans), false);
        } else {
            self.flow.space = None;
        }
    }

    fn children(&mut self, node: Dom<'_>, ink: &Ink, budget: u16) {
        for ch in node.children() {
            self.visit(ch, ink, budget - 1);
        }
    }

    fn visit(&mut self, node: Dom<'_>, ink: &Ink, budget: u16) {
        if budget == 0 {
            return;
        }
        let Some(element) = node.value().as_element() else {
            if let Node::Text(text) = node.value() {
                self.flow.text(text, ink);
            }
            return;
        };
        let tag = element.name();
        if ignored(tag) || element.attr("hidden").is_some() {
            return;
        }
        let heading = match tag {
            "h1" => 1,
            "h2" => 2,
            "h3" => 3,
            "h4" => 4,
            "h5" => 5,
            "h6" => 6,
            _ => 0,
        };
        let block = heading > 0
            || matches!(
                tag,
                "p" | "div"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "main"
                    | "aside"
                    | "figure"
                    | "figcaption"
                    | "details"
                    | "summary"
                    | "dt"
                    | "dd"
                    | "dl"
                    | "address"
            );
        if let Some(id) = element
            .attr("id")
            .or_else(|| (tag == "a").then(|| element.attr("name")).flatten())
        {
            if block {
                self.flush();
            }
            self.anchors.push(id.to_owned());
            self.used_anchors.insert(id.to_owned());
        } else if heading > 0 {
            self.flush();
            let mut title = String::new();
            raw_text(node, &mut title);
            let slug = slug::slugify(title);
            if !slug.is_empty() {
                let mut id = slug.clone();
                if !self.used_anchors.insert(id.clone()) {
                    let suffix = self.next_anchor_suffix.entry(slug.clone()).or_insert(1);
                    loop {
                        id = format!("{slug}-{suffix}");
                        *suffix += 1;
                        if self.used_anchors.insert(id.clone()) {
                            break;
                        }
                    }
                }
                self.anchors.push(id);
            }
        }
        match tag {
            "br" => {
                self.flow.space = None;
                self.flow.push("\n", ink);
            }
            "hr" => {
                self.flush();
                self.emit(Body::Rule, false);
            }
            "pre" => {
                self.flush();
                let mut text = String::new();
                raw_text(node, &mut text);
                if text.ends_with('\n') {
                    text.pop();
                }
                self.emit(
                    Body::Text(vec![Span {
                        text,
                        ink: Ink {
                            mono: true,
                            ..ink.clone()
                        },
                    }]),
                    true,
                );
            }
            "blockquote" => {
                self.flush();
                self.quote += 1;
                self.children(node, ink, budget);
                self.flush();
                self.quote -= 1;
            }
            "ul" | "ol" => {
                self.flush();
                self.depth += 1;
                let reversed = element.attr("reversed").is_some();
                let items = node.children().filter(|ch| {
                    ch.value()
                        .as_element()
                        .is_some_and(|e| e.name() == "li" && e.attr("hidden").is_none())
                });
                let mut index: i64 = element
                    .attr("start")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or_else(|| {
                        if reversed {
                            items.clone().count() as i64
                        } else {
                            1
                        }
                    });
                for item in items {
                    if let Some(id) = item.value().as_element().and_then(|e| e.attr("id")) {
                        self.anchors.push(id.to_owned());
                        self.used_anchors.insert(id.to_owned());
                    }
                    if let Some(n) = item
                        .value()
                        .as_element()
                        .and_then(|e| e.attr("value"))
                        .and_then(|s| s.parse().ok())
                    {
                        index = n;
                    }
                    self.marker = if tag == "ol" {
                        format!("{index}.")
                    } else {
                        "•".into()
                    };
                    self.children(item, ink, budget);
                    self.flush();
                    if !self.marker.is_empty() {
                        self.emit(
                            Body::Text(vec![Span {
                                text: " ".into(),
                                ink: ink.clone(),
                            }]),
                            false,
                        );
                    }
                    index = if reversed {
                        index.saturating_sub(1)
                    } else {
                        index.saturating_add(1)
                    };
                }
                self.depth -= 1;
            }
            "input" => {
                if element
                    .attr("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                {
                    let checked = element.attr("checked").is_some();
                    if !self.marker.is_empty() && self.flow.spans.is_empty() {
                        self.marker = if checked { "[x]" } else { "[ ]" }.into();
                    } else {
                        self.flow.text(if checked { "[x] " } else { "[ ] " }, ink);
                    }
                }
            }
            "img" => {
                let alt = element
                    .attr("alt")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Image");
                let source = element.attr("src").unwrap_or("");
                if (self.local_images && crate::media::local_relative(source).is_some())
                    || (self.web_images && crate::media::web_url(source))
                {
                    self.flush();
                    self.emit(
                        Body::Image {
                            source: source.to_owned(),
                            alt: alt.to_owned(),
                            ratio: element
                                .attr("width")
                                .and_then(|value| value.parse::<u32>().ok())
                                .filter(|&n| n > 0)
                                .zip(
                                    element
                                        .attr("height")
                                        .and_then(|value| value.parse::<u32>().ok())
                                        .filter(|&n| n > 0),
                                )
                                .map(|(w, h)| w as f32 / h as f32),
                        },
                        false,
                    );
                } else {
                    self.flow.text(
                        &format!("[{alt}]"),
                        &Ink {
                            link: ink.link.clone().or_else(|| link_target(source)),
                            muted: true,
                            ..ink.clone()
                        },
                    );
                }
            }
            "table" => {
                self.flush();
                let mut rows = Vec::new();
                for caption in node
                    .children()
                    .filter_map(ElementRef::wrap)
                    .filter(|el| el.value().name() == "caption" && el.attr("hidden").is_none())
                {
                    self.children(
                        *caption,
                        &Ink {
                            italic: true,
                            muted: true,
                            ..ink.clone()
                        },
                        budget,
                    );
                    self.flush();
                }
                fn read_rows(node: Dom<'_>, rows: &mut Vec<TableRow>, ink: &Ink, budget: u16) {
                    if budget <= 1 {
                        return;
                    }
                    for ch in node.children() {
                        let Some(e) = ch.value().as_element() else {
                            continue;
                        };
                        if e.attr("hidden").is_some() {
                            continue;
                        }
                        match e.name() {
                            "thead" | "tbody" | "tfoot" => read_rows(ch, rows, ink, budget - 1),
                            "tr" => {
                                let mut row = TableRow::default();
                                for el in ch.children().filter_map(ElementRef::wrap) {
                                    if !matches!(el.value().name(), "th" | "td")
                                        || el.attr("hidden").is_some()
                                    {
                                        continue;
                                    }
                                    let header = el.value().name() == "th";
                                    row.header |= header;
                                    let mut nested = Builder::default();
                                    nested.children(
                                        *el,
                                        &Ink {
                                            bold: header,
                                            ..ink.clone()
                                        },
                                        budget - 1,
                                    );
                                    nested.flush();
                                    let mut spans = Vec::new();
                                    for block in nested.blocks {
                                        if let Body::Text(text) = block.body {
                                            if !spans.is_empty() {
                                                spans.push(Span {
                                                    text: "\n".into(),
                                                    ink: Ink::default(),
                                                });
                                            }
                                            spans.extend(text);
                                        }
                                    }
                                    let style = el.attr("style").unwrap_or_default();
                                    let align = el.attr("align").or_else(|| {
                                        style.split(';').find_map(|part| {
                                            let (key, value) = part.split_once(':')?;
                                            (key.trim().eq_ignore_ascii_case("text-align"))
                                                .then_some(value.trim())
                                        })
                                    });
                                    row.cells.push(Cell {
                                        spans,
                                        column: 0,
                                        rowspan: el
                                            .attr("rowspan")
                                            .and_then(|s| s.parse::<usize>().ok())
                                            .unwrap_or(1)
                                            .clamp(1, 128),
                                        align: match align {
                                            Some("center") => Align::Center,
                                            Some("right") => Align::End,
                                            _ => Align::Start,
                                        },
                                        colspan: el
                                            .attr("colspan")
                                            .and_then(|s| s.parse::<usize>().ok())
                                            .unwrap_or(1)
                                            .clamp(1, 16),
                                    });
                                }
                                if !row.cells.is_empty() {
                                    rows.push(row);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                read_rows(node, &mut rows, ink, budget);
                if !rows.is_empty() {
                    let mut occupied = [0usize; 128];
                    for (i, row) in rows.iter_mut().enumerate() {
                        let mut column = 0;
                        row.cells.retain_mut(|cell| {
                            // HTML exposes positive spans. Bound pathological markup so a
                            // single row cannot force thousands of cells onto the first frame.
                            while column + cell.colspan <= occupied.len()
                                && occupied[column..column + cell.colspan]
                                    .iter()
                                    .any(|&until| until > i)
                            {
                                column += 1;
                            }
                            if column + cell.colspan > occupied.len() {
                                return false;
                            }
                            cell.column = column;
                            occupied[column..column + cell.colspan].fill(i + cell.rowspan);
                            column += cell.colspan;
                            true
                        });
                    }
                    self.emit(Body::Table(rows), false);
                }
            }
            _ => {
                let mut style = ink.clone();
                match tag {
                    "strong" | "b" | "summary" => style.bold = true,
                    "em" | "i" | "cite" => style.italic = true,
                    "s" | "del" | "strike" => style.strike = true,
                    "u" | "ins" => style.underline = true,
                    "sup" => style.baseline_shift = 1,
                    "sub" => style.baseline_shift = -1,
                    "code" | "kbd" | "samp" => style.mono = true,
                    "a" => style.link = element.attr("href").and_then(link_target),
                    _ => {}
                }
                if block {
                    self.flush();
                }
                let previous = self.heading;
                if heading > 0 {
                    self.heading = heading;
                    style.bold = true;
                }
                self.children(node, &style, budget);
                if block {
                    self.flush();
                }
                self.heading = previous;
            }
        }
    }
}

/// Find a whole extended-grapheme cut at or before the preferred byte offset.
/// The slice starts at a known boundary. The only oversize chunk is a single
/// grapheme larger than the budget, which must stay intact.
pub fn grapheme_cut(text: &str, mut preferred: usize) -> usize {
    if preferred >= text.len() {
        return text.len();
    }
    while !text.is_char_boundary(preferred) {
        preferred -= 1;
    }
    if preferred > 0 {
        let bytes = text.as_bytes();
        if bytes[preferred - 1].is_ascii()
            && bytes[preferred].is_ascii()
            && (bytes[preferred - 1], bytes[preferred]) != (b'\r', b'\n')
        {
            return preferred;
        }
        let mut cursor = unicode_segmentation::GraphemeCursor::new(preferred, text.len(), true);
        if cursor.is_boundary(text, 0).expect("complete text") {
            return preferred;
        }
        if let Some(cut) = cursor.prev_boundary(text, 0).expect("complete text")
            && cut > 0
        {
            return cut;
        }
    }
    unicode_segmentation::GraphemeCursor::new(0, text.len(), true)
        .next_boundary(text, 0)
        .expect("complete text")
        .unwrap_or(0)
}

/// Text shaping is eager within a bidi paragraph. Bound exceptional text blocks so
/// a 50 KB paragraph or a pasted single-line log cannot delay the first viewport.
/// Carry text and style spans forward, splitting only at grapheme boundaries.
fn chunk_long_blocks(blocks: Vec<Block>) -> Vec<Block> {
    const BUDGET: usize = 4096;
    let mut output = Vec::with_capacity(blocks.len());
    for block in blocks {
        let Body::Text(spans) = &block.body else {
            output.push(block);
            continue;
        };
        if spans.iter().map(|s| s.text.len()).sum::<usize>() <= BUDGET {
            output.push(block);
            continue;
        }
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        let mut spans = spans.iter();
        let mut next = spans.next();
        let mut offset = 0;
        let mut start = 0;
        while start < text.len() {
            let mut end = (start + BUDGET).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            if end < text.len() {
                let range = &text[start..end];
                let cut = if block.code { range.rfind('\n') } else { None };
                // Prefer a hard line for code, or a word boundary in the last quarter.
                let cut = cut.filter(|&i| i > BUDGET / 2).map(|i| i + 1).or_else(|| {
                    range
                        .char_indices()
                        .rev()
                        .take_while(|&(i, _)| i >= BUDGET * 3 / 4)
                        .find(|&(_, ch)| ch.is_whitespace())
                        .map(|(i, c)| i + c.len_utf8())
                });
                if let Some(cut) = cut {
                    end = start + cut;
                }
            }
            let end = start + grapheme_cut(&text[start..], end - start);
            let mut remaining = end - start;
            let mut chunk = Vec::new();
            while remaining > 0 {
                let span = next.expect("span lengths sum to the document text length");
                let bytes = (span.text.len() - offset).min(remaining);
                if bytes > 0 {
                    chunk.push(Span {
                        text: span.text[offset..offset + bytes].into(),
                        ink: span.ink.clone(),
                    });
                }
                offset += bytes;
                remaining -= bytes;
                if offset == span.text.len() {
                    next = spans.next();
                    offset = 0;
                }
            }
            output.push(Block {
                body: Body::Text(chunk),
                heading: block.heading,
                code: block.code,
                continued: start != 0,
                continues: end != text.len(),
                depth: block.depth,
                quote: block.quote,
                marker: if start == 0 {
                    block.marker.clone()
                } else {
                    String::new()
                },
                anchors: if start == 0 {
                    block.anchors.clone()
                } else {
                    Vec::new()
                },
            });
            start = end;
        }
    }
    output
}

pub fn parse(input: &str, format: Format, local_images: bool, web_images: bool) -> Vec<Block> {
    let mut b = Builder {
        local_images,
        web_images,
        ..Builder::default()
    };
    match format {
        Format::Plain => {
            // Keep indentation and line breaks. Separate lines also let the first viewport
            // lay out without shaping every line of a long command output.
            let mut empty = 0;
            for line in input.lines() {
                if line.is_empty() {
                    empty += 1;
                    continue;
                }
                if empty > 0 {
                    b.emit(Body::Blank(empty), false);
                    empty = 0;
                }
                b.emit(
                    Body::Text(vec![Span {
                        text: line.to_owned(),
                        ink: Ink::default(),
                    }]),
                    false,
                );
            }
            if empty > 0 {
                b.emit(Body::Blank(empty), false);
            }
        }
        Format::Markdown | Format::Html => {
            let markdown;
            let html = if format == Format::Markdown {
                let mut options = comrak::Options::default();
                options.extension.strikethrough = true;
                options.extension.tagfilter = true;
                options.extension.table = true;
                options.extension.autolink = true;
                options.extension.tasklist = true;
                options.extension.footnotes = true;
                // HTML goes to a restricted, inert text renderer, never a browser or WebView.
                options.render.unsafe_ = true;
                markdown = comrak::markdown_to_html(input, &options);
                markdown.as_str()
            } else {
                input
            };
            let dom = Html::parse_document(html);
            b.children(*dom.root_element(), &Ink::default(), 192);
            b.flush();
        }
    }
    chunk_long_blocks(b.blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_gfm_extensions() {
        let blocks = parse(
            "# Heading\n\n- [x] item\n- [ ] open\n\n~~two~~ https://example.org\n\n| A | B |\n|---|--:|\n| A\\|X | 42 |\n\n<script>alert(1)</script>\n",
            Format::Markdown,
            false,
            false,
        );
        assert_eq!(blocks[0].heading, 1);
        assert_eq!(blocks[0].anchors, ["heading"]);
        assert_eq!(blocks[1].marker, "[x]");
        assert_eq!(blocks[2].marker, "[ ]");
        let Body::Text(spans) = &blocks[3].body else {
            panic!()
        };
        assert!(spans.iter().any(|s| s.ink.strike && s.text == "two"));
        assert!(
            spans
                .iter()
                .any(|s| s.ink.link.as_deref() == Some("https://example.org"))
        );
        let Body::Table(rows) = &blocks[4].body else {
            panic!()
        };
        assert!(matches!(rows[1].cells[1].align, Align::End));
        assert_eq!(rows[1].cells[0].spans[0].text, "A|X");
        let Body::Text(spans) = &blocks[5].body else {
            panic!()
        };
        assert!(spans[0].text.contains("<script>"));
    }

    #[test]
    fn html_has_inert_tags_and_safe_links() {
        let blocks = parse(
            "<title>hidden</title><h2 id=x>Hello &amp; <em>world</em></h2><script>hidden</script><p><a href='javascript:alert(1)'>bad</a> <a href='#x'>good</a><br>next</p>",
            Format::Html,
            false,
            false,
        );
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].anchors, ["x"]);
        let Body::Text(spans) = &blocks[0].body else {
            panic!()
        };
        assert!(
            spans
                .iter()
                .any(|span| span.ink.italic && span.text == "world")
        );
        let Body::Text(spans) = &blocks[1].body else {
            panic!()
        };
        assert!(
            spans
                .iter()
                .any(|s| s.text.starts_with("bad") && s.ink.link.is_none())
        );
        assert!(spans.iter().any(|s| s.ink.link.as_deref() == Some("#x")));
        assert!(spans.iter().any(|s| s.text.contains("\nnext")));
    }

    #[test]
    fn primitive_html_hides_nested_nodes_and_places_spanning_cells() {
        let source = "<ul><li hidden>Hide list</li><li>Keep list</li></ul><pre>one<br>two</pre><table><caption>Caption</caption><thead hidden><tr><th>Hide heading</th></tr></thead><tr hidden><td>Hide row</td></tr><tr><td rowspan=2>A</td><td hidden>Hide cell</td><td>B</td></tr><tr><td>C</td></tr></table>";
        let blocks = parse(source, Format::Html, false, false);
        assert_eq!(blocks.len(), 4);
        let Body::Text(code) = &blocks[1].body else {
            panic!()
        };
        assert_eq!(code[0].text, "one\ntwo");
        let Body::Text(caption) = &blocks[2].body else {
            panic!()
        };
        assert_eq!(caption[0].text, "Caption");
        let Body::Table(rows) = &blocks[3].body else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].cells.len(), 2);
        assert_eq!(rows[1].cells[0].column, 1);
        assert_eq!(rows[1].cells[0].spans[0].text, "C");
    }

    #[test]
    fn duplicate_headings_skip_explicit_ids_and_keep_next_suffix() {
        let source = "<p id=section-1>Occupied</p>\n\n".to_owned() + &"## Section\n\n".repeat(2000);
        let blocks = parse(&source, Format::Markdown, false, false);
        assert_eq!(blocks[1].anchors, ["section"]);
        assert_eq!(blocks[2].anchors, ["section-2"]);
        assert_eq!(blocks.last().unwrap().anchors, ["section-2000"]);
    }

    #[test]
    fn footnotes_have_reciprocal_anchors() {
        let blocks = parse(
            "Reference.[^note]\n\n[^note]: Definition.",
            Format::Markdown,
            false,
            false,
        );
        assert!(blocks[0].anchors.contains(&"fnref-note".into()));
        let Body::Text(reference) = &blocks[0].body else {
            panic!()
        };
        assert!(reference.iter().any(
            |span| span.ink.link.as_deref() == Some("#fn-note") && span.ink.baseline_shift == 1
        ));
        let note = blocks
            .iter()
            .find(|b| b.anchors.contains(&"fn-note".into()))
            .unwrap();
        let Body::Text(definition) = &note.body else {
            panic!()
        };
        assert!(
            definition
                .iter()
                .any(|span| span.ink.link.as_deref() == Some("#fnref-note"))
        );
    }

    #[test]
    fn long_paragraphs_are_chunked_without_losing_unicode_or_style() {
        let text = "ééé🙂".repeat(1200);
        let markdown = format!("**{text}**");
        let blocks = parse(&markdown, Format::Markdown, false, false);
        assert!(blocks.len() > 1);
        assert!(blocks[0].continues && !blocks[0].continued);
        assert!(!blocks.last().unwrap().continues && blocks.last().unwrap().continued);
        let mut reconstructed = String::new();
        for block in blocks {
            let Body::Text(spans) = block.body else {
                panic!()
            };
            assert!(spans.iter().all(|span| span.ink.bold));
            reconstructed.extend(spans.into_iter().map(|span| span.text));
        }
        assert_eq!(reconstructed, text);
    }

    #[test]
    fn chunk_cuts_do_not_split_graphemes_even_across_style_spans() {
        use unicode_segmentation::UnicodeSegmentation;
        for cluster in [
            "a\u{301}\u{308}",
            "👩‍👩‍👦",
            "🇮🇸",
            "한",
            "क्‍ष",
            "\r\n",
            " \u{301}",
        ] {
            for before_cut in 1..cluster.len() {
                let prefix = "x".repeat(4096 - before_cut);
                let text = format!("{prefix}{cluster}{}", "x".repeat(405));
                let first = cluster.chars().next().unwrap().len_utf8();
                let split = prefix.len() + first;
                let blocks = chunk_long_blocks(vec![Block {
                    body: Body::Text(vec![
                        Span {
                            text: text[..split].into(),
                            ink: Ink::default(),
                        },
                        Span {
                            text: text[split..].into(),
                            ink: Ink {
                                bold: true,
                                ..Ink::default()
                            },
                        },
                    ]),
                    heading: 0,
                    code: cluster == "\r\n",
                    continued: false,
                    continues: false,
                    depth: 0,
                    quote: 0,
                    marker: String::new(),
                    anchors: Vec::new(),
                }]);
                let mut cut = 0;
                for block in &blocks {
                    let Body::Text(spans) = &block.body else {
                        panic!()
                    };
                    for span in spans {
                        assert_eq!(span.ink.bold, cut >= split);
                        cut += span.text.len();
                    }
                    assert!(
                        cut == text.len() || text.grapheme_indices(true).any(|(i, _)| i == cut)
                    );
                }
                assert_eq!(cut, text.len());
            }
        }
    }

    #[test]
    fn oversize_grapheme_stays_intact() {
        let cluster = format!("a{}", "\u{301}".repeat(5000));
        let text = format!("{cluster}next");
        assert_eq!(grapheme_cut(&text, 4096), cluster.len());
        assert_eq!(grapheme_cut("🇮🇸🇺🇸", 4), 8);
        assert_eq!(grapheme_cut("a하z", 3), 1);
    }

    #[test]
    #[ignore = "microbenchmark; run in release mode with --ignored --nocapture"]
    fn benchmark_grapheme_cuts() {
        use std::hint::black_box;
        use std::time::Instant;

        fn run(mut input: &str, extended: bool) -> usize {
            let mut count = 0;
            while input.len() > 4096 {
                let mut cut = 4096;
                if extended {
                    cut = grapheme_cut(input, cut);
                } else {
                    while !input.is_char_boundary(cut) {
                        cut -= 1;
                    }
                }
                input = &input[cut..];
                count += cut;
            }
            count
        }

        fn micros(input: &str, extended: bool, batch: u32) -> f64 {
            let before = Instant::now();
            for _ in 0..batch {
                black_box(run(black_box(input), black_box(extended)));
            }
            before.elapsed().as_secs_f64() * 1e6 / f64::from(batch)
        }

        for (name, motif, bytes) in [
            ("ASCII", "log word", 50_000),
            ("combining + ZWJ", "a\u{301}👩‍👩‍👧‍👦", 50_000),
            ("combining + ZWJ", "a\u{301}👩‍👩‍👧‍👦", 4 * 1024 * 1024),
            ("regional indicators", "🇮🇸", 4 * 1024 * 1024),
        ] {
            let input = motif.repeat(bytes / motif.len());
            let batch = if input.len() < 100_000 { 2000 } else { 100 };
            let mut old = Vec::new();
            let mut new = Vec::new();
            for round in 0..31 {
                let first = micros(&input, round % 2 != 0, batch);
                let second = micros(&input, round % 2 == 0, batch);
                if round % 2 == 0 {
                    old.push(first);
                    new.push(second);
                } else {
                    old.push(second);
                    new.push(first);
                }
            }
            old.sort_by(f64::total_cmp);
            new.sort_by(f64::total_cmp);
            println!(
                "{name} ({} bytes): UTF-8-cut {:.3} µs, grapheme-cut {:.3} µs (median, 31 batches)",
                input.len(),
                old[15],
                new[15]
            );
        }
    }

    #[test]
    fn empty_plain_lines_use_one_region() {
        let blocks = parse(&"\n".repeat(20_000), Format::Plain, false, false);
        assert_eq!(blocks.len(), 1);
        assert!(matches!(blocks[0].body, Body::Blank(20_000)));
    }

    #[test]
    fn plain_is_literal_and_keeps_line_breaks() {
        let blocks = parse(
            "  # hello\r\n\r\n  <em>word</em>\r\n",
            Format::Plain,
            false,
            false,
        );
        let Body::Text(first) = &blocks[0].body else {
            panic!()
        };
        let Body::Text(third) = &blocks[2].body else {
            panic!()
        };
        assert_eq!(first[0].text, "  # hello");
        assert_eq!(third[0].text, "  <em>word</em>");
    }
}
