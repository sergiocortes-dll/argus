use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use glyphon::{
    Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution, Shaping, Style,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};

use crate::labels::{Label, Labels};
use crate::{GridCell, GridPlacement};

#[derive(Debug, Clone, PartialEq)]
pub struct FontConfig {
    pub family: Option<String>,
    pub size: f32,
    pub line_height: f32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: None,
            size: 14.0,
            line_height: 1.25,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellSize {
    pub width: f32,
    pub height: f32,
}

struct Row {
    hash: u64,
    buffer: Buffer,
    loose: Vec<LooseGlyph>,
}

const MAX_GLYPHS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    ch: char,
    cells: usize,
    bold: bool,
    italic: bool,
}

// A glyph whose advance is not a whole number of cells: drawn on its own, inside its cells.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LooseGlyph {
    col: usize,
    fg: [u8; 3],
    key: GlyphKey,
}

struct Glyph {
    buffer: Buffer,
    width: f32,
}

#[derive(Default)]
struct Glyphs(HashMap<GlyphKey, Option<Glyph>>);

impl Glyphs {
    fn is_loose(
        &mut self,
        font_system: &mut FontSystem,
        font: &FontConfig,
        scale: f32,
        cell: CellSize,
        key: GlyphKey,
    ) -> bool {
        self.0
            .entry(key)
            .or_insert_with(|| {
                let style = SpanStyle {
                    fg: [0; 3],
                    bold: key.bold,
                    italic: key.italic,
                };
                let attrs = style_attrs(font.family.as_deref(), style);
                let mut buffer = Buffer::new(font_system, metrics(font, scale));
                buffer.set_wrap(Wrap::None);
                let text = key.ch.encode_utf8(&mut [0; 4]).to_owned();
                buffer.set_text(&text, &attrs, Shaping::Advanced, None);
                buffer.shape_until_scroll(font_system, false);
                let width: f32 = buffer.layout_runs().map(|run| run.line_w).sum();
                let room = key.cells as f32 * cell.width;
                let fits = (width - room).abs() < 0.01;
                // Some macOS fonts report no usable advance.
                let width = if width.is_finite() { width } else { room };
                (!fits).then_some(Glyph { buffer, width })
            })
            .is_some()
    }

    fn area(
        &self,
        glyph: &LooseGlyph,
        cell: CellSize,
        left: f32,
        top: f32,
        bounds: TextBounds,
    ) -> Option<TextArea<'_>> {
        let Glyph { buffer, width } = self.0.get(&glyph.key)?.as_ref()?;
        let room = glyph.key.cells as f32 * cell.width;
        let scale = if *width > room { room / width } else { 1.0 };
        let [r, g, b] = glyph.fg;
        Some(TextArea {
            buffer,
            left: left + glyph.col as f32 * cell.width + (room - width * scale) / 2.0,
            top: top + (1.0 - scale) * cell.height / 2.0,
            scale,
            bounds,
            default_color: Color::rgb(r, g, b),
            custom_glyphs: &[],
        })
    }
}

pub(crate) struct TextGrid {
    font_system: FontSystem,
    all_fonts: bool,
    swash_cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    renderer: TextRenderer,
    rows: Vec<Row>,
    glyphs: Glyphs,
    labels: Labels,
    font: FontConfig,
    scale: f32,
    cell: CellSize,
    line: String,
    spans: Vec<(usize, usize, SpanStyle)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpanStyle {
    fg: [u8; 3],
    bold: bool,
    italic: bool,
}

impl TextGrid {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        font: FontConfig,
        scale: f32,
        fonts: (FontSystem, bool),
    ) -> Self {
        let (mut font_system, all_fonts) = fonts;
        let cache = Cache::new(device);
        let viewport = Viewport::new(device, &cache);
        let mut atlas = TextAtlas::new(device, queue, &cache, format);
        let renderer =
            TextRenderer::new(&mut atlas, device, wgpu::MultisampleState::default(), None);
        let cell = measure_cell(&mut font_system, &font, scale);
        log::info!("cell size: {cell:?}");

        Self {
            font_system,
            all_fonts,
            swash_cache: SwashCache::new(),
            viewport,
            atlas,
            renderer,
            rows: Vec::new(),
            glyphs: Glyphs::default(),
            labels: Labels::default(),
            font,
            scale,
            cell,
            line: String::new(),
            spans: Vec::new(),
        }
    }

