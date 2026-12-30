use std::time::{Duration, Instant};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};

const MAX_OSC: usize = 4096;
const MAX_BLOCKS: usize = 1000;
// Unused by alacritty: marks a cell so its row can be found after scrolling or reflow.
const PROBE: Flags = Flags::from_bits_retain(0x8000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mark {
    Prompt,
    Input,
    Output,
    Done(Option<i32>),
    Cwd(String),
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
    Skip,
    SkipEsc,
}

#[derive(Default)]
pub(crate) struct Scanner {
    state: State,
    payload: Vec<u8>,
}

impl Scanner {
    pub fn scan(&mut self, bytes: &[u8]) -> Vec<(usize, Mark)> {
        let mut marks = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            self.state = match (std::mem::take(&mut self.state), b) {
                (State::Ground, 0x1b) => State::Esc,
                (State::Ground, _) => State::Ground,
                (State::Esc, b']') => {
                    self.payload.clear();
                    State::Osc
                }
                (State::Esc, 0x1b) => State::Esc,
                (State::Esc, _) => State::Ground,
                (State::Osc | State::OscEsc, 0x07) | (State::OscEsc, b'\\') => {
                    if let Some(mark) = parse(&self.payload) {
                        marks.push((i + 1, mark));
                    }
                    State::Ground
                }
                (State::Osc, 0x1b) => State::OscEsc,
                (State::OscEsc, 0x1b) => State::Esc,
                (State::OscEsc, _) => State::Ground,
                (State::Osc, b) if self.payload.len() < MAX_OSC => {
                    self.payload.push(b);
                    State::Osc
                }
                (State::Skip | State::SkipEsc, 0x07) => State::Ground,
                (State::Skip, 0x1b) => State::SkipEsc,
                (State::SkipEsc, b'\\') => State::Ground,
                (State::Osc | State::Skip | State::SkipEsc, _) => State::Skip,
            };
        }
        marks
    }
}

fn parse(payload: &[u8]) -> Option<Mark> {
    let text = std::str::from_utf8(payload).ok()?;
    if let Some(rest) = text.strip_prefix("133;") {
        let mut parts = rest.split(';');
        return match parts.next()? {
            "A" => Some(Mark::Prompt),
            "B" => Some(Mark::Input),
            "C" => Some(Mark::Output),
            "D" => Some(Mark::Done(parts.next().and_then(|c| c.trim().parse().ok()))),
            _ => None,
        };
    }
    let url = text.strip_prefix("7;")?;
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let path = percent_decode(path)?;
    let bytes = path.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    Some(Mark::Cwd(if drive { path[1..].to_owned() } else { path }))
}

fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    y: i64,
    col: usize,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub id: u64,
    pub command: String,
    pub exit: Option<i32>,
    pub cwd: Option<String>,
    pub duration: Option<Duration>,
    started: Option<Instant>,
    prompt: Pos,
    input: Option<Pos>,
    output: Option<Pos>,
    end: Option<Pos>,
}

impl Block {
    pub fn finished(&self) -> bool {
        self.end.is_some()
    }

    pub fn failed(&self) -> bool {
        self.exit.is_some_and(|code| code != 0)
    }

