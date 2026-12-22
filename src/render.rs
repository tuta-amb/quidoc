use crate::{
    config::{Config, Rgb},
    document::{Align, Block, Body, Format, Ink, Span, TableRow},
    search::{PatternJob, PatternResult, Search, Target},
};
use cosmic_text::{
    Attrs, BidiParagraphs, Buffer, Color, Family, FontSystem, Metrics, Shaping, Style, SwashCache,
    SwashContent, SwashImage, Weight, fontdb,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

const FONTS: [&[u8]; 5] = [
    include_bytes!("../fonts/regular.ttf"),
    include_bytes!("../fonts/bold.ttf"),
    include_bytes!("../fonts/italic.ttf"),
    include_bytes!("../fonts/bold-italic.ttf"),
    include_bytes!("../fonts/mono.ttf"),
];

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone)]
struct Hover {
    area: Rect,
    link: Arc<str>,
}

struct Text {
    buffer: Buffer,
    x: f32,
    y: f32,
    height: f32,
    inks: Vec<Ink>,
    clip: Rect,
}

struct Region {
    y: f32,
    end: f32,
    block: usize,
    row: usize,
    rectangles: Vec<(Rect, Rgb)>,
    texts: Vec<Text>,
    image: Option<Rect>,
}

#[derive(Default)]
struct Layout {
    regions: Vec<Region>,
    block: usize,
    row: usize,
    columns: usize,
    y: f32,
    links: Vec<Hover>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    region: usize,
    text: usize,
    line: usize,
    byte: usize,
}

#[derive(Clone, Copy)]
struct Selection {
    start: Position,
    end: Position,
}

