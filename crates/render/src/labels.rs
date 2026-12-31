use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use glyphon::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, TextArea, TextBounds, Weight, Wrap,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Span {
    pub text: String,
    pub color: [u8; 3],
    pub bold: bool,
    pub mono: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub size: f32,
    pub wrap: bool,
    pub spans: Vec<Span>,
    pub clip: [f32; 4],
    pub height: f32,
}

const LINE_HEIGHT: f32 = 1.45;
const MAX_KEPT: usize = 512;

struct Shaped {
    buffer: Buffer,
    size: (f32, f32),
    used: bool,
}

#[derive(Default)]
pub(crate) struct Labels(HashMap<u64, Shaped>);

fn key(label: &Label) -> u64 {
    let mut hasher = DefaultHasher::new();
    label.spans.hash(&mut hasher);
    (label.size.to_bits(), label.wrap).hash(&mut hasher);
    if label.wrap {
        label.width.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn plain(label: &Label) -> String {
    label.spans.iter().map(|s| s.text.as_str()).collect()
}

impl Labels {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn shape(
        &mut self,
        fonts: &mut FontSystem,
        mono: Option<&str>,
        label: &Label,
    ) -> (f32, f32) {
        let shaped = self.0.entry(key(label)).or_insert_with(|| {
            let metrics = Metrics::new(label.size, (label.size * LINE_HEIGHT).round());
            let mut buffer = Buffer::new(fonts, metrics);
            buffer.set_wrap(if label.wrap {
                Wrap::WordOrGlyph
            } else {
                Wrap::None
            });
            buffer.set_size(label.wrap.then_some(label.width.max(1.0)), None);
            let base = Attrs::new().family(Family::SansSerif);
            let spans = label.spans.iter().map(|span| {
                let family = match (span.mono, mono) {
                    (false, _) => Family::SansSerif,
                    (true, Some(name)) => Family::Name(name),
                    (true, None) => Family::Monospace,
                };
                let [r, g, b] = span.color;
                let mut attrs = Attrs::new().family(family).color(Color::rgb(r, g, b));
                if span.bold {
                    attrs = attrs.weight(Weight::BOLD);
                }
                (span.text.as_str(), attrs)
            });
            buffer.set_rich_text(spans, &base, Shaping::Advanced, None);
            buffer.shape_until_scroll(fonts, false);
            let size = buffer
                .layout_runs()
                .fold((0.0_f32, 0.0_f32), |(w, h), run| {
                    let line = if run.line_w.is_finite() {
                        run.line_w
                    } else {
                        0.0
                    };
                    (w.max(line), h.max(run.line_top + run.line_height))
                });
            Shaped {
                buffer,
                size,
                used: true,
            }
        });
        shaped.used = true;
        shaped.size
    }

    // Where to cut an unwrapped label so that it and an ellipsis fit in `room`.
    pub(crate) fn cut(&self, label: &Label, room: f32) -> Option<usize> {
        let shaped = self.0.get(&key(label))?;
        if shaped.size.0 <= room {
            return None;
        }
        let run = shaped.buffer.layout_runs().next()?;
        Some(
            run.glyphs
                .iter()
                .take_while(|g| g.x + g.w <= room)
                .last()
                .map_or(0, |g| g.end),
        )
    }

    // Position of a byte of the text, relative to the label.
    pub(crate) fn caret(&self, label: &Label, at: usize) -> (f32, f32) {
        let text = plain(label);
        let before = &text[..at.min(text.len())];
        let line = before.matches('\n').count();
        let offset = before.len() - before.rfind('\n').map_or(0, |i| i + 1);
        let mut found = (0.0, 0.0);
        let Some(shaped) = self.0.get(&key(label)) else {
            return found;
        };
        for run in shaped.buffer.layout_runs().filter(|r| r.line_i == line) {
            let end = run.glyphs.last().map_or(0.0, |g| g.x + g.w);
            if let Some(glyph) = run.glyphs.iter().find(|g| g.start >= offset) {
                return (glyph.x, run.line_top);
            }
            found = (end, run.line_top);
        }
        found
    }

    pub(crate) fn offset_at(&self, label: &Label, x: f32, y: f32) -> usize {
        let text = plain(label);
        let Some(shaped) = self.0.get(&key(label)) else {
            return text.len();
        };
        let mut best = 0;
        for run in shaped.buffer.layout_runs() {
            let base = text
                .split_inclusive('\n')
                .take(run.line_i)
                .map(str::len)
                .sum::<usize>();
            let hit = run.glyphs.iter().find(|g| x < g.x + g.w / 2.0);
            best = match hit {
                Some(glyph) => base + glyph.start,
                None => base + run.glyphs.last().map_or(0, |g| g.end),
            };
            if y < run.line_top + run.line_height {
                break;
            }
        }
        best
    }

    pub(crate) fn area<'a>(
        &'a self,
        label: &Label,
        width: u32,
        height: u32,
    ) -> Option<TextArea<'a>> {
        let shaped = self.0.get(&key(label))?;
        let [x, y, w, h] = label.clip;
        Some(TextArea {
            buffer: &shaped.buffer,
            left: label.x,
            top: label.y,
            scale: 1.0,
            bounds: TextBounds {
                left: x.max(0.0) as i32,
                top: y.max(0.0) as i32,
                right: ((x + w).ceil() as i32).min(width as i32),
                bottom: ((y + h).ceil() as i32).min(height as i32),
            },
            default_color: Color::rgb(255, 255, 255),
            custom_glyphs: &[],
        })
    }

    pub(crate) fn trim(&mut self) {
        if self.0.len() > MAX_KEPT {
            self.0.retain(|_, shaped| shaped.used);
        }
        for shaped in self.0.values_mut() {
            shaped.used = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str, width: f32, wrap: bool) -> Label {
        Label {
            x: 0.0,
            y: 0.0,
            width,
            size: 14.0,
            wrap,
            spans: vec![Span {
                text: text.into(),
                color: [255; 3],
                bold: false,
                mono: false,
            }],
            clip: [0.0, 0.0, 1000.0, 1000.0],
            height: 0.0,
        }
    }

    #[test]
    fn labels_wrap_measure_and_cut() {
        let (mut fonts, _) = crate::fonts::font_system(None);
        let mut labels = Labels::default();
        let text = "approve the plan before the agent writes any code";
        let line = label(text, 100.0, false);
        let (width, height) = labels.shape(&mut fonts, None, &line);
        assert!(width > 100.0 && height > 14.0, "{width} {height}");
        let (wrapped, tall) = labels.shape(&mut fonts, None, &label(text, 100.0, true));
        assert!(wrapped <= 100.0 && tall >= 2.0 * height, "{wrapped} {tall}");
        let cut = labels.cut(&line, 100.0).unwrap();
        assert!(cut > 0 && cut < text.len(), "{cut}");
        assert_eq!(labels.cut(&line, width + 1.0), None);
        assert!(labels.area(&line, 800, 600).is_some());

        let lines = label("one\n\nthree ", 300.0, true);
        labels.shape(&mut fonts, None, &lines);
        let at = |offset| labels.caret(&lines, offset);
        assert_eq!(at(0), (0.0, 0.0));
        assert!(at(3).0 > at(1).0 && at(3).1 == 0.0);
        assert!(at(4).0 == 0.0 && at(4).1 > 0.0);
        assert!(at(5).1 > at(4).1 && at(10).0 > at(5).0);
        for offset in [0, 2, 3, 4, 5, 7, 10] {
            let (x, y) = at(offset);
            assert_eq!(labels.offset_at(&lines, x, y + 1.0), offset);
        }
        labels.trim();
        assert_eq!(labels.0.len(), 3);
    }
}