    fn positions_mut(&mut self) -> impl Iterator<Item = &mut Pos> {
        std::iter::once(&mut self.prompt)
            .chain(self.input.as_mut())
            .chain(self.output.as_mut())
            .chain(self.end.as_mut())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockSpan {
    pub id: u64,
    pub first: isize,
    pub last: isize,
    pub failed: bool,
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockPart {
    Command,
    Output,
}

#[derive(Default)]
pub(crate) struct Blocks {
    finished: Vec<Block>,
    current: Option<Block>,
    cwd: Option<String>,
    next_id: u64,
    scrolled: i64,
    probe: bool,
    base_history: usize,
    watched: bool,
}

fn alt<T: EventListener>(term: &Term<T>) -> bool {
    term.mode().contains(TermMode::ALT_SCREEN)
}

impl Blocks {
    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    pub fn all(&self) -> impl Iterator<Item = &Block> {
        self.finished.iter().chain(self.current.iter())
    }

    fn active(&self) -> bool {
        self.watched || !self.finished.is_empty() || self.current.is_some()
    }

    pub fn scrolled(&self) -> i64 {
        self.scrolled
    }

    pub fn watch<T: EventListener>(&mut self, watched: bool, term: &mut Term<T>) {
        let armed = self.active();
        self.watched = watched;
        if !alt(term) && armed != self.active() {
            self.clear_probe(term);
            self.arm(term);
        }
    }

    fn here<T: EventListener>(&self, term: &Term<T>) -> Pos {
        let cursor = term.grid().cursor.point;
        Pos {
            y: self.scrolled + i64::from(cursor.line.0),
            col: cursor.column.0,
        }
    }

    pub fn mark<T: EventListener>(&mut self, mark: Mark, term: &mut Term<T>) {
        if alt(term) {
            return;
        }
        let armed = self.active();
        let here = self.here(term);
        match mark {
            Mark::Cwd(path) => self.cwd = Some(path),
            Mark::Prompt => {
                self.close(None, here);
                self.next_id += 1;
                self.current = Some(Block {
                    id: self.next_id,
                    command: String::new(),
                    exit: None,
                    cwd: self.cwd.clone(),
                    duration: None,
                    started: None,
                    prompt: here,
                    input: None,
                    output: None,
                    end: None,
                });
                if !armed {
                    self.arm(term);
                }
            }
            Mark::Input => {
                if let Some(block) = &mut self.current {
                    block.input = Some(here);
                }
            }
            Mark::Output => {
                let scrolled = self.scrolled;
                if let Some(block) = &mut self.current
                    && block.output.is_none()
                {
                    let from = block.input.unwrap_or(block.prompt);
                    block.command = text(term, scrolled, from, here).trim().to_owned();
                    block.output = Some(here);
                    block.started = Some(Instant::now());
                }
            }
            Mark::Done(exit) => self.close(exit, here),
        }
    }

    fn close(&mut self, exit: Option<i32>, here: Pos) {
        let Some(mut block) = self.current.take() else {
            return;
        };
        if block.output.is_none() || block.command.is_empty() {
            return;
        }
        block.exit = exit;
        block.end = Some(here);
        block.duration = block.started.map(|s| s.elapsed());
        self.finished.push(block);
        if self.finished.len() > MAX_BLOCKS {
            self.finished.remove(0);
        }
    }

    fn arm<T: EventListener>(&mut self, term: &mut Term<T>) {
        let grid = term.grid_mut();
        let history = grid.history_size();
        self.base_history = history;
        self.probe = self.active() && history > 0;
        if self.probe {
            grid[Point::new(Line(-1), Column(0))].flags.insert(PROBE);
        }
    }

    pub fn track<T: EventListener>(&mut self, term: &mut Term<T>) {
        if !self.active() || alt(term) {
            return;
        }
        let grid = term.grid_mut();
        let history = grid.history_size();
        if self.probe {
            let found = (1..=history as i32)
                .find(|&k| grid[Point::new(Line(-k), Column(0))].flags.contains(PROBE));
            match found {
                Some(k) => {
                    grid[Point::new(Line(-k), Column(0))].flags.remove(PROBE);
                    self.scrolled += i64::from(k - 1);
                }
                None => {
                    self.forget();
                    self.scrolled += history as i64 + 1;
                    self.arm(term);
                    return;
                }
            }
        } else {
            self.scrolled += history.saturating_sub(self.base_history) as i64;
        }
        self.arm(term);
    }

    fn forget(&mut self) {
        self.finished.clear();
        self.current = None;
        self.probe = false;
    }

    fn line<T: EventListener>(&self, term: &Term<T>, pos: Pos) -> Option<Line> {
        let line = pos.y - self.scrolled;
        let top = -(term.grid().history_size() as i64);
        let bottom = term.screen_lines() as i64 - 1;
        (top..=bottom).contains(&line).then_some(Line(line as i32))
    }

    pub fn resize<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        resize: impl FnOnce(&mut Term<T>),
    ) {
        if !self.active() || alt(term) {
            resize(term);
            return;
        }
        self.clear_probe(term);
        let mut rows: Vec<i64> = self
            .all()
            .flat_map(|b| [Some(b.prompt), b.input, b.output, b.end])
            .flatten()
            .map(|p| p.y)
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows.retain(|&y| self.line(term, Pos { y, col: 0 }).is_some());
        for &y in &rows {
            let line = Line((y - self.scrolled) as i32);
            term.grid_mut()[Point::new(line, Column(0))]
                .flags
                .insert(PROBE);
        }
        resize(term);
        let found = take_probes(term);
        if found.len() != rows.len() {
            self.forget();
            self.arm(term);
            return;
        }
        let scrolled = self.scrolled;
        let moved: Vec<(i64, i64)> = rows
            .into_iter()
            .zip(found)
            .map(|(old, line)| (old, scrolled + i64::from(line.0)))
            .collect();
        let above = scrolled - term.grid().history_size() as i64 - 1;
        for block in self.finished.iter_mut().chain(self.current.as_mut()) {
            for pos in block.positions_mut() {
                pos.y = moved
                    .iter()
                    .find(|(old, _)| *old == pos.y)
                    .map_or(above, |(_, new)| *new);
            }
        }
        self.arm(term);
    }

    fn clear_probe<T: EventListener>(&mut self, term: &mut Term<T>) {
        if self.probe {
            let history = term.grid().history_size() as i32;
            for k in 1..=history {
                let cell = &mut term.grid_mut()[Point::new(Line(-k), Column(0))];
                if cell.flags.contains(PROBE) {
                    cell.flags.remove(PROBE);
                    break;
                }
            }
            self.probe = false;
        }
    }

    pub fn spans<T: EventListener>(&self, term: &Term<T>) -> Vec<BlockSpan> {
        if alt(term) {
            return Vec::new();
        }
        let offset = term.grid().display_offset() as isize;
        let rows = term.screen_lines() as isize;
        let view = |pos: Pos| (pos.y - self.scrolled) as isize + offset;
        self.all()
            .filter_map(|block| {
                let first = view(block.prompt);
                let last = match block.end {
                    Some(end) if end.col == 0 => view(end) - 1,
                    Some(end) => view(end),
                    None => {
                        let cursor = term.grid().cursor.point.line.0 as isize + offset;
                        cursor.max(first)
                    }
                };
                (last >= 0 && first < rows).then_some(BlockSpan {
                    id: block.id,
                    first,
                    last: last.max(first),
                    failed: block.failed(),
                    running: block.output.is_some() && block.end.is_none(),
                })
            })
            .collect()
    }

    pub fn text<T: EventListener>(
        &self,
        term: &Term<T>,
        id: u64,
        part: BlockPart,
    ) -> Option<String> {
        let block = self.all().find(|b| b.id == id)?;
        let (from, to) = match part {
            BlockPart::Command => return Some(block.command.clone()),
            BlockPart::Output => (block.output?, block.end.unwrap_or_else(|| self.here(term))),
        };
        self.line(term, from)?;
        Some(text(term, self.scrolled, from, to).trim_end().to_owned())
    }

    pub fn prompt_line<T: EventListener>(&self, term: &Term<T>, id: u64) -> Option<i32> {
        let block = self.all().find(|b| b.id == id)?;
        self.line(term, block.prompt).map(|l| l.0)
    }
}

fn take_probes<T: EventListener>(term: &mut Term<T>) -> Vec<Line> {
    let top = -(term.grid().history_size() as i32);
    let bottom = term.screen_lines() as i32;
    let cols = term.columns();
    let mut found = Vec::new();
    for line in top..bottom {
        for col in 0..cols {
            let cell = &mut term.grid_mut()[Point::new(Line(line), Column(col))];
            if cell.flags.contains(PROBE) {
                cell.flags.remove(PROBE);
                found.push(Line(line));
            }
        }
    }
    found
}

fn text<T: EventListener>(term: &Term<T>, scrolled: i64, from: Pos, to: Pos) -> String {
    let top = -(term.grid().history_size() as i64);
    let bottom = term.screen_lines() as i64 - 1;
    let start_line = (from.y - scrolled).clamp(top, bottom);
    let mut end_line = (to.y - scrolled).clamp(top, bottom);
    let mut end_col = to.col;
    if end_col == 0 {
        end_line -= 1;
        end_col = term.columns();
    }
    if end_line < start_line || (end_line == start_line && end_col <= from.col) {
        return String::new();
    }
    let start = Point::new(Line(start_line as i32), Column(from.col));
    let end = Point::new(Line(end_line as i32), Column(end_col.saturating_sub(1)));
    term.bounds_to_string(start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_all(chunks: &[&[u8]]) -> Vec<Mark> {
        let mut scanner = Scanner::default();
        chunks
            .iter()
            .flat_map(|c| scanner.scan(c))
            .map(|(_, m)| m)
            .collect()
    }

    #[test]
    fn marks_are_found_with_either_terminator_and_across_chunks() {
        let marks = scan_all(&[
            b"x\x1b]133;A\x07p\x1b]13",
            b"3;B\x1b\\ls\x1b]133;C\x07out\x1b]133;D;2\x07",
            b"\x1b]133;D\x07\x1b]0;title\x07\x1b]133;Z\x07",
        ]);
        assert_eq!(
            marks,
            [
                Mark::Prompt,
                Mark::Input,
                Mark::Output,
                Mark::Done(Some(2)),
                Mark::Done(None)
            ]
        );
    }

    #[test]
    fn offsets_point_after_each_terminator() {
        let mut scanner = Scanner::default();
        let bytes = b"ab\x1b]133;A\x07cd";
        assert_eq!(scanner.scan(bytes), [(10, Mark::Prompt)]);
    }

    #[test]
    fn oversized_sequences_are_skipped_whole() {
        let mut long = b"\x1b]133;".to_vec();
        long.extend(std::iter::repeat_n(b'x', MAX_OSC + 10));
        long.extend(b"\x07\x1b]133;A\x07");
        assert_eq!(scan_all(&[&long]), [Mark::Prompt]);
    }

    #[test]
    fn cwd_urls_are_decoded_for_unix_and_windows() {
        assert_eq!(
            scan_all(&[b"\x1b]7;file://host/home/me/my%20dir\x07"]),
            [Mark::Cwd("/home/me/my dir".into())]
        );
        assert_eq!(
            scan_all(&[b"\x1b]7;file://pc/C:/Users/me\x1b\\"]),
            [Mark::Cwd("C:/Users/me".into())]
        );
        assert_eq!(scan_all(&[b"\x1b]7;file://pc/%zz\x07"]), []);
    }
}
