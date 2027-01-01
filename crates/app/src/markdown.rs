use render::Span;

use crate::canvas::{ACCENT, MUTED, TEXT};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Block {
    pub spans: Vec<Span>,
    pub scale: f32,
    pub indent: f32,
    pub gap: f32,
}

fn span(text: &str, color: [u8; 3], bold: bool, mono: bool) -> Span {
    Span {
        text: text.to_owned(),
        color,
        bold,
        mono,
    }
}

fn inline(text: &str, color: [u8; 3], bold: bool) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut rest = text;
    let mut strong = bold;
    let mut plain = String::new();
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("**")
            && (strong != bold || after.contains("**"))
        {
            if !plain.is_empty() {
                spans.push(span(&std::mem::take(&mut plain), color, strong, false));
            }
            strong = !strong;
            rest = after;
            continue;
        }
        if c == '`'
            && let Some(end) = rest[1..].find('`').filter(|end| *end > 0)
        {
            if !plain.is_empty() {
                spans.push(span(&std::mem::take(&mut plain), color, strong, false));
            }
            spans.push(span(&rest[1..1 + end], ACCENT, strong, true));
            rest = &rest[end + 2..];
            continue;
        }
        if let Some((text, after)) = link(rest) {
            if !plain.is_empty() {
                spans.push(span(&std::mem::take(&mut plain), color, strong, false));
            }
            spans.push(span(&text.replace('`', ""), ACCENT, strong, false));
            rest = after;
            continue;
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if !plain.is_empty() {
        spans.push(span(&plain, color, strong, false));
    }
    spans
}

// The text of `[text](target)` and what follows it.
fn link(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.strip_prefix('[')?.split_once("](")?;
    let (_, after) = rest.split_once(')')?;
    (!name.is_empty() && !name.contains(['[', ']'])).then_some((name, after))
}

fn table(rows: &[&str]) -> Vec<String> {
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.trim().trim_matches('|').split('|'))
        .map(|row| {
            row.map(|cell| cell.trim().replace(['`', '*'], ""))
                .collect()
        })
        .filter(|row: &Vec<String>| !row.iter().all(|c| c.chars().all(|c| "-: ".contains(c))))
        .collect();
    let columns = cells.iter().map(Vec::len).max().unwrap_or(0);
    let width = |column: usize| {
        let widths = cells.iter().filter_map(|row| row.get(column));
        widths.map(|cell| cell.chars().count()).max().unwrap_or(0)
    };
    let widths: Vec<usize> = (0..columns).map(width).collect();
    cells
        .iter()
        .map(|row| {
            let padded = row
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"));
            padded.collect::<Vec<_>>().join("   ").trim_end().to_owned()
        })
        .collect()
}

fn list_item(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m)) {
        return Some(("•".into(), rest));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let rest = line[digits..].strip_prefix(". ")?;
    (digits > 0).then(|| (format!("{}.", &line[..digits]), rest))
}

fn checkbox(item: &str) -> Option<(String, &str)> {
    let open = item.strip_prefix("[ ] ").map(|rest| ("○", rest));
    let marked = || item.strip_prefix("[x] ").or(item.strip_prefix("[X] "));
    let (marker, rest) = open.or_else(|| marked().map(|rest| ("✓", rest)))?;
    Some((marker.into(), rest))
}

pub(crate) fn parse(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut fence = false;
    let mut joins = false;
    let mut rows: Vec<&str> = Vec::new();
    for raw in text.lines().chain([""]) {
        let line = raw.trim_end();
        let body = line.trim_start();
        if body.starts_with("```") {
            fence = !fence;
            joins = false;
            continue;
        }
        if !fence && body.starts_with('|') {
            rows.push(body);
            continue;
        }
        for row in table(&std::mem::take(&mut rows)) {
            blocks.push(Block {
                spans: vec![span(&row, MUTED, false, true)],
                scale: 0.93,
                indent: 1.0,
                gap: 0.0,
            });
        }
        let depth = (line.len() - body.len()) as f32 / 2.0;
        if fence {
            let shown = if line.is_empty() { " " } else { line };
            blocks.push(Block {
                spans: vec![span(shown, MUTED, false, true)],
                scale: 0.93,
                indent: 1.0,
                gap: 0.0,
            });
            joins = false;
            continue;
        }
        if body.is_empty() {
            joins = false;
            continue;
        }
        let level = body.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&level)
            && let Some(title) = body[level..].strip_prefix(' ')
        {
            blocks.push(Block {
                spans: inline(title, TEXT, true),
                scale: [1.35, 1.2, 1.08][level.min(3) - 1],
                indent: 0.0,
                gap: 0.9,
            });
            joins = false;
            continue;
        }
        if let Some(quote) = body.strip_prefix('>') {
            blocks.push(Block {
                spans: inline(quote.trim_start(), MUTED, false),
                scale: 1.0,
                indent: 1.0,
                gap: 0.25,
            });
            joins = false;
            continue;
        }
        if let Some((marker, rest)) = list_item(body) {
            let (marker, rest) = checkbox(rest).unwrap_or((marker, rest));
            let mut spans = vec![span(&format!("{marker}  "), MUTED, false, false)];
            spans.extend(inline(rest, TEXT, false));
            blocks.push(Block {
                spans,
                scale: 1.0,
                indent: 0.6 + depth,
                gap: 0.25,
            });
            joins = true;
            continue;
        }
        if joins && let Some(last) = blocks.last_mut() {
            last.spans.push(span(" ", TEXT, false, false));
            last.spans.extend(inline(body, TEXT, false));
            continue;
        }
        blocks.push(Block {
            spans: inline(body, TEXT, false),
            scale: 1.0,
            indent: 0.0,
            gap: 0.6,
        });
        joins = true;
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(block: &Block) -> String {
        block.spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn markdown_becomes_styled_blocks() {
        let blocks = parse(
            "## Plan\n\nFirst **bold** and `code`\ngoes on.\n\n- one\n  - two `x`\n1. three\n\n```\nlet a = 1;\n```\n| a | `bc` |\n|---|---|\n| long | d |\n\nSee [the docs](x.md).",
        );
        let texts: Vec<String> = blocks.iter().map(text).collect();
        assert_eq!(
            texts,
            [
                "Plan",
                "First bold and code goes on.",
                "•  one",
                "•  two x",
                "1.  three",
                "let a = 1;",
                "a      bc",
                "long   d",
                "See the docs."
            ]
        );
        assert!(blocks[0].spans[0].bold && blocks[0].scale > 1.0);
        assert!(blocks[1].spans[1].bold && !blocks[1].spans[2].bold);
        assert!(blocks[1].spans[3].mono);
        assert!(blocks[3].indent > blocks[2].indent);
        assert!(blocks[5].spans[0].mono);
    }

    #[test]
    fn quotes_and_tasks_have_their_own_look() {
        let blocks = parse("> asked\n> twice\n- [ ] T001 test\n- [x] T002 fix");
        let texts: Vec<String> = blocks.iter().map(text).collect();
        assert_eq!(texts, ["asked", "twice", "○  T001 test", "✓  T002 fix"]);
        assert_eq!(blocks[0].spans[0].color, MUTED);
    }

    #[test]
    fn unclosed_marks_stay_as_text() {
        for odd in ["a ** b", "2 `x", "``", "ñ** é", "#tag", "3.5 cm"] {
            assert_eq!(text(&parse(odd)[0]), odd);
        }
    }
}
