use render::{Image, Label, Quad, Renderer, Span};

use crate::factory::{Hit, Spot};
use crate::layout::Area;

pub(crate) const TEXT: [u8; 3] = [0xe6, 0xe9, 0xef];
pub(crate) const MUTED: [u8; 3] = [0x8a, 0x93, 0xa3];
pub(crate) const SURFACE: [u8; 3] = [0x14, 0x19, 0x21];
pub(crate) const RAISED: [u8; 3] = [0x1d, 0x25, 0x30];
pub(crate) const BORDER: [u8; 3] = [0x26, 0x2e, 0x3a];
pub(crate) const ACCENT: [u8; 3] = [0x5c, 0xa7, 0xff];
pub(crate) const ACCENT_BG: [u8; 3] = [0x2f, 0x6f, 0xc4];
pub(crate) const GOOD: [u8; 3] = [0x98, 0xc3, 0x79];
pub(crate) const WARN: [u8; 3] = [0xe5, 0xb5, 0x67];
pub(crate) const ON_ACCENT: [u8; 3] = [0xfe, 0xfe, 0xfe];
pub(crate) const BAD: [u8; 3] = [0xe0, 0x6c, 0x75];

// The colors above belong to the default theme; other themes shift them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tones {
    background: [u8; 3],
    text: [u8; 3],
}

impl Tones {
    pub(crate) fn new(background: [u8; 3], text: [u8; 3]) -> Self {
        Self { background, text }
    }

    fn mix(self, part: f32) -> [u8; 3] {
        std::array::from_fn(|i| {
            let (from, to) = (f32::from(self.background[i]), f32::from(self.text[i]));
            (from + (to - from) * part).round() as u8
        })
    }

    fn light(self) -> bool {
        self.background.iter().map(|v| u32::from(*v)).sum::<u32>() > 3 * 128
    }

