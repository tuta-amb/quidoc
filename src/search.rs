use crate::document::{Block, Body, Span};
use memchr::{
    memchr,
    memmem::{Finder, FinderRev},
    memrchr,
};
use regex::{Regex, RegexBuilder};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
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
    index: Option<Arc<Index>>,
    pattern: bool,
    compiled: Option<Result<Regex, ()>>,
    pending: Option<Arc<AtomicBool>>,
    active: Option<Range<usize>>,
    tried: bool,
}

impl Search {
    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.pattern = false;
        self.clear_query_result();
    }

    pub fn replace_document(&mut self) {
        self.index = None;
        self.clear_query_result();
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
            self.clear_query_result();
        }
    }

    pub fn backspace(&mut self) {
        if let Some((start, _)) = self.query.grapheme_indices(true).next_back() {
            self.query.truncate(start);
            self.clear_query_result();
        }
    }

    fn clear_query_result(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.compiled = None;
        self.active = None;
        self.tried = false;
    }

    pub fn toggle_pattern(&mut self) {
        self.pattern = !self.pattern;
        self.clear_query_result();
    }

    pub fn pattern_mode(&self) -> bool {
        self.pattern
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn invalid_pattern(&self) -> bool {
        matches!(self.compiled, Some(Err(())))
    }

    pub fn find(&mut self, blocks: &[Block], start_block: usize, reverse: bool) -> bool {
        if self.query.is_empty() {
            return false;
        }
        let index = self
            .index
            .get_or_insert_with(|| Arc::new(Index::new(blocks)));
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

    pub fn pattern_job(
        &mut self,
        blocks: Arc<Vec<Block>>,
        start_block: usize,
        reverse: bool,
    ) -> Option<PatternJob> {
        if self.query.is_empty() || self.pending() || self.invalid_pattern() {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending = Some(cancel.clone());
        Some(PatternJob {
            cancel,
            index: self.index.clone(),
            compiled: self
                .compiled
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .cloned(),
            query: self.query.clone(),
            blocks,
            start_block,
            active: self.active.clone(),
            reverse,
        })
    }

    pub fn pattern_ready(&mut self, result: PatternResult) -> Option<bool> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &result.cancel))
        {
            return None;
        }
        self.pending = None;
        if result.index.is_some() {
            self.index = result.index;
        }
        self.compiled = Some(result.compiled);
        self.tried = true;
        self.active = result.hit;
        Some(self.active.is_some())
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

// Regular expressions run off the UI thread. Some patterns need to scan a
// long line even for a single match; reverse search may need many matches.
// Edits and closing Find invalidate results and stop a scan between matches.
pub struct PatternJob {
    cancel: Arc<AtomicBool>,
    index: Option<Arc<Index>>,
    compiled: Option<Regex>,
    query: String,
    blocks: Arc<Vec<Block>>,
    start_block: usize,
    active: Option<Range<usize>>,
    reverse: bool,
}

pub struct PatternResult {
    cancel: Arc<AtomicBool>,
    index: Option<Arc<Index>>,
    compiled: Result<Regex, ()>,
    hit: Option<Range<usize>>,
}

impl PatternJob {
    pub fn run(self) -> Option<PatternResult> {
        let cancelled = || self.cancel.load(Ordering::Relaxed);
        if cancelled() {
            return None;
        }
        let compiled = self
            .compiled
            .map_or_else(
                || {
                    RegexBuilder::new(&self.query)
                        .size_limit(256 * 1024)
                        .build()
                },
                Ok,
            )
            .map_err(|_| ());
        let mut result = PatternResult {
            cancel: self.cancel.clone(),
            index: self.index,
            compiled,
            hit: None,
        };
        if let Ok(regex) = &result.compiled {
            if cancelled() {
                return None;
            }
            let index = result
                .index
                .get_or_insert_with(|| Arc::new(Index::new(&self.blocks)));
            let start = self.active.as_ref().map_or_else(
                || index.first_at_block(self.start_block),
                |hit| if self.reverse { hit.start } else { hit.end },
            );
            let text = &index.text;
            let edge = if self.reverse { text.len() } else { 0 };
            result.hit = pattern_find(regex, text, start, self.reverse, cancelled).or_else(|| {
                (start != edge)
                    .then(|| pattern_find(regex, text, edge, self.reverse, cancelled))
                    .flatten()
            });
        }
        (!cancelled()).then_some(result)
    }
}

fn pattern_find(
    re: &Regex,
    text: &str,
    start: usize,
    reverse: bool,
    cancelled: impl Fn() -> bool,
) -> Option<Range<usize>> {
    // Search complete displayed lines so ^, $, and word boundaries keep
    // their meaning when continuing from the middle of a line.
    let bytes = text.as_bytes();
    let mut lo = memrchr(b'\n', &bytes[..start]).map_or(0, |i| i + 1);
    let mut hi = start + memchr(b'\n', &bytes[start..]).unwrap_or(text.len() - start);
    let mut limit = start;
    while !cancelled() {
        let line = &text[lo..hi];
        if reverse {
            let mut last = None;
            for hit in re.find_iter(line).take_while(|hit| lo + hit.end() <= limit) {
                if cancelled() {
                    return None;
                }
                if !hit.is_empty() {
                    last = Some(lo + hit.start()..lo + hit.end());
                }
            }
            if last.is_some() || lo == 0 {
                return last;
            }
            hi = lo - 1;
            limit = hi;
            lo = memrchr(b'\n', &bytes[..hi]).map_or(0, |i| i + 1);
        } else {
            let mut at = limit - lo;
            while !cancelled() {
                let Some(hit) = re.find_at(line, at) else {
                    break;
                };
                if !hit.is_empty() {
                    return Some(lo + hit.start()..lo + hit.end());
                }
                let Some(ch) = line[hit.end()..].chars().next() else {
                    break;
                };
                at = hit.end() + ch.len_utf8();
            }
            if hi == text.len() {
                break;
            }
            lo = hi + 1;
            limit = lo;
            hi = lo + memchr(b'\n', &bytes[lo..]).unwrap_or(text.len() - lo);
        }
    }
    None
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

    fn pattern_step(search: &mut Search, blocks: &Arc<Vec<Block>>, reverse: bool) -> bool {
        let result = search
            .pattern_job(blocks.clone(), 0, reverse)
            .unwrap()
            .run()
            .unwrap();
        search.pattern_ready(result).unwrap()
    }

    #[test]
    fn regex_navigates_both_ways_over_visible_text() {
        let doc = Arc::new(document::parse(
            "# Title\n\n**café** 12 then café 345.\n\n| café 6 | café 78 |\n| -- | -- |\n| row | more |",
            Format::Markdown,
            false,
            false,
        ));
        let mut search = Search::default();
        search.append(r"café [0-9]+");
        assert!(!search.find(&doc, 0, false));
        search.toggle_pattern();
        for expected in ["café 12", "café 345", "café 6", "café 78", "café 12"] {
            assert!(pattern_step(&mut search, &doc, false));
            let [(_, from, raw), (_, to, _)] = search.match_ends().unwrap();
            assert_eq!(&raw[from..to], expected);
        }
        for expected in ["café 78", "café 6", "café 345", "café 12"] {
            assert!(pattern_step(&mut search, &doc, true));
            let [(_, from, raw), (_, to, _)] = search.match_ends().unwrap();
            assert_eq!(&raw[from..to], expected);
        }
        assert!(!search.pending());
        search.close();
        assert!(!search.pattern_mode());
    }

    #[test]
    fn regex_respects_lines_ignores_empty_matches_and_keeps_context() {
        let sample = "écat cat\ndog\n";
        let find = |re, start, reverse| {
            pattern_find(&Regex::new(re).unwrap(), sample, start, reverse, || false)
        };
        assert_eq!(find(r"\bcat", 2, false), Some(6..9));
        assert_eq!(find(r"^écat", 2, false), None);
        assert_eq!(find(r"cat$", 6, true), None);
        assert_eq!(find(r"cat$", 9, true), Some(6..9));
        assert_eq!(find(r"^dog$", sample.len(), true), Some(10..13));
        assert_eq!(find(r"cat\s+dog", 0, false), None);
        assert_eq!(find(r"^|$", 0, false), None);
        assert_eq!(find(r"^|$", sample.len(), true), None);
        assert_eq!(find(r"x*|dog", 0, false), None); // Empty alternative wins.
    }

    #[test]
    fn regex_invalid_and_stale_results_recover_after_edit_or_toggle() {
        let doc = Arc::new(document::parse("café", Format::Plain, false, false));
        let mut s = Search::default();
        s.toggle_pattern();
        s.append("[");
        assert!(!pattern_step(&mut s, &doc, false));
        assert!(s.invalid_pattern());
        assert!(s.index.is_none());
        assert!(s.pattern_job(doc.clone(), 0, false).is_none());
        s.backspace();
        s.append(".");
        let stale = s.pattern_job(doc.clone(), 0, false).unwrap().run().unwrap();
        s.append(".");
        assert_eq!(s.pattern_ready(stale), None);
        let cancelled = s.pattern_job(doc.clone(), 0, false).unwrap();
        s.toggle_pattern();
        assert!(cancelled.run().is_none());
        assert!(!s.invalid_pattern());
        s.toggle_pattern();
        assert!(pattern_step(&mut s, &doc, false));
        assert!(s.index.is_some());
    }

    #[test]
    fn regex_matches_over_an_artificial_chunk_boundary() {
        let doc = Arc::new(document::parse(
            &format!("{}startfinish", "x".repeat(4091)),
            Format::Plain,
            false,
            false,
        ));
        let mut s = Search::default();
        s.toggle_pattern();
        s.append("start.*ish$");
        assert!(pattern_step(&mut s, &doc, false));
        let [start, end] = s.match_ends().unwrap();
        assert_eq!((start.0.block, start.1), (0, 4091));
        assert_eq!((end.0.block, end.1), (1, 6));
    }

    #[test]
    #[ignore = "timing benchmark; run with --release -- --ignored --nocapture"]
    fn pattern_search_timings() {
        use std::{hint::black_box, time::Instant};
        for bytes in [50_000, 4 * 1024 * 1024] {
            let line = "INFO command job finished with no errors\n";
            let input = format!("{}Error: 543\n", line.repeat(bytes / line.len()));
            let blocks = Arc::new(document::parse(&input, Format::Plain, false, false));
            let pattern = r"^Error: [0-9]+$";
            let mut samples = Vec::new();
            for _ in 0..31 {
                let mut search = Search::default();
                search.toggle_pattern();
                search.append(pattern);
                let begin = Instant::now();
                assert!(black_box(pattern_step(&mut search, &blocks, false)));
                let cold = begin.elapsed();
                let begin = Instant::now();
                assert!(black_box(pattern_step(&mut search, &blocks, false)));
                let forward_wrap = begin.elapsed();
                let begin = Instant::now();
                assert!(black_box(pattern_step(&mut search, &blocks, true)));
                let reverse_wrap = begin.elapsed();
                samples.push([cold, forward_wrap, reverse_wrap]);
            }
            let median = |i| {
                let mut times: Vec<_> = samples.iter().map(|sample| sample[i]).collect();
                times.sort_unstable();
                times[times.len() / 2]
            };
            eprintln!(
                "{} input bytes: first {:?}, next (wrap) {:?}, previous (wrap) {:?}",
                input.len(),
                median(0),
                median(1),
                median(2)
            );
        }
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