impl Selection {
    fn ordered(self) -> (Position, Position) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

#[derive(Clone, Copy)]
struct View {
    width: u32,
    height: u32,
    scale: f32,
    margin: f32,
    x: f32,
    measure: f32,
}

impl View {
    fn new(c: &Config, width: u32, height: u32, scale: f32) -> Self {
        let margin = (c.spacing.margin * scale).min(width.min(height) as f32 / 4.0);
        let measure = (c.spacing.measure * scale)
            .min(width as f32 - 2.0 * margin)
            .max(1.0);
        Self {
            width,
            height,
            scale,
            margin,
            measure,
            x: ((width as f32 - measure) / 2.0).round(),
        }
    }
}

pub struct Renderer {
    config: Config,
    format: Format,
    blocks: Arc<Vec<Block>>,
    fonts: FontSystem,
    swash: SwashCache,
    layout: Layout,
    view: View,
    scroll: f32,
    following: bool,
    zoom: f32,
    images: HashMap<usize, image::RgbaImage>,
    requested_images: HashSet<usize>,
    pending_images: usize,
    selection: Option<Selection>,
    pub search: Search,
    match_selection: Option<Selection>,
    reveal_match: bool,
    missing_glyph: bool,
    fallback_requested: bool,
}

impl Renderer {
    pub fn new(config: Config, format: Format, blocks: Vec<Block>) -> Result<Self, String> {
        let mut db = fontdb::Database::new();
        for font in FONTS {
            db.load_font_data(font.to_vec());
        }
        if config.system_font_fallback {
            db.load_system_fonts();
        }
        for path in &config.typography.font_files {
            let before = db.faces().count();
            db.load_font_file(path)
                .map_err(|e| format!("cannot load font {}: {e}", path.display()))?;
            if db.faces().count() == before {
                return Err(format!("no usable font faces in {}", path.display()));
            }
        }
        for family in [&config.typography.family, &config.typography.mono_family] {
            if !db
                .faces()
                .any(|face| face.families.iter().any(|(name, _)| name == family))
            {
                return Err(format!(
                    "font family {family:?} not loaded; check typography.font_files"
                ));
            }
        }
        db.set_sans_serif_family(config.typography.family.clone());
        db.set_monospace_family(config.typography.mono_family.clone());
        let view = View::new(&config, 1, 1, 1.);
        let fallback_requested = config.system_font_fallback;
        Ok(Self {
            config,
            format,
            blocks: Arc::new(blocks),
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), db),
            swash: SwashCache::new(),
            layout: Layout::default(),
            view,
            scroll: 0.,
            following: false,
            zoom: 1.,
            images: HashMap::new(),
            requested_images: HashSet::new(),
            pending_images: 0,
            selection: None,
            search: Search::default(),
            match_selection: None,
            reveal_match: false,
            missing_glyph: false,
            fallback_requested,
        })
    }

    pub fn fallback_job(&mut self) -> Option<(fontdb::Database, String)> {
        if self.fallback_requested || !self.missing_glyph {
            return None;
        }
        self.fallback_requested = true;
        Some((self.fonts.db().clone(), self.fonts.locale().to_owned()))
    }

    pub fn fallback_ready(&mut self, db: fontdb::Database, locale: String) {
        self.fonts = FontSystem::new_with_locale_and_db(locale, db);
        self.reset();
    }

    pub fn replace_document(&mut self, blocks: Vec<Block>) {
        self.blocks = Arc::new(blocks);
        self.search.replace_document();
        self.match_selection = None;
        self.reveal_match = false;
        self.layout = Layout {
            y: self.view.margin,
            ..Layout::default()
        };
        self.selection = None;
    }

    pub fn update_stream(&mut self, blocks: Vec<Block>) -> bool {
        let prefix = self
            .blocks
            .iter()
            .zip(&blocks)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix == self.blocks.len() && prefix == blocks.len() {
            return false;
        }
        let l = &mut self.layout;
        let keep = l.regions.partition_point(|r| r.block < prefix);
        if let Some(first_changed) = l.regions.get(keep) {
            l.y = first_changed.y;
            l.block = first_changed.block;
            l.row = 0;
            l.regions.truncate(keep);
        }
        l.links.clear();
        self.images.retain(|block, _| *block < prefix);
        self.requested_images.retain(|block| *block < prefix);
        if self
            .selection
            .is_some_and(|s| s.start.region >= keep || s.end.region >= keep)
        {
            self.selection = None;
        }
        self.blocks = Arc::new(blocks);
        self.search.replace_document();
        self.match_selection = None;
        self.reveal_match = false;
        true
    }

    pub fn follow_stream(&mut self, follow: bool) {
        self.following = follow;
    }

    fn reset(&mut self) {
        self.layout = Layout {
            y: self.view.margin,
            ..Layout::default()
        };
        self.match_selection = None;
        self.swash = SwashCache::new();
        self.selection = None;
    }

    fn metrics(&self, width: u32, height: u32, scale: f32) -> View {
        View::new(&self.config, width, height, scale * self.zoom)
    }

    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        let view = self.metrics(width, height, scale);
        let changed = self.view.width != width
            || self.view.scale != view.scale
            || self.view.margin != view.margin;
        self.view = view;
        if changed {
            self.reset();
        }
    }

    pub fn zoom(&mut self, factor: f32, scale: f32) {
        let next = if factor == 0. {
            1.
        } else {
            (self.zoom * factor).clamp(0.6, 2.5)
        };
        self.scroll *= next / self.zoom;
        self.zoom = next;
        self.resize(self.view.width, self.view.height, scale);
    }

    pub fn scroll_by(&mut self, delta: f32) {
        if delta < 0. {
            self.following = false;
        }
        self.scroll = (self.scroll + delta).max(0.);
    }
    pub fn viewport(&self) -> f32 {
        self.view.height as f32
    }
    pub fn top(&mut self) {
        self.following = false;
        self.scroll = 0.;
    }
    pub fn end(&mut self) {
        self.layout_to(f32::INFINITY);
        self.scroll = self.maximum();
    }

    pub fn link_at(&self, x: f32, y: f32) -> Option<Arc<str>> {
        self.layout
            .links
            .iter()
            .find(|hit| hit.area.contains(x, y))
            .map(|hit| hit.link.clone())
    }

    pub fn selection_point(&self, x: f32, y: f32) -> Option<Position> {
        let y = y + self.scroll.round();
        let range = &self.layout.regions;
        if range.is_empty() {
            return None;
        }
        let current = range.partition_point(|r| r.end <= y).min(range.len() - 1);
        let (region_index, region) = range
            .iter()
            .enumerate()
            .skip(current)
            .find(|(_, r)| !r.texts.is_empty() && r.image.is_none())
            .or_else(|| {
                range[..current]
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, r)| !r.texts.is_empty() && r.image.is_none())
            })?;
        let (text_index, text) = region.texts.iter().enumerate().min_by(|(_, a), (_, b)| {
            let distance = |t: &Text| (t.x - x).max(x - t.x - t.clip.w).max(0.);
            distance(a).total_cmp(&distance(b))
        })?;
        let cursor = text.buffer.hit(x - text.x.round(), y - text.y.round())?;
        Some(Position {
            region: region_index,
            text: text_index,
            line: cursor.line,
            byte: cursor.index,
        })
    }

    pub fn want_text_cursor(&self, x: f32, y: f32) -> bool {
        let y = y + self.scroll.round();
        let index = self.layout.regions.partition_point(|r| r.end <= y);
        self.layout
            .regions
            .get(index)
            .is_some_and(|r| r.image.is_none() && r.texts.iter().any(|t| t.clip.contains(x, y)))
    }

    pub fn select_between(&mut self, start: Position, end: Position) {
        self.selection = Some(Selection { start, end });
    }
    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn select_word(&mut self, at: Position) {
        let Some(text) = self
            .layout
            .regions
            .get(at.region)
            .and_then(|r| r.texts.get(at.text))
            .and_then(|t| t.buffer.lines.get(at.line))
            .map(|l| l.text())
        else {
            return;
        };
        let bounds = text
            .split_word_bound_indices()
            .find(|&(start, segment)| start <= at.byte && at.byte < start + segment.len())
            .or_else(|| {
                text.split_word_bound_indices()
                    .next_back()
                    .filter(|_| at.byte == text.len())
            });
        if let Some((start, word)) = bounds {
            self.select_between(
                Position { byte: start, ..at },
                Position {
                    byte: start + word.len(),
                    ..at
                },
            );
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection?.ordered();
        if start == end {
            return None;
        }
        let mut output = String::new();
        for (ri, region) in self
            .layout
            .regions
            .iter()
            .enumerate()
            .take(end.region + 1)
            .skip(start.region)
        {
            if ri > start.region && !self.blocks[region.block].continued {
                output.push('\n');
            }
            if let Body::Blank(lines) = self.blocks[region.block].body {
                output.extend(std::iter::repeat_n('\n', lines.saturating_sub(1)));
                continue;
            }
            for (ti, text) in region.texts.iter().enumerate() {
                let key = (ri, ti);
                if key < (start.region, start.text) || key > (end.region, end.text) {
                    continue;
                }
                if ti > 0 && key > (start.region, start.text) {
                    output.push(
                        if matches!(self.blocks[region.block].body, Body::Table(_)) {
                            '\t'
                        } else {
                            ' '
                        },
                    );
                }
                for (li, line) in text.buffer.lines.iter().enumerate() {
                    let base = Position {
                        region: ri,
                        text: ti,
                        line: li,
                        byte: 0,
                    };
                    let source = line.text();
                    if (base.region, base.text, base.line) < (start.region, start.text, start.line)
                        || base > end
                    {
                        continue;
                    }
                    let from = if (ri, ti, li) == (start.region, start.text, start.line) {
                        start.byte
                    } else {
                        0
                    };
                    let to = if (ri, ti, li) == (end.region, end.text, end.line) {
                        end.byte
                    } else {
                        source.len()
                    };
                    if li > 0 && (ri, ti, li) > (start.region, start.text, start.line) {
                        output.push('\n');
                    }
                    if let Some(slice) = source.get(from..to) {
                        output.push_str(slice);
                    }
                }
            }
        }
        Some(output)
    }

    pub fn anchor(&mut self, anchor: &str) {
        self.following = false;
        if anchor.is_empty() {
            self.top();
            return;
        }
        let Some(target) = self
            .blocks
            .iter()
            .position(|b| b.anchors.iter().any(|a| a == anchor))
        else {
            return;
        };
        while self.layout.block <= target && self.layout_one() {}
        if let Some(region) = self.layout.regions.iter().find(|r| r.block == target) {
            self.scroll = (region.y - self.view.margin).max(0.);
        }
    }

    fn maximum(&self) -> f32 {
        (self.layout.y + self.view.margin + self.search_height() - self.view.height as f32).max(0.)
    }

    fn layout_to(&mut self, y: f32) {
        while self.layout.y <= y && self.layout_one() {}
    }

    fn layout_one(&mut self) -> bool {
        let l = &mut self.layout;
        let ix = l.block;
        let Some(block) = self.blocks.get(ix) else {
            return false;
        };
        let v = self.view;
        let c = &self.config;
        let gap = c.spacing.paragraph_gap * v.scale;
        let mut shaper = Shaper {
            fonts: &mut self.fonts,
            config: c,
            scale: v.scale,
        };
        let mut region = Region {
            y: l.y,
            end: l.y,
            block: ix,
            row: l.row,
            rectangles: vec![],
            texts: vec![],
            image: None,
        };
        let indent = (f32::from(block.depth) * 25. + f32::from(block.quote) * 16.) * v.scale;
        let x = v.x + indent.min(v.measure * 0.55);
        let width = (v.measure - (x - v.x)).max(1.);
        let mut y = l.y;
        let (advance, after) = match &block.body {
            Body::Blank(lines) => {
                y += (c.typography.font_size * v.scale * c.spacing.line_height).ceil()
                    * *lines as f32;
                (true, 0.)
            }
            Body::Rule => {
                y += 4. * v.scale;
                region.rectangles.push((
                    Rect {
                        x,
                        y,
                        w: width,
                        h: v.scale.max(1.),
                    },
                    c.colors.border,
                ));
                y += 7. * v.scale;
                (true, gap)
            }
            Body::Text(spans) => {
                let size = match block.heading {
                    1 => 1.9,
                    2 => 1.55,
                    3 => 1.28,
                    4 => 1.13,
                    5 => 1.04,
                    _ => 1.,
                };
                if block.heading > 0 && ix > 0 && !block.continued {
                    y += 3. * v.scale;
                }
                let pad = if block.code { 9. * v.scale } else { 0. };
                let top_pad = if block.continued { 0. } else { pad };
                let bottom_pad = if block.continues { 0. } else { pad };
                let text = shaper.text(
                    spans,
                    x + pad,
                    y + top_pad,
                    (width - 2. * pad).max(1.),
                    if block.code { 0.90 } else { size },
                    Align::Start,
                );
                if block.code {
                    region.rectangles.push((
                        Rect {
                            x,
                            y,
                            w: width,
                            h: text.height + top_pad + bottom_pad,
                        },
                        c.colors.code,
                    ));
                }
                if !block.marker.is_empty() {
                    let marker_width = (c.typography.font_size
                        * 0.72
                        * block.marker.chars().count() as f32
                        * v.scale)
                        .max(30. * v.scale);
                    // Markers may hang into the reading column's left margin. Keeping
                    // them inside the indent alone wraps a checkbox in wide font faces.
                    let mark_x = (x - marker_width - 6. * v.scale).max(0.);
                    let span = Span {
                        text: block.marker.clone(),
                        ink: Ink {
                            muted: true,
                            ..Ink::default()
                        },
                    };
                    region.texts.push(shaper.text(
                        &[span],
                        mark_x,
                        y,
                        (x - mark_x - 6. * v.scale).max(1.),
                        0.82,
                        Align::End,
                    ));
                }
                y += text.height + top_pad + bottom_pad;
                region.texts.push(text);
                let after = if self.format == Format::Plain || block.continues {
                    0.
                } else if block.depth > 0 {
                    gap * 0.45
                } else {
                    gap
                };
                (true, after)
            }
            Body::Image { alt, ratio, .. } => {
                let h = ratio
                    .map(|ratio| width / ratio)
                    .unwrap_or(176. * v.scale)
                    .clamp(32. * v.scale, 350. * v.scale);
                region.image = Some(Rect { x, y, w: width, h });
                let span = Span {
                    text: format!("[{alt}]"),
                    ink: Ink {
                        italic: true,
                        muted: true,
                        ..Ink::default()
                    },
                };
                region.texts.push(shaper.text(
                    &[span],
                    x + 6. * v.scale,
                    y + 6. * v.scale,
                    (width - 12. * v.scale).max(1.),
                    1.,
                    Align::Start,
                ));
                y += h;
                (true, gap)
            }
            Body::Table(rows) => {
                if l.row == 0 {
                    l.columns = rows
                        .iter()
                        .flat_map(|row| row.cells.iter().map(|cell| cell.column + cell.colspan))
                        .max()
                        .unwrap_or(1)
                        .max(1);
                }
                y += shaper.table_row(&rows[l.row], &mut region, (x, y, width), l.columns, l.row);
                l.row += 1;
                if l.row == rows.len() {
                    l.row = 0;
                    (true, gap)
                } else {
                    (false, 0.)
                }
            }
        };
        for depth in 0..block.quote {
            let qx = v.x + f32::from(depth) * 10. * v.scale;
            if qx >= x {
                break;
            }
            region.rectangles.push((
                Rect {
                    x: qx,
                    y: l.y,
                    w: (2. * v.scale).max(1.),
                    h: y - l.y + after.min(4. * v.scale),
                },
                c.colors.border,
            ));
        }
        region.end = y;
        l.regions.push(region);
        l.y = y + after;
        if advance {
            l.block += 1;
        }
        true
    }

    pub fn next_images(&mut self) -> Vec<(usize, String)> {
        let mut jobs = Vec::new();
        let regions = &self.layout.regions;
        let first = regions.partition_point(|region| region.end < self.scroll);
        let bottom = self.scroll + self.viewport();
        for region in &regions[first..] {
            if self.pending_images >= 3 || region.y >= bottom {
                break;
            }
            if let Body::Image { source, .. } = &self.blocks[region.block].body
                && self.requested_images.insert(region.block)
            {
                jobs.push((region.block, source.clone()));
                self.pending_images += 1;
            }
        }
        jobs
    }

    pub fn image_ready(&mut self, block: usize, source: &str, image: Option<image::RgbaImage>) {
        self.pending_images = self.pending_images.saturating_sub(1);
        if let Some(image) = image
            && self.blocks.get(block).is_some_and(
                |b| matches!(&b.body, Body::Image { source: current, .. } if current == source),
            )
        {
            if self.images.len() >= 16 {
                let current = self.layout.regions.partition_point(|r| r.end < self.scroll);
                if let Some(near) = self.layout.regions.get(current).map(|r| r.block)
                    && let Some(far) = self
                        .images
                        .keys()
                        .copied()
                        .max_by_key(|&k| k.abs_diff(near))
                {
                    self.images.remove(&far);
                    self.requested_images.remove(&far);
                }
            }
            self.images.insert(block, image);
        }
        // The reserved rectangle is unchanged. Scroll and selection don't move.
    }

    fn search_height(&self) -> f32 {
        if self.search.open {
            (36. * self.view.scale).clamp(28., self.viewport() * 0.5 + 28.)
        } else {
            0.
        }
    }

    pub fn over_search(&self, y: f32) -> bool {
        self.search.open && y >= self.viewport() - self.search_height()
    }

    pub fn search_next(&mut self, reverse: bool) -> Option<PatternJob> {
        self.following = false;
        let start = self
            .layout
            .regions
            .get(
                self.layout
                    .regions
                    .partition_point(|r| r.end <= self.scroll),
            )
            .map_or(self.layout.block, |r| r.block);
        if self.search.pattern_mode() {
            self.search.pattern_job(self.blocks.clone(), start, reverse)
        } else {
            self.match_selection = None;
            self.reveal_match = self.search.find(&self.blocks, start, reverse);
            None
        }
    }

    pub fn pattern_ready(&mut self, result: PatternResult) {
        if let Some(found) = self.search.pattern_ready(result) {
            self.match_selection = None;
            self.reveal_match = found;
        }
    }

    pub fn toggle_search_pattern(&mut self) {
        self.search.toggle_pattern();
        self.match_selection = None;
        self.reveal_match = false;
    }

    pub fn search_edit(&mut self, input: Option<&str>) {
        match input {
            Some(input) => self.search.append(input),
            None => self.search.backspace(),
        }
        self.match_selection = None;
        self.reveal_match = false;
    }

    pub fn search_close(&mut self) {
        self.search.close();
        self.match_selection = None;
        self.reveal_match = false;
    }

    fn match_position(&self, target: Target, byte: usize, raw: &str) -> Option<Position> {
        let region = self
            .layout
            .regions
            .partition_point(|r| (r.block, r.row) < (target.block, target.row));
        let r = self.layout.regions.get(region)?;
        if (r.block, r.row) != (target.block, target.row) {
            return None;
        }
        let offset = raw.as_ptr() as usize;
        let (line, paragraph_start) =
            BidiParagraphs::new(raw).enumerate().find_map(|(i, line)| {
                let start = line.as_ptr() as usize - offset;
                (start <= byte && byte <= start + line.len()).then_some((i, start))
            })?;
        Some(Position {
            region,
            text: target.text,
            line,
            byte: byte - paragraph_start,
        })
    }

    /// Lay out toward a distant result in bounded slices so typing and Escape
    /// still work while a long document is being shaped.
    fn prepare_match(&mut self) -> bool {
        if self.match_selection.is_some() {
            return false;
        }
        let Some([_, (last, _, _)]) = self.search.match_ends() else {
            return false;
        };
        if self.reveal_match {
            let deadline = Instant::now() + Duration::from_millis(10);
            while self.layout.block < last.block
                || (self.layout.block == last.block && self.layout.row <= last.row)
            {
                if !self.layout_one() {
                    break;
                }
                if Instant::now() >= deadline {
                    return true;
                }
            }
        }
        let [(a, lo, a_text), (b, hi, b_text)] = self.search.match_ends().expect("active match");
        let (Some(start), Some(end)) = (
            self.match_position(a, lo, a_text),
            self.match_position(b, hi, b_text),
        ) else {
            self.reveal_match = false;
            return false;
        };
        self.match_selection = Some(Selection { start, end });
        if std::mem::take(&mut self.reveal_match) {
            let visible = self.viewport() - self.search_height();
            let text = &self.layout.regions[start.region].texts[start.text];
            if let Some(run) = text.buffer.layout_runs().find(|r| {
                r.line_i == start.line
                    && r.glyphs
                        .iter()
                        .any(|g| g.start <= start.byte && start.byte < g.end)
            }) {
                let top = text.y + run.line_top;
                if top < self.scroll || top + run.line_height > self.scroll + visible {
                    self.scroll = (top - visible * 0.28).max(0.);
                }
            }
        }
        false
    }

    pub fn draw(&mut self, pixels: &mut [u32]) -> bool {
        let v = self.view;
        let mut working = false;
        if self.following {
            let limit = Instant::now() + Duration::from_millis(6);
            while self.layout_one() {
                if Instant::now() >= limit {
                    working = true;
                    break;
                }
            }
            self.scroll = self.maximum();
        } else {
            self.layout_to(self.scroll + v.height as f32);
        }
        working |= self.prepare_match();
        if self.search.open && !self.following {
            self.layout_to(self.scroll + v.height as f32);
        }
        if self.layout.block == self.blocks.len() {
            self.scroll = self.scroll.min(self.maximum());
        }
        let scroll = self.scroll.round();
        let bar = self.search_height();
        let limit = scroll + v.height as f32 - bar;
        let colors = &self.config.colors;
        let mut frame = Frame {
            pixels,
            width: v.width as usize,
            height: v.height as usize,
        };
        frame.pixels.fill(colors.background.0);
        let l = &mut self.layout;
        l.links.clear();
        let first = l.regions.partition_point(|r| r.end < scroll);
        let selected = self
            .selection
            .map(Selection::ordered)
            .filter(|(a, b)| a != b);
        let found = self.match_selection.map(Selection::ordered);
        for (ri, region) in l
            .regions
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, r)| r.y < limit)
        {
            for &(rect, color) in &region.rectangles {
                frame.rect(
                    Rect {
                        y: rect.y - scroll,
                        ..rect
                    },
                    color,
                );
            }
            if let Some(rect) = region.image {
                if let Some(image) = self.images.get(&region.block) {
                    let scale = (rect.w / image.width() as f32)
                        .min(rect.h / image.height() as f32)
                        .min(self.view.scale);
                    let w = image.width() as f32 * scale;
                    let h = image.height() as f32 * scale;
                    frame.image(
                        Rect {
                            x: rect.x,
                            y: rect.y - scroll,
                            w,
                            h,
                        },
                        image,
                    );
                    continue;
                }
                frame.rect(
                    Rect {
                        y: rect.y - scroll,
                        ..rect
                    },
                    colors.code,
                );
            }
            for (ti, text) in region.texts.iter().enumerate() {
                let ox = text.x.round();
                let oy = (text.y - scroll).round();
                for run in text.buffer.layout_runs() {
                    let top = oy + run.line_top;
                    if top + run.line_height < 0. {
                        continue;
                    }
                    if top >= v.height as f32 {
                        break;
                    }
                    for glyph in run.glyphs {
                        self.missing_glyph |= glyph.glyph_id == 0;
                        let x = ox + glyph.x;
                        let ink = &text.inks[glyph.metadata];
                        let run_rect = Rect {
                            x,
                            y: top,
                            w: glyph.w.min((text.clip.x + text.clip.w - x).max(0.)),
                            h: run.line_height,
                        };
                        if run_rect.w > 0. && (selected.is_some() || found.is_some()) {
                            let start = Position {
                                region: ri,
                                text: ti,
                                line: run.line_i,
                                byte: glyph.start,
                            };
                            let end = Position {
                                byte: glyph.end,
                                ..start
                            };
                            let inside = |selection: Option<(Position, Position)>| {
                                selection.is_some_and(|(a, b)| start < b && end > a)
                            };
                            if inside(found) {
                                frame.rect(run_rect, colors.selection);
                                frame.rect(
                                    Rect {
                                        y: run_rect.y + run_rect.h - v.scale.max(1.),
                                        h: v.scale.max(1.),
                                        ..run_rect
                                    },
                                    colors.accent,
                                );
                            } else if inside(selected) {
                                frame.rect(run_rect, colors.selection);
                            }
                        }
                        let color = if ink.link.is_some() {
                            colors.accent
                        } else if ink.muted {
                            colors.muted
                        } else {
                            colors.foreground
                        };
                        let shift = match ink.baseline_shift {
                            1 => glyph.font_size * 0.41,
                            -1 => -glyph.font_size * 0.23,
                            _ => 0.,
                        };
                        let baseline = (oy + run.line_y - shift).round();
                        let physical = glyph.physical((ox, baseline), 1.);
                        let xmin = text.clip.x.floor() as i32;
                        let xmax = (text.clip.x + text.clip.w).ceil() as i32;
                        if let Some(image) =
                            self.swash.get_image(&mut self.fonts, physical.cache_key)
                        {
                            frame.glyph(physical.x, physical.y, xmin, xmax, image, color);
                        }
                        if run_rect.w <= 0. {
                            continue;
                        }
                        if ink.strike {
                            frame.rect(
                                Rect {
                                    y: baseline - glyph.font_size * 0.29,
                                    h: v.scale.max(1.),
                                    ..run_rect
                                },
                                color,
                            );
                        }
                        if ink.underline || ink.link.is_some() {
                            frame.rect(
                                Rect {
                                    y: baseline + v.scale,
                                    h: v.scale.max(1.),
                                    ..run_rect
                                },
                                color,
                            );
                        }
                        if let Some(link) = &ink.link {
                            l.links.push(Hover {
                                area: run_rect,
                                link: link.clone(),
                            });
                        }
                    }
                }
            }
        }
        if scroll > 0. || l.block < self.blocks.len() {
            // A fixed-width thumb shows scroll state without forcing layout of the remaining input.
            let track = v.height as f32 - 12.;
            let known = (l.y + v.margin).max(v.height as f32);
            let ratio = if l.block < self.blocks.len() {
                (l.block + 1) as f32 / self.blocks.len().max(1) as f32
            } else {
                1.
            };
            let estimate = (known / ratio).max(known);
            let thumb = (track * v.height as f32 / estimate).clamp(12., track.max(12.));
            let progress = (scroll / (estimate - v.height as f32).max(1.)).clamp(0., 1.);
            frame.rect(
                Rect {
                    x: v.width as f32 - 5.,
                    y: 6. + (track - thumb) * progress,
                    w: 2.,
                    h: thumb,
                },
                colors.border,
            );
        }
        if self.search.open {
            let width = v.width as f32;
            let y = v.height as f32 - bar;
            frame.rect(
                Rect {
                    x: 0.,
                    y,
                    w: width,
                    h: bar,
                },
                colors.code,
            );
            frame.rect(
                Rect {
                    x: 0.,
                    y,
                    w: width,
                    h: 1.,
                },
                colors.border,
            );
            let label = if working || self.search.pending() {
                "Finding…"
            } else if self.search.invalid_pattern() {
                "Invalid regex"
            } else if self.search.no_match() {
                "No matches"
            } else {
                "Find:"
            };
            let mut value = if self.search.pattern_mode() {
                format!("[.*] {label} ")
            } else {
                format!("{label} ")
            };
            let tail = self
                .search
                .query
                .grapheme_indices(true)
                .rev()
                .nth(((width / (9. * v.scale)) as usize).saturating_sub(20))
                .map_or(0, |(i, _)| i);
            if tail > 0 {
                value.push('…');
            }
            value.push_str(&self.search.query[tail..]);
            value.push('|');
            let content = [Span {
                text: value,
                ink: Ink::default(),
            }];
            let mut shaper = Shaper {
                fonts: &mut self.fonts,
                config: &self.config,
                scale: v.scale,
            };
            let text = shaper.text(
                &content,
                10. * v.scale,
                y + 5. * v.scale,
                (width - 20. * v.scale).max(1.),
                0.85,
                Align::Start,
            );
            if let Some(run) = text.buffer.layout_runs().next() {
                for glyph in run.glyphs {
                    let physical =
                        glyph.physical((text.x.round(), (text.y + run.line_y).round()), 1.);
                    if let Some(image) = self.swash.get_image(&mut self.fonts, physical.cache_key) {
                        frame.glyph(
                            physical.x,
                            physical.y,
                            0,
                            v.width as i32,
                            image,
                            colors.foreground,
                        );
                    }
                }
            }
        }
        working
    }
}