    pub(crate) fn of(self, color: [u8; 3]) -> [u8; 3] {
        match color {
            TEXT => self.mix(1.0),
            MUTED => self.mix(0.62),
            SURFACE => self.mix(0.05),
            RAISED => self.mix(0.1),
            BORDER => self.mix(0.14),
            ACCENT | GOOD | WARN | BAD if self.light() => color.map(|v| (f32::from(v) * 0.6) as u8),
            color => color,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Ink {
    pub color: [u8; 3],
    pub size: f32,
    pub bold: bool,
}

pub(crate) struct Canvas<'a> {
    pub renderer: &'a mut Renderer,
    pub quads: &'a mut Vec<Quad>,
    pub labels: &'a mut Vec<Label>,
    pub images: &'a mut Vec<Image>,
    pub spots: &'a mut Vec<Spot>,
    pub pointer: (f32, f32),
    pub focus: Option<usize>,
    pub clip: Area,
    pub unit: f32,
    pub body: f32,
    pub tones: Tones,
}

impl Canvas<'_> {
    pub(crate) fn ink(&self, color: [u8; 3], scale: f32, bold: bool) -> Ink {
        Ink {
            color,
            size: (self.body * scale).round(),
            bold,
        }
    }

    pub(crate) fn rect(&mut self, area: Area, color: [u8; 3], radius: f32) {
        let clip = self.clip;
        let top = area.y.max(clip.y);
        let bottom = (area.y + area.h).min(clip.y + clip.h);
        if bottom <= top || area.w <= 0.0 {
            return;
        }
        let whole = top == area.y && bottom == area.y + area.h;
        self.quads.push(Quad {
            x: area.x.round(),
            y: top.round(),
            w: area.w.round(),
            h: (bottom - top).round(),
            color: self.tones.of(color),
            radius: if whole { radius * self.unit } else { 0.0 },
        });
    }

    pub(crate) fn card(&mut self, area: Area, fill: [u8; 3], border: [u8; 3]) {
        self.rect(area, border, 8.0);
        let line = self.unit.max(1.0).round();
        let inner = Area {
            x: area.x + line,
            y: area.y + line,
            w: area.w - 2.0 * line,
            h: area.h - 2.0 * line,
        };
        self.rect(inner, fill, 7.0);
    }

    fn label(
        &self,
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        wrap: bool,
        mut spans: Vec<Span>,
    ) -> Label {
        for span in &mut spans {
            span.color = self.tones.of(span.color);
        }
        let clip = self.clip;
        Label {
            x: x.round(),
            y: y.round(),
            width,
            size,
            wrap,
            spans,
            clip: [clip.x, clip.y, clip.w, clip.h],
            height: 0.0,
        }
    }

    pub(crate) fn push(&mut self, mut label: Label, height: f32) {
        label.height = height;
        let clip = self.clip;
        if label.y + height > clip.y && label.y < clip.y + clip.h {
            self.labels.push(label);
        }
    }

    pub(crate) fn line(&mut self, x: f32, y: f32, width: f32, text: &str, ink: Ink) -> f32 {
        let spans = vec![Span {
            text: text.lines().next().unwrap_or_default().to_owned(),
            color: ink.color,
            bold: ink.bold,
            mono: false,
        }];
        let mut label = self.label(x, y, width, ink.size, false, spans);
        self.renderer.fit(&mut label);
        let (width, height) = self.renderer.measure(&label);
        self.push(label, height);
        width
    }

    pub(crate) fn text_width(&mut self, text: &str, ink: Ink) -> f32 {
        let spans = vec![Span {
            text: text.to_owned(),
            color: ink.color,
            bold: ink.bold,
            mono: false,
        }];
        let label = self.label(0.0, 0.0, 0.0, ink.size, false, spans);
        self.renderer.measure(&label).0
    }

    pub(crate) fn paragraph(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        spans: Vec<Span>,
    ) -> f32 {
        let label = self.label(x, y, width, size, true, spans);
        let (_, height) = self.renderer.measure(&label);
        self.push(label, height);
        height
    }

    pub(crate) fn line_height(&self, ink: Ink) -> f32 {
        (ink.size * 1.45).round()
    }

    // Registers a clickable area and tells whether it is hovered or focused.
    pub(crate) fn hit(&mut self, area: Area, hit: Hit) -> bool {
        let clip = self.clip;
        let top = area.y.max(clip.y);
        let bottom = (area.y + area.h).min(clip.y + clip.h);
        let index = self.spots.len();
        let visible = Area {
            y: top,
            h: (bottom - top).max(0.0),
            ..area
        };
        self.spots.push(Spot {
            visible,
            bounds: area,
            hit,
        });
        self.focus == Some(index) || visible.contains(self.pointer.0, self.pointer.1)
    }

    pub(crate) fn button(&mut self, x: f32, y: f32, text: &str, primary: bool, hit: Hit) -> f32 {
        let ink = self.ink(if primary { ON_ACCENT } else { TEXT }, 1.0, primary);
        let pad = 14.0 * self.unit;
        let area = Area {
            x,
            y,
            w: self.text_width(text, ink) + 2.0 * pad,
            h: self.button_height(),
        };
        let hot = self.hit(area, hit);
        let (fill, border) = match (primary, hot) {
            (true, false) => (ACCENT_BG, ACCENT_BG),
            (true, true) => (ACCENT_BG, ON_ACCENT),
            (false, false) => (SURFACE, BORDER),
            (false, true) => (RAISED, ACCENT),
        };
        self.card(area, fill, border);
        let top = y + (area.h - self.line_height(ink)) / 2.0;
        self.line(x + pad, top, area.w, text, ink);
        area.w
    }

    pub(crate) fn button_height(&self) -> f32 {
        (self.body * 1.45 + 14.0 * self.unit).round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_colors_follow_the_theme() {
        let dark = Tones::new([32, 37, 48], [216, 220, 227]);
        assert_eq!(dark.of(TEXT), [216, 220, 227]);
        assert_eq!(dark.of(SURFACE), [41, 46, 57]);
        assert_eq!(dark.of(ACCENT), ACCENT);
        let light = Tones::new([250; 3], [20; 3]);
        assert!(light.of(SURFACE)[0] < 250);
        assert!(light.of(ACCENT)[2] < ACCENT[2]);
        assert_eq!(light.of(ON_ACCENT), ON_ACCENT);
    }
}