    pub(crate) fn cell(&self) -> CellSize {
        self.cell
    }

    pub(crate) fn set_scale(&mut self, scale: f32) {
        if (scale - self.scale).abs() < f32::EPSILON {
            return;
        }
        self.scale = scale;
        self.cell = measure_cell(&mut self.font_system, &self.font, scale);
        self.forget_text();
    }

    pub(crate) fn set_font(&mut self, font: FontConfig) -> bool {
        if font == self.font {
            return false;
        }
        if let Some(family) = &font.family {
            crate::fonts::ensure_family(&mut self.font_system, family, &mut self.all_fonts);
        }
        self.font = font;
        self.cell = measure_cell(&mut self.font_system, &self.font, self.scale);
        log::info!("cell size: {:?}", self.cell);
        self.forget_text();
        true
    }

    fn forget_text(&mut self) {
        self.rows.clear();
        self.glyphs.0.clear();
        self.labels.clear();
    }

    pub(crate) fn measure(&mut self, label: &Label) -> (f32, f32) {
        let family = self.font.family.as_deref();
        self.labels.shape(&mut self.font_system, family, label)
    }

    pub(crate) fn caret(&mut self, label: &Label, at: usize) -> (f32, f32) {
        self.measure(label);
        self.labels.caret(label, at)
    }

    pub(crate) fn offset_at(&mut self, label: &Label, x: f32, y: f32) -> usize {
        self.measure(label);
        self.labels.offset_at(label, x, y)
    }

    pub(crate) fn fit(&mut self, label: &mut Label) {
        self.measure(label);
        let room = label.width - label.size * 0.8;
        if self.labels.cut(label, label.width).is_none() {
            return;
        }
        let mut left = self.labels.cut(label, room).unwrap_or(0);
        label.spans.retain_mut(|span| {
            let keep = left.min(span.text.len());
            left -= keep;
            span.text.truncate(keep);
            keep > 0
        });
        if let Some(last) = label.spans.last_mut() {
            last.text.truncate(last.text.trim_end().len());
            last.text.push('…');
        }
    }

    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        (width, height): (u32, u32),
        cells: &[GridCell],
        grids: &[GridPlacement],
        labels: &[Label],
    ) -> anyhow::Result<()> {
        for label in labels {
            self.measure(label);
        }
        self.viewport.update(queue, Resolution { width, height });
        if self.glyphs.0.len() > MAX_GLYPHS {
            self.forget_text();
        }
        let metrics = metrics(&self.font, self.scale);
        let row_count: usize = grids.iter().map(|g| g.rows).sum();
        self.rows.truncate(row_count);
        while self.rows.len() < row_count {
            let mut buffer = Buffer::new(&mut self.font_system, metrics);
            buffer.set_wrap(Wrap::None);
            self.rows.push(Row {
                hash: 0,
                buffer,
                loose: Vec::new(),
            });
        }

        let mut index = 0;
        let mut offset = 0;
        for grid in grids {
            let row_width = grid.cols as f32 * self.cell.width + self.cell.width;
            let len = grid.cols * grid.rows;
            let Some(grid_cells) = cells.get(offset..offset + len) else {
                break;
            };
            offset += len;
            for row_cells in grid_cells.chunks(grid.cols.max(1)) {
                let hash = row_hash(row_cells, grid.cols);
                let row = &mut self.rows[index];
                index += 1;
                if row.hash == hash {
                    continue;
                }
                row.hash = hash;
                let (font_system, font, glyphs) =
                    (&mut self.font_system, &self.font, &mut self.glyphs);
                let (scale, cell) = (self.scale, self.cell);
                build_spans(
                    row_cells,
                    &mut self.line,
                    &mut self.spans,
                    &mut row.loose,
                    |key| glyphs.is_loose(font_system, font, scale, cell, key),
                );
                let family = self.font.family.as_deref();
                let line = &self.line;
                let spans = self
                    .spans
                    .iter()
                    .map(|&(start, end, style)| (&line[start..end], span_attrs(family, style)));
                row.buffer.set_size(Some(row_width), Some(self.cell.height));
                row.buffer
                    .set_rich_text(spans, &base_attrs(family), Shaping::Advanced, None);
                row.buffer.shape_until_scroll(&mut self.font_system, false);
            }
        }

        let cell = self.cell;
        let glyphs = &self.glyphs;
        let placed = grids.iter().flat_map(|g| (0..g.rows).map(move |r| (g, r)));
        let areas = self.rows.iter().zip(placed).flat_map(|(row, (grid, r))| {
            let right = grid.x + (grid.cols + 1) as f32 * cell.width;
            let top = grid.y + r as f32 * cell.height;
            let bounds = TextBounds {
                left: grid.x as i32,
                top: grid.y as i32,
                right: (right as i32).min(width as i32),
                bottom: ((grid.y + grid.rows as f32 * cell.height) as i32).min(height as i32),
            };
            let text = TextArea {
                buffer: &row.buffer,
                left: grid.x,
                top,
                scale: 1.0,
                bounds,
                default_color: Color::rgb(255, 255, 255),
                custom_glyphs: &[],
            };
            let loose = row
                .loose
                .iter()
                .filter_map(move |glyph| glyphs.area(glyph, cell, grid.x, top, bounds));
            std::iter::once(text).chain(loose)
        });
        let shaped = &self.labels;
        let areas = areas.chain(
            labels
                .iter()
                .filter_map(|label| shaped.area(label, width, height)),
        );
        self.renderer.prepare(
            device,
            queue,
            &mut self.font_system,
            &mut self.atlas,
            &self.viewport,
            areas,
            &mut self.swash_cache,
        )?;
        Ok(())
    }

    pub(crate) fn render(&self, pass: &mut wgpu::RenderPass<'_>) -> anyhow::Result<()> {
        self.renderer.render(&self.atlas, &self.viewport, pass)?;
        Ok(())
    }

    pub(crate) fn trim(&mut self) {
        self.atlas.trim();
        self.labels.trim();
    }
}