struct Shaper<'a> {
    fonts: &'a mut FontSystem,
    config: &'a Config,
    scale: f32,
}

impl Shaper<'_> {
    fn text(
        &mut self,
        spans: &[Span],
        x: f32,
        y: f32,
        width: f32,
        multiplier: f32,
        align: Align,
    ) -> Text {
        let font_size = self.config.typography.font_size * self.scale * multiplier;
        let line_height = (font_size * self.config.spacing.line_height).ceil();
        let mut buffer = Buffer::new_empty(Metrics::new(font_size, line_height));
        buffer.set_size(self.fonts, Some(width), None);
        let spacing = self.config.typography.letter_spacing;
        let attrs = Attrs::new().letter_spacing(spacing);
        let span_attrs = |i, s: &Span| {
            let attrs = attrs
                .clone()
                .metadata(i + 1)
                .family(if s.ink.mono {
                    Family::Monospace
                } else {
                    Family::SansSerif
                })
                .style(if s.ink.italic {
                    Style::Italic
                } else {
                    Style::Normal
                })
                .weight(if s.ink.bold {
                    Weight::BOLD
                } else {
                    Weight::NORMAL
                });
            let attrs = if s.ink.baseline_shift == 0 {
                attrs
            } else {
                attrs.metrics(Metrics::new(font_size * 0.70, line_height))
            };
            attrs
        };
        let align = match align {
            Align::Start => None,
            Align::Center => Some(cosmic_text::Align::Center),
            Align::End => Some(cosmic_text::Align::Right),
        };
        if let [span] = spans
            && align.is_none()
            && !span.text.is_empty()
            && span.text.bytes().all(|b| matches!(b, b' '..=b'~' | b'\t'))
        {
            // No paragraph boundaries or attribute ranges to resolve. Keep
            // advanced shaping (including kerning) for this common case too.
            buffer.set_text(
                self.fonts,
                &span.text,
                &span_attrs(0, span),
                Shaping::Advanced,
            );
        } else {
            let runs = spans
                .iter()
                .enumerate()
                .map(|(i, s)| (s.text.as_str(), span_attrs(i, s)));
            buffer.set_rich_text(self.fonts, runs, &attrs, Shaping::Advanced, align);
        }
        let height = buffer
            .layout_runs()
            .last()
            .map_or(line_height, |r| r.line_top + r.line_height);
        let mut inks = Vec::with_capacity(spans.len() + 1);
        inks.push(Ink::default());
        inks.extend(spans.iter().map(|span| span.ink.clone()));
        Text {
            buffer,
            x,
            y,
            height,
            inks,
            clip: Rect {
                x,
                y,
                w: width,
                h: height,
            },
        }
    }

    fn table_row(
        &mut self,
        row: &TableRow,
        region: &mut Region,
        position: (f32, f32, f32),
        columns: usize,
        index: usize,
    ) -> f32 {
        let (x, y, width) = position;
        let colors = &self.config.colors;
        let each = width / columns as f32;
        let pad = (8. * self.scale).min(each / 4.);
        let border = self.scale.max(1.);
        let mut height: f32 = (self.config.typography.font_size + 8.) * self.scale;
        let mut edges = vec![x];
        for cell in &row.cells {
            let cell_x = x + each * cell.column as f32;
            let w = each * cell.colspan as f32;
            let text = self.text(
                &cell.spans,
                cell_x + pad,
                y + pad,
                (w - 2. * pad).max(1.),
                0.93,
                cell.align,
            );
            height = height.max(text.height + 2. * pad);
            region.texts.push(text);
            edges.push(cell_x);
            edges.push((cell_x + w).min(x + width - border));
        }
        edges.push(x + width - border);
        edges.sort_by(|a, b| a.total_cmp(b));
        edges.dedup();
        if row.header || index % 2 == 1 {
            region.rectangles.push((
                Rect {
                    x,
                    y,
                    w: width,
                    h: height,
                },
                colors.code,
            ));
        }
        for x in edges {
            region.rectangles.push((
                Rect {
                    x,
                    y,
                    w: border,
                    h: height,
                },
                colors.border,
            ));
        }
        if index == 0 {
            region.rectangles.push((
                Rect {
                    x,
                    y,
                    w: width,
                    h: border,
                },
                colors.border,
            ));
        }
        region.rectangles.push((
            Rect {
                x,
                y: y + height - border,
                w: width,
                h: border,
            },
            colors.border,
        ));
        height
    }
}

