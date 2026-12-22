use crate::document::{Block, Body, Span};
use memchr::memmem::{Finder, FinderRev};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    pub block: usize,
    pub row: usize,
    pub text: usize,
}

struct Piece {
    bytes: Range<usize>,
    target: Target,
}

#[derive(Default)]
struct Index {
    text: String,
    pieces: Vec<Piece>,
}

impl Index {
    fn new(blocks: &[Block]) -> Self {
        let mut index = Self::default();
        for (block, item) in blocks.iter().enumerate() {
            match &item.body {
                Body::Text(spans) => index.push(
                    Target {
                        block,
                        row: 0,
                        text: usize::from(!item.marker.is_empty()),
                    },
                    spans,
                    item.continued,
                ),
                Body::Table(rows) => {
                    for (row, entry) in rows.iter().enumerate() {
                        for (text, cell) in entry.cells.iter().enumerate() {
                            index.push(Target { block, row, text }, &cell.spans, false);
                        }
                    }
                }
                _ => (),
            }
        }
        index
    }

    fn push(&mut self, target: Target, spans: &[Span], continued: bool) {
        // Match across styled spans and artificial chunks, but not across
        // unrelated blocks or between table cells.
        if !continued && !self.text.is_empty() {
            self.text.push('\n');
        }
        let start = self.text.len();
        for span in spans {
            self.text.push_str(&span.text);
        }
        if start < self.text.len() {
            self.pieces.push(Piece {
                bytes: start..self.text.len(),
                target,
            });
        }
    }

    fn target_at(&self, byte: usize) -> Option<(Target, usize, &str)> {
        let piece = self
            .pieces
            .get(self.pieces.partition_point(|p| p.bytes.end <= byte))?;
        piece.bytes.contains(&byte).then(|| {
            (
                piece.target,
                byte - piece.bytes.start,
                &self.text[piece.bytes.clone()],
            )
        })
    }

    fn first_at_block(&self, block: usize) -> usize {
        self.pieces
            .get(self.pieces.partition_point(|p| p.target.block < block))
            .map_or(self.text.len(), |p| p.bytes.start)
    }
}

#[derive(Default)]
pub struct Search {
    pub open: bool,
    pub query: String,
    index: Option<Index>,
    active: Option<Range<usize>>,
    tried: bool,
}

impl Search {
    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.active = None;
        self.tried = false;
    }

    pub fn replace_document(&mut self) {
        self.index = None;
        self.active = None;
        self.tried = false;
    }

    pub fn append(&mut self, text: &str) {
        let size = self.query.len();
        for ch in text.chars().filter(|c| !c.is_control()) {
            if self.query.len() + ch.len_utf8() > 1024 {
                break;
            }
            self.query.push(ch);
        }
        if size != self.query.len() {
            self.active = None;
            self.tried = false;
        }
    }

    pub fn backspace(&mut self) {
        if let Some((start, _)) = self.query.grapheme_indices(true).next_back() {
            self.query.truncate(start);
            self.active = None;
            self.tried = false;
        }
    }

    pub fn find(&mut self, blocks: &[Block], start_block: usize, reverse: bool) -> bool {
        if self.query.is_empty() {
            return false;
        }
        let index = self.index.get_or_insert_with(|| Index::new(blocks));
        let start = self.active.as_ref().map_or_else(
            || index.first_at_block(start_block),
            |hit| if reverse { hit.start } else { hit.end },
        );
        let h = index.text.as_bytes();
        let needle = self.query.as_bytes();
        let next = if reverse {
            let find = FinderRev::new(needle);
            find.rfind(&h[..start]).or_else(|| find.rfind(h))
        } else {
            let find = Finder::new(needle);
            find.find(&h[start..])
                .map(|i| i + start)
                .or_else(|| find.find(h))
        };
        self.tried = true;
        self.active = next.map(|i| i..i + needle.len());
        self.active.is_some()
    }

    pub fn match_ends(&self) -> Option<[(Target, usize, &str); 2]> {
        let a = self.active.as_ref()?;
        let index = self.index.as_ref()?;
        let start = index.target_at(a.start)?;
        let (target, last, raw) = index.target_at(a.end - 1)?;
        Some([start, (target, last + 1, raw)])
    }

    pub fn no_match(&self) -> bool {
        self.tried && self.active.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{self, Format};

    #[test]
    fn literal_search_spans_markup_and_wraps_both_ways() {
        let doc = document::parse(
            "# Heading\n\nA **café** and another café.\n\n| café | more |\n| -- | -- |\n| row | more |",
            Format::Markdown,
            false,
            false,
        );
        let mut s = Search::default();
        s.append("café");
        assert!(s.find(&doc, 0, false));
        let first = s.match_ends().unwrap();
        assert_eq!(first[0].1, 2);
        assert!(s.find(&doc, 0, false));
        assert!(s.match_ends().unwrap()[0].1 > 2);
        assert!(s.find(&doc, 0, false));
        assert_eq!(s.match_ends().unwrap()[0].0.row, 0);
        assert!(s.find(&doc, 0, false));
        assert_eq!(s.match_ends().unwrap()[0].1, 2);
        assert!(s.find(&doc, 0, true));
        assert_eq!(s.match_ends().unwrap()[0].2, "café");
        s.close();
        s.append("A café and");
        assert!(s.find(&doc, 0, false));
        s.close();
        s.append("café more");
        assert!(!s.find(&doc, 0, false));
        assert!(s.no_match());
    }

    #[test]
    fn match_crosses_large_paragraph_chunk_boundary() {
        let input = format!("{}startfinish", "x".repeat(4091));
        let doc = document::parse(&input, Format::Plain, false, false);
        let mut s = Search::default();
        s.append("startfinish");
        assert!(s.find(&doc, 0, false));
        let [start, end] = s.match_ends().unwrap();
        assert_eq!((start.0.block, start.1), (0, 4091));
        assert_eq!((end.0.block, end.1), (1, 6));
    }
}