fn row_hash(cells: &[GridCell], cols: usize) -> u64 {
    let mut hasher = DefaultHasher::new();
    cols.hash(&mut hasher);
    for cell in cells {
        (cell.ch, cell.fg, cell.bold, cell.italic, cell.spacer).hash(&mut hasher);
    }
    hasher.finish() | 1
}

fn build_spans(
    cells: &[GridCell],
    line: &mut String,
    spans: &mut Vec<(usize, usize, SpanStyle)>,
    loose: &mut Vec<LooseGlyph>,
    mut is_loose: impl FnMut(GlyphKey) -> bool,
) {
    line.clear();
    spans.clear();
    loose.clear();
    for (col, cell) in cells.iter().enumerate().filter(|(_, c)| !c.spacer) {
        let style = SpanStyle {
            fg: cell.fg,
            bold: cell.bold,
            italic: cell.italic,
        };
        let start = line.len();
        let key = GlyphKey {
            ch: cell.ch,
            cells: 1 + usize::from(cells.get(col + 1).is_some_and(|next| next.spacer)),
            bold: cell.bold,
            italic: cell.italic,
        };
        if cell.ch.is_ascii() {
            line.push(if cell.ch == '\0' { ' ' } else { cell.ch });
        } else if is_loose(key) {
            line.extend(std::iter::repeat_n(' ', key.cells));
            loose.push(LooseGlyph {
                col,
                fg: cell.fg,
                key,
            });
        } else {
            line.push(cell.ch);
        }
        match spans.last_mut() {
            Some(last) if last.2 == style => last.1 = line.len(),
            _ => spans.push((start, line.len(), style)),
        }
    }
}

fn metrics(font: &FontConfig, scale: f32) -> Metrics {
    let size = font.size * scale;
    Metrics::new(size, (size * font.line_height).round())
}

fn base_attrs(family: Option<&str>) -> Attrs<'_> {
    match family {
        Some(name) => Attrs::new().family(Family::Name(name)),
        None => Attrs::new().family(Family::Monospace),
    }
}

fn span_attrs(family: Option<&str>, style: SpanStyle) -> Attrs<'_> {
    let [r, g, b] = style.fg;
    style_attrs(family, style).color(Color::rgb(r, g, b))
}

fn style_attrs(family: Option<&str>, style: SpanStyle) -> Attrs<'_> {
    let mut attrs = base_attrs(family);
    if style.bold {
        attrs = attrs.weight(Weight::BOLD);
    }
    if style.italic {
        attrs = attrs.style(Style::Italic);
    }
    attrs
}