struct Frame<'a> {
    pixels: &'a mut [u32],
    width: usize,
    height: usize,
}

impl Frame<'_> {
    fn rect(&mut self, r: Rect, color: Rgb) {
        let left = (r.x.floor() as usize).min(self.width);
        let right = ((r.x + r.w).ceil() as usize).min(self.width);
        let top = (r.y.floor() as usize).min(self.height);
        let bottom = ((r.y + r.h).ceil() as usize).min(self.height);
        for line in top..bottom {
            self.pixels[line * self.width + left..line * self.width + right].fill(color.0);
        }
    }

    fn image(&mut self, rect: Rect, image: &image::RgbaImage) {
        let x0 = rect.x.round() as i32;
        let y0 = rect.y.round() as i32;
        let width = rect.w.round().max(1.) as i32;
        let height = rect.h.round().max(1.) as i32;
        for y in y0.max(0)..(y0 + height).min(self.height as i32) {
            let source_y = (y - y0) as u64 * u64::from(image.height()) / height as u64;
            for x in x0.max(0)..(x0 + width).min(self.width as i32) {
                let source_x = (x - x0) as u64 * u64::from(image.width()) / width as u64;
                let [r, g, b, a] = image.get_pixel(source_x as u32, source_y as u32).0;
                self.blend(x, y, Color::rgba(r, g, b, a));
            }
        }
    }

    fn glyph(&mut self, x: i32, y: i32, xmin: i32, xmax: i32, image: &SwashImage, color: Rgb) {
        let left = x + image.placement.left;
        let top = y - image.placement.top;
        let width = image.placement.width as usize;
        let height = image.placement.height as i32;
        let x0 = left.max(xmin).max(0);
        let x1 = (left + width as i32).min(xmax).min(self.width as i32);
        let y0 = top.max(0);
        let y1 = (top + height).min(self.height as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let count = (x1 - x0) as usize;
        for y in y0..y1 {
            let dst = y as usize * self.width + x0 as usize;
            let dst = &mut self.pixels[dst..dst + count];
            let src = (y - top) as usize * width + (x0 - left) as usize;
            match image.content {
                SwashContent::Mask => {
                    for (pixel, &alpha) in dst.iter_mut().zip(&image.data[src..src + count]) {
                        Self::blend_pixel(pixel, color.0 | (u32::from(alpha) << 24));
                    }
                }
                SwashContent::Color => {
                    for (pixel, rgba) in dst
                        .iter_mut()
                        .zip(image.data[src * 4..(src + count) * 4].chunks_exact(4))
                    {
                        let source = u32::from_be_bytes([rgba[3], rgba[0], rgba[1], rgba[2]]);
                        Self::blend_pixel(pixel, source);
                    }
                }
                // The previous SwashCache painter did not draw subpixel masks either.
                SwashContent::SubpixelMask => return,
            }
        }
    }

    #[inline]
    fn blend(&mut self, x: i32, y: i32, source: Color) {
        if (x as usize) < self.width && (y as usize) < self.height {
            Self::blend_pixel(
                &mut self.pixels[y as usize * self.width + x as usize],
                source.0,
            );
        }
    }

    #[inline]
    fn blend_pixel(pixel: &mut u32, source: u32) {
        let a = source >> 24;
        if a == 0 {
            return;
        }
        if a == 255 {
            *pixel = source & 0xffffff;
            return;
        }
        // Packed red/blue multiply without cross-channel carries.
        let inv = 255 - a;
        let rb = ((source & 0x00ff00ff) * a + (*pixel & 0x00ff00ff) * inv + 0x00800080) >> 8;
        let g = ((source & 0x0000ff00) * a + (*pixel & 0x0000ff00) * inv + 0x00008000) >> 8;
        *pixel = (rb & 0x00ff00ff) | (g & 0x0000ff00);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_keeps_layout_and_selection_before_a_changed_tail() {
        let parse = |input| crate::document::parse(input, Format::Markdown, false, false);
        let mut view = Renderer::new(
            Config::default(),
            Format::Markdown,
            parse("# Start\n\nTitle\n"),
        )
        .unwrap();
        view.resize(640, 200, 1.);
        view.layout_to(f32::INFINITY);
        let first = Position {
            region: 0,
            text: 0,
            line: 0,
            byte: 0,
        };
        view.select_between(first, Position { byte: 5, ..first });
        let end = view.layout.regions[0].end;
        assert!(view.update_stream(parse("# Start\n\nTitle\n===\n")));
        assert_eq!(view.layout.regions.len(), 1);
        assert_eq!(view.layout.regions[0].end, end);
        assert_eq!(view.selected_text().as_deref(), Some("Start"));
        assert_eq!(view.blocks[1].heading, 1);
        assert!(!view.update_stream(parse("# Start\n\nTitle\n===\n")));
    }

    #[test]
    fn follow_keeps_showing_new_output_until_user_scrolls_up() {
        let parse = |input: &str| crate::document::parse(input, Format::Plain, false, false);
        let doc = "A line of text\n".repeat(32);
        let mut view = Renderer::new(Config::default(), Format::Plain, parse(&doc)).unwrap();
        let mut pixels = vec![0; 500 * 200];
        view.resize(500, 200, 1.);
        view.follow_stream(true);
        while view.draw(&mut pixels) {}
        let before = view.scroll;
        assert!(before > 0.);
        view.update_stream(parse(&format!("{doc}Another line\n")));
        while view.draw(&mut pixels) {}
        assert!(view.scroll > before);
        assert_eq!(view.scroll, view.maximum());
        view.scroll_by(-50.);
        let scrolled = view.scroll;
        view.update_stream(parse(&format!("{doc}Another line\nYet another line\n")));
        while view.draw(&mut pixels) {}
        assert_eq!(view.scroll, scrolled);
    }

    #[test]
    fn image_results_do_not_attach_to_a_changed_stream_slot() {
        let parse = |input| crate::document::parse(input, Format::Markdown, true, false);
        let mut view = Renderer::new(
            Config::default(),
            Format::Markdown,
            parse("![one](one.png)"),
        )
        .unwrap();
        view.resize(640, 200, 1.);
        view.layout_to(f32::INFINITY);
        assert_eq!(view.next_images(), [(0, "one.png".into())]);
        view.update_stream(parse("![two](two.png)"));
        view.layout_to(f32::INFINITY);
        view.image_ready(0, "one.png", Some(image::RgbaImage::new(1, 1)));
        assert!(view.images.is_empty());
        assert_eq!(view.next_images(), [(0, "two.png".into())]);
    }

    #[test]
    fn glyph_rows_preserve_mask_color_and_clipping() {
        for content in [SwashContent::Mask, SwashContent::Color] {
            let mut image = SwashImage::new();
            image.content = content;
            image.placement = cosmic_text::Placement {
                left: -2,
                top: 2,
                width: 4,
                height: 5,
            };
            let mask = [
                0, 127, 255, 50, 60, 200, 0, 255, 250, 22, 255, 0, 0, 255, 180, 80, 70, 100, 130,
                255,
            ];
            let ink = Rgb(0x0f769d);
            image.data = if content == SwashContent::Mask {
                mask.to_vec()
            } else {
                mask.iter()
                    .flat_map(|&alpha| [32, 150, 200, alpha])
                    .collect()
            };
            let mut expected = [0x458211; 9];
            let mut actual = expected;
            let mut frame = Frame {
                pixels: &mut expected,
                width: 3,
                height: 3,
            };
            for y in 0..5 {
                for x in 0..4 {
                    let screen_x = x - 1;
                    if !(1..2).contains(&screen_x) {
                        continue;
                    }
                    let alpha = mask[(y * 4 + x) as usize];
                    let color = if content == SwashContent::Mask {
                        Color(ink.0 | (u32::from(alpha) << 24))
                    } else {
                        Color::rgba(32, 150, 200, alpha)
                    };
                    frame.blend(screen_x, y - 1, color);
                }
            }
            Frame {
                pixels: &mut actual,
                width: 3,
                height: 3,
            }
            .glyph(1, 1, 1, 2, &image, ink);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn image_scan_queues_only_regions_on_screen_in_order() {
        let input =
            "![one](one.png)\n\n![two](two.png)\n\n![three](three.png)\n\n![four](four.png)";
        let blocks = crate::document::parse(input, Format::Markdown, true, false);
        let mut view = Renderer::new(Config::default(), Format::Markdown, blocks).unwrap();
        view.resize(640, 180, 1.0);
        view.layout_to(f32::INFINITY);
        view.scroll = view.layout.regions[1].y;
        assert_eq!(view.next_images(), vec![(1, "two.png".into())]);
        assert!(view.next_images().is_empty());
        view.scroll = view.layout.regions[3].y;
        assert_eq!(view.next_images(), vec![(3, "four.png".into())]);
    }

    #[test]
    fn selecting_words_and_a_drag_across_blocks_copies_rendered_text() {
        let cfg = Config::default();
        let blocks = crate::document::parse(
            "One café word\n\nAnother line.",
            Format::Markdown,
            false,
            false,
        );
        let mut view = Renderer::new(cfg, Format::Markdown, blocks).unwrap();
        view.resize(500, 300, 1.);
        view.draw(&mut vec![0; 500 * 300]);
        let first = Position {
            region: 0,
            text: 0,
            line: 0,
            byte: 6,
        };
        view.select_word(first);
        assert_eq!(view.selected_text().as_deref(), Some("café"));
        view.select_between(
            Position {
                region: 1,
                text: 0,
                line: 0,
                byte: 7,
            },
            Position { byte: 4, ..first },
        );
        assert_eq!(view.selected_text().as_deref(), Some("café word\nAnother"));
    }

    #[test]
    fn paints_document_without_laying_out_all_input() {
        let text = format!("# Heading\n\n{}", "A later paragraph.\n\n".repeat(1000));
        let config = Config::default();
        let bg = config.colors.background.0;
        let fg = config.colors.foreground.0;
        let mut view = Renderer::new(
            config,
            Format::Markdown,
            crate::document::parse(&text, Format::Markdown, false, false),
        )
        .unwrap();
        view.resize(640, 480, 1.0);
        let mut pixels = vec![0; 640 * 480];
        view.draw(&mut pixels);
        assert_eq!(pixels[0], bg);
        assert!(pixels.contains(&fg));
        assert!(view.layout.block < 40);
        view.end();
        assert_eq!(view.layout.block, view.blocks.len());
        view.draw(&mut pixels);
        assert!(pixels.contains(&fg));
    }
}

#[cfg(test)]
#[path = "../bench/renderer.rs"]
mod benchmark;