pub(crate) fn measure_cell(
    font_system: &mut FontSystem,
    font: &FontConfig,
    scale: f32,
) -> CellSize {
    let metrics = metrics(font, scale);
    let mut probe = Buffer::new(font_system, metrics);
    probe.set_text(
        "M",
        &base_attrs(font.family.as_deref()),
        Shaping::Advanced,
        None,
    );
    probe.shape_until_scroll(font_system, false);
    let width = probe
        .layout_runs()
        .next()
        .and_then(|run| run.glyphs.first().map(|g| g.w))
        .unwrap_or(metrics.font_size * 0.6);
    CellSize {
        width,
        height: metrics.line_height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(ch: char, fg: [u8; 3]) -> GridCell {
        GridCell {
            ch,
            fg,
            bg: [0, 0, 0],
            bold: false,
            italic: false,
            underline: false,
            spacer: false,
        }
    }

    #[test]
    fn consecutive_cells_with_same_style_share_a_span() {
        let red = [255, 0, 0];
        let blue = [0, 0, 255];
        let cells = [
            cell('a', red),
            cell('b', red),
            cell('ñ', blue),
            cell(' ', blue),
        ];
        let mut line = String::new();
        let mut spans = Vec::new();
        build_spans(&cells, &mut line, &mut spans, &mut Vec::new(), |_| false);
        assert_eq!(line, "abñ ");
        assert_eq!(spans.len(), 2);
        assert_eq!(&line[spans[0].0..spans[0].1], "ab");
        assert_eq!(&line[spans[1].0..spans[1].1], "ñ ");
    }

    #[test]
    fn spacer_cells_are_skipped() {
        let mut wide = cell('中', [1, 1, 1]);
        wide.spacer = false;
        let mut spacer = cell(' ', [1, 1, 1]);
        spacer.spacer = true;
        let mut line = String::new();
        let mut spans = Vec::new();
        let cells = [wide, spacer, cell('x', [1, 1, 1])];
        let mut loose = Vec::new();
        build_spans(&cells, &mut line, &mut spans, &mut loose, |_| false);
        assert_eq!(line, "中x");
        assert!(loose.is_empty());
        build_spans(&cells, &mut line, &mut spans, &mut loose, |_| true);
        assert_eq!(line, "  x");
        assert_eq!((loose[0].col, loose[0].key.cells), (0, 2));
    }

    #[test]
    fn every_character_starts_at_its_column() {
        let (mut fonts, _) = crate::fonts::font_system(None);
        let font = FontConfig::default();
        let size = measure_cell(&mut fonts, &font, 1.0);
        let mut cells = Vec::new();
        for (ch, wide) in [
            ('a', false),
            ('⚙', false),
            ('b', false),
            ('😀', true),
            ('c', false),
            ('中', true),
            ('│', false),
            ('ñ', false),
            ('d', false),
        ] {
            cells.push(cell(ch, [1, 1, 1]));
            if wide {
                cells.push(GridCell {
                    spacer: true,
                    ..cell(' ', [1, 1, 1])
                });
            }
        }
        let (mut line, mut spans, mut loose) = (String::new(), Vec::new(), Vec::new());
        let mut glyphs = Glyphs::default();
        build_spans(&cells, &mut line, &mut spans, &mut loose, |key| {
            glyphs.is_loose(&mut fonts, &font, 1.0, size, key)
        });
        let mut buffer = Buffer::new(&mut fonts, metrics(&font, 1.0));
        buffer.set_wrap(Wrap::None);
        buffer.set_text(&line, &base_attrs(None), Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut fonts, false);
        let run = buffer.layout_runs().next().unwrap();
        let expected = cells.len() as f32 * size.width;
        assert!((run.line_w - expected).abs() < 0.1, "{}", run.line_w);
        let bounds = TextBounds::default();
        for glyph in &loose {
            let area = glyphs.area(glyph, size, 0.0, 0.0, bounds).unwrap();
            let left = glyph.col as f32 * size.width;
            let width = glyphs.0[&glyph.key].as_ref().unwrap().width * area.scale;
            assert!(area.left >= left - 0.01, "{glyph:?} at {}", area.left);
            assert!(area.left + width <= left + glyph.key.cells as f32 * size.width + 0.01);
        }
        assert!(cfg!(not(windows)) || loose.iter().any(|g| g.key.ch == '😀'));
    }
}
