use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Flags, Hyperlink};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{Config, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{CursorShape, Processor, Rgb};

use crate::blocks::{Block, BlockPart, BlockSpan, Blocks, Scanner};
use crate::keys::InputModes;
use crate::mouse::MouseModes;
use crate::palette::{Palette, dim};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenCell {
    pub ch: char,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub spacer: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub cells: Vec<ScreenCell>,
    pub cursor: Option<(usize, usize)>,
    pub matches: Vec<MatchSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchSpan {
    pub row: usize,
    pub first: usize,
    pub last: usize,
    pub focused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    Simple,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridPos {
    pub col: usize,
    pub row: usize,
    pub right_half: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchStatus {
    pub current: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub uri: String,
    start: Point,
    end: Point,
}

impl Link {
    fn contains(&self, point: Point) -> bool {
        self.start <= point && point <= self.end
    }
}

pub const LINK_SCHEMES: [&str; 4] = ["https://", "http://", "file://", "mailto:"];
const URL_PATTERN: &str = r#"(?:https?://|file://|mailto:)[^\s<>"'`{}|\\\^\x00-\x1f\x7f]+"#;
const MAX_LINK_CELLS: usize = 4096;

struct Search {
    regex: RegexSearch,
    focused: Option<Match>,
    ordinal: usize,
    scrolled: i64,
    stale: bool,
}

#[derive(Default)]
struct Outbox {
    replies: Vec<u8>,
    title: Option<String>,
}

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Outbox>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let Ok(mut outbox) = self.0.lock() else {
            return;
        };
        match event {
            Event::PtyWrite(text) => outbox.replies.extend(text.into_bytes()),
            Event::Title(title) => outbox.title = Some(title),
            _ => {}
        }
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Emulator {
    term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    palette: Palette,
    search: Option<Search>,
    visible_matches: Vec<Match>,
    url_regex: Option<RegexSearch>,
    hovered_link: Option<Link>,
    scanner: Scanner,
    blocks: Blocks,
}

impl Emulator {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_history(cols, rows, Config::default().scrolling_history)
    }

    fn with_history(cols: usize, rows: usize, history: usize) -> Self {
        let listener = Listener::default();
        let size = Size {
            cols: cols.max(1),
            rows: rows.max(1),
        };
        let config = Config {
            scrolling_history: history,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, listener.clone()),
            parser: Processor::new(),
            listener,
            palette: Palette::default(),
            search: None,
            visible_matches: Vec::new(),
            url_regex: None,
            hovered_link: None,
            scanner: Scanner::default(),
            blocks: Blocks::default(),
        }
    }

    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = palette;
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let mut start = 0;
        for (end, mark) in self.scanner.scan(bytes) {
            self.advance(&bytes[start..end]);
            self.blocks.mark(mark, &mut self.term);
            start = end;
        }
        self.advance(&bytes[start..]);
        if let Some(search) = &mut self.search {
            search.stale = true;
        }
    }

    fn advance(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.parser.advance(&mut self.term, bytes);
            self.blocks.track(&mut self.term);
        }
    }

    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.blocks.all()
    }

    pub fn block_spans(&self) -> Vec<BlockSpan> {
        self.blocks.spans(&self.term)
    }

    pub fn block_text(&self, id: u64, part: BlockPart) -> Option<String> {
        self.blocks.text(&self.term, id, part)
    }

    pub fn cwd(&self) -> Option<&str> {
        self.blocks.cwd()
    }

    pub fn scroll_to_block(&mut self, id: u64) -> bool {
        let Some(line) = self.blocks.prompt_line(&self.term, id) else {
            return false;
        };
        let offset = self.display_offset() as i32;
        self.term.scroll_display(Scroll::Delta(-line - offset));
        true
    }

    pub fn take_replies(&mut self) -> Vec<u8> {
        self.listener
            .0
            .lock()
            .map(|mut o| std::mem::take(&mut o.replies))
            .unwrap_or_default()
    }

    pub fn take_title(&mut self) -> Option<String> {
        self.listener.0.lock().ok().and_then(|mut o| o.title.take())
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let size = Size {
            cols: cols.max(1),
            rows: rows.max(1),
        };
        self.blocks.resize(&mut self.term, |term| term.resize(size));
        if let Some(search) = &mut self.search {
            search.focused = None;
            search.stale = true;
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.term.columns(), self.term.screen_lines())
    }

    pub fn input_modes(&self) -> InputModes {
        let mode = self.term.mode();
        InputModes {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
        }
    }

    pub fn mouse_modes(&self) -> MouseModes {
        let mode = self.term.mode();
        MouseModes {
            click: mode.contains(TermMode::MOUSE_REPORT_CLICK),
            drag: mode.contains(TermMode::MOUSE_DRAG),
            motion: mode.contains(TermMode::MOUSE_MOTION),
            sgr: mode.contains(TermMode::SGR_MOUSE),
            utf8: mode.contains(TermMode::UTF8_MOUSE),
        }
    }

    pub fn wheel_as_arrows(&self) -> bool {
        self.term
            .mode()
            .contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
    }

    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn start_selection(&mut self, kind: SelectionKind, pos: GridPos) {
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
        };
        let (point, side) = self.grid_point(pos);
        self.term.selection = Some(Selection::new(ty, point, side));
    }

    pub fn extend_selection(&mut self, pos: GridPos) {
        let (point, side) = self.grid_point(pos);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn has_selection(&self) -> bool {
        self.term.selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn search(&mut self, query: &str) -> SearchStatus {
        self.clear_search();
        if query.is_empty() {
            return SearchStatus::default();
        }
        let Ok(regex) = RegexSearch::new(&escape(query)) else {
            return SearchStatus::default();
        };
        self.search = Some(Search {
            regex,
            focused: None,
            ordinal: 0,
            scrolled: self.blocks.scrolled(),
            stale: false,
        });
        self.blocks.watch(true, &mut self.term);
        let bottom = Line(self.term.screen_lines() as i32 - 1 - self.display_offset() as i32);
        self.focus_match(Point::new(bottom, self.term.last_column()), Direction::Left)
    }

    pub fn search_stale(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.stale)
    }

    pub fn refresh_search(&mut self) -> SearchStatus {
        self.follow_focus();
        let Some(search) = &mut self.search else {
            return SearchStatus::default();
        };
        search.stale = false;
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        let found: Vec<Match> =
            RegexIter::new(start, end, Direction::Right, &self.term, &mut search.regex).collect();
        let same = |m: &Match| search.focused.as_ref() == Some(m);
        let current = match found.iter().position(same) {
            Some(index) => index + 1,
            None if search.ordinal == 0 => found.len(),
            None => search.ordinal.min(found.len()),
        };
        search.ordinal = current;
        search.focused = current.checked_sub(1).map(|index| found[index].clone());
        SearchStatus {
            current,
            total: found.len(),
        }
    }

    fn follow_focus(&mut self) {
        let scrolled = self.blocks.scrolled();
        let top = self.term.topmost_line();
        let Some(search) = &mut self.search else {
            return;
        };
        let moved = (scrolled - std::mem::replace(&mut search.scrolled, scrolled)) as i32;
        if moved == 0 {
            return;
        }
        search.focused = search.focused.take().and_then(|m| {
            let (mut start, mut end) = m.into_inner();
            start.line -= moved;
            end.line -= moved;
            (start.line >= top).then_some(start..=end)
        });
    }

    pub fn search_step(&mut self, older: bool) -> SearchStatus {
        if self.search_stale() {
            self.refresh_search();
        }
        let Some(focused) = self.search.as_ref().and_then(|s| s.focused.clone()) else {
            return self.search_status();
        };
        if older {
            let origin = focused.start().sub(&self.term, Boundary::None, 1);
            self.focus_match(origin, Direction::Left)
        } else {
            let origin = focused.end().add(&self.term, Boundary::None, 1);
            self.focus_match(origin, Direction::Right)
        }
    }

    pub fn clear_search(&mut self) {
        self.search = None;
        self.visible_matches.clear();
        self.blocks.watch(false, &mut self.term);
    }

    fn focus_match(&mut self, origin: Point, direction: Direction) -> SearchStatus {
        let Some(search) = &mut self.search else {
            return SearchStatus::default();
        };
        let side = match direction {
            Direction::Right => Side::Left,
            Direction::Left => Side::Right,
        };
        search.focused = self
            .term
            .search_next(&mut search.regex, origin, direction, side, None);
        if let Some(start) = search.focused.as_ref().map(|m| *m.start()) {
            self.term.scroll_to_point(start);
        }
        self.search_status()
    }

    fn search_status(&mut self) -> SearchStatus {
        let Some(search) = &mut self.search else {
            return SearchStatus::default();
        };
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        let mut status = SearchStatus::default();
        for m in RegexIter::new(start, end, Direction::Right, &self.term, &mut search.regex) {
            status.total += 1;
            if search.focused.as_ref() == Some(&m) {
                status.current = status.total;
            }
        }
        search.ordinal = status.current;
        status
    }

    fn collect_visible_matches(&mut self) {
        self.visible_matches.clear();
        let Some(search) = &mut self.search else {
            return;
        };
        let offset = self.term.grid().display_offset() as i32;
        let rows = self.term.screen_lines() as i32;
        // Catches matches that wrap into the view.
        let top = Line((-offset - 2).max(self.term.topmost_line().0));
        let start = Point::new(top, Column(0));
        let end = Point::new(Line(rows - 1 - offset), self.term.last_column());
        self.visible_matches.extend(RegexIter::new(
            start,
            end,
            Direction::Right,
            &self.term,
            &mut search.regex,
        ));
    }

    pub fn link_at(&mut self, pos: GridPos) -> Option<Link> {
        let (point, _) = self.grid_point(pos);
        if let Some(link) = self.term.grid()[point].hyperlink() {
            return allowed(link.uri()).then(|| self.hyperlink_extent(point, &link));
        }
        let start = self.term.line_search_left(point);
        let end = self.term.line_search_right(point);
        let regex = match &mut self.url_regex {
            Some(regex) => regex,
            empty => empty.insert(RegexSearch::new(URL_PATTERN).ok()?),
        };
        let found = RegexIter::new(start, end, Direction::Right, &self.term, regex)
            .find(|m| m.contains(&point))?;
        let (start, mut end) = found.into_inner();
        let mut uri = self.term.bounds_to_string(start, end);
        let kept = trim_url(&uri).len();
        for _ in uri[kept..].chars() {
            end = end.sub(&self.term, Boundary::Grid, 1);
        }
        uri.truncate(kept);
        let link = Link { uri, start, end };
        (allowed(&link.uri) && link.contains(point)).then_some(link)
    }

    fn hyperlink_extent(&self, point: Point, link: &Hyperlink) -> Link {
        let grid = self.term.grid();
        let same = |p: Point| grid[p].hyperlink().as_ref() == Some(link);
        let (mut start, mut end) = (point, point);
        for _ in 0..MAX_LINK_CELLS {
            let prev = start.sub(&self.term, Boundary::Grid, 1);
            if prev == start || !same(prev) {
                break;
            }
            start = prev;
        }
        for _ in 0..MAX_LINK_CELLS {
            let next = end.add(&self.term, Boundary::Grid, 1);
            if next == end || !same(next) {
                break;
            }
            end = next;
        }
        Link {
            uri: link.uri().to_owned(),
            start,
            end,
        }
    }

    pub fn set_hovered_link(&mut self, link: Option<Link>) -> bool {
        if self.hovered_link == link {
            return false;
        }
        self.hovered_link = link;
        true
    }

    fn grid_point(&self, pos: GridPos) -> (Point, Side) {
        let row = pos.row.min(self.term.screen_lines().saturating_sub(1));
        let col = pos.col.min(self.term.columns().saturating_sub(1));
        let point = viewport_to_point(self.display_offset(), Point::new(row, Column(col)));
        let side = if pos.right_half {
            Side::Right
        } else {
            Side::Left
        };
        (point, side)
    }

    pub fn screen(&mut self) -> Screen {
        let mut screen = Screen::default();
        self.screen_into(&mut screen, true);
        screen
    }

    pub fn screen_into(&mut self, screen: &mut Screen, show_cursor: bool) {
        self.follow_focus();
        self.collect_visible_matches();
        let focused = self.search.as_ref().and_then(|s| s.focused.clone());
        let content = self.term.renderable_content();
        let cols = self.term.columns();
        let rows = self.term.screen_lines();
        let colors = content.colors;
        let selection = content.selection;
        let background = self.palette.background;
        let blank = ScreenCell {
            ch: ' ',
            fg: to_array(self.palette.foreground),
            bg: to_array(background),
            bold: false,
            italic: false,
            underline: false,
            spacer: false,
        };
        screen.cols = cols;
        screen.rows = rows;
        screen.background = to_array(background);
        screen.foreground = to_array(self.palette.foreground);
        screen.cursor = None;
        screen.matches.clear();
        let cells = &mut screen.cells;
        cells.clear();
        cells.resize(cols * rows, blank);
        let offset = content.display_offset as i32;
        for m in &self.visible_matches {
            for line in m.start().line.0..=m.end().line.0 {
                let row = line + offset;
                if row < 0 || row as usize >= rows {
                    continue;
                }
                let starts = line == m.start().line.0;
                let ends = line == m.end().line.0;
                screen.matches.push(MatchSpan {
                    row: row as usize,
                    first: if starts { m.start().column.0 } else { 0 },
                    last: if ends { m.end().column.0 } else { cols - 1 },
                    focused: focused.as_ref() == Some(m),
                });
            }
        }

        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            let col = indexed.point.column.0;
            if row < 0 || row as usize >= rows || col >= cols {
                continue;
            }
            let cell = &indexed.cell;
            let flags = cell.flags;
            let mut fg = self.palette.resolve(cell.fg, colors);
            let mut bg = self.palette.resolve(cell.bg, colors);
            if flags.contains(Flags::DIM) {
                fg = dim(fg);
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if selection.is_some_and(|s| s.contains(indexed.point)) {
                bg = self.palette.selection;
            }
            if focused.as_ref().is_some_and(|m| m.contains(&indexed.point)) {
                fg = self.palette.background;
                bg = self.palette.search_focus;
            } else if self
                .visible_matches
                .iter()
                .any(|m| m.contains(&indexed.point))
            {
                bg = self.palette.search_match;
            }
            cells[row as usize * cols + col] = ScreenCell {
                ch: cell.c,
                fg: to_array(fg),
                bg: to_array(bg),
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underline: flags.contains(Flags::UNDERLINE)
                    || self
                        .hovered_link
                        .as_ref()
                        .is_some_and(|l| l.contains(indexed.point)),
                spacer: flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER),
            };
        }

        let cursor = content.cursor;
        let cursor_row = cursor.point.line.0 + offset;
        let cursor_col = cursor.point.column.0;
        let in_view = cursor.shape != CursorShape::Hidden
            && cursor_row >= 0
            && (cursor_row as usize) < rows
            && cursor_col < cols;
        if in_view {
            screen.cursor = Some((cursor_row as usize, cursor_col));
        }
        if show_cursor && in_view {
            let cell = &mut cells[cursor_row as usize * cols + cursor_col];
            let cursor_color = colors[alacritty_terminal::vte::ansi::NamedColor::Cursor]
                .unwrap_or(self.palette.cursor);
            cell.fg = cell.bg;
            cell.bg = to_array(cursor_color);
        }
    }
}

fn escape(query: &str) -> String {
    let mut out = String::with_capacity(query.len() * 2);
    for c in query.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn allowed(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    LINK_SCHEMES
        .iter()
        .any(|s| lower.starts_with(s) && lower.len() > s.len())
        && !uri.chars().any(char::is_control)
}

fn trim_url(url: &str) -> &str {
    let mut url = url;
    loop {
        let Some(last) = url.chars().last() else {
            return url;
        };
        let unbalanced =
            |open, close| last == close && url.matches(open).count() < url.matches(close).count();
        if ".,:;!?'\"".contains(last) || unbalanced('(', ')') || unbalanced('[', ']') {
            url = &url[..url.len() - last.len_utf8()];
        } else {
            return url;
        }
    }
}

fn to_array(c: Rgb) -> [u8; 3] {
    [c.r, c.g, c.b]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(e: &mut Emulator, cmd: &str, output: &[String], code: i32) {
        e.feed(b"\x1b]7;file://pc/C:/work\x07\x1b]133;A\x07PS> \x1b]133;B\x07");
        e.feed(cmd.as_bytes());
        e.feed(b"\r\n\x1b]133;C\x07");
        for line in output {
            e.feed(line.as_bytes());
            e.feed(b"\r\n");
        }
        e.feed(format!("\x1b]133;D;{code}\x07").as_bytes());
    }

    fn lines(prefix: &str, n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}")).collect()
    }

    fn output(e: &Emulator, index: usize) -> Option<String> {
        let id = e.blocks().nth(index)?.id;
        e.block_text(id, BlockPart::Output)
    }

    #[test]
    fn a_block_records_command_output_exit_code_and_cwd() {
        let mut e = Emulator::new(40, 10);
        run(&mut e, "dir", &lines("out", 2), 3);
        e.feed(b"\x1b]133;A\x07PS> \x1b]133;B\x07");
        let block = e.blocks().next().unwrap().clone();
        assert_eq!(block.command, "dir");
        assert_eq!(block.exit, Some(3));
        assert!(block.failed());
        assert_eq!(block.cwd.as_deref(), Some("C:/work"));
        assert_eq!(output(&e, 0).as_deref(), Some("out0\nout1"));
        assert_eq!(e.cwd(), Some("C:/work"));
        let spans = e.block_spans();
        assert_eq!(
            (spans[0].first, spans[0].last, spans[0].failed),
            (0, 2, true)
        );
        assert_eq!((spans[1].first, spans[1].running), (3, false));
    }

    #[test]
    fn an_empty_command_makes_no_block() {
        let mut e = Emulator::new(40, 10);
        run(&mut e, "", &[], 0);
        run(&mut e, "  ", &[], 0);
        assert_eq!(e.blocks().count(), 0);
    }

    #[test]
    fn blocks_keep_their_text_while_output_scrolls() {
        let mut e = Emulator::new(40, 5);
        run(&mut e, "first", &lines("a", 3), 0);
        run(&mut e, "second", &lines("b", 30), 0);
        run(&mut e, "third", &lines("c", 2), 0);
        assert_eq!(output(&e, 0).as_deref(), Some("a0\na1\na2"));
        assert_eq!(output(&e, 1).unwrap().lines().count(), 30);
        assert_eq!(output(&e, 2).as_deref(), Some("c0\nc1"));
    }

    #[test]
    fn a_full_scrollback_drops_old_blocks_but_keeps_recent_ones_exact() {
        let mut e = Emulator::with_history(40, 5, 20);
        run(&mut e, "old", &lines("o", 3), 0);
        for i in 0..10 {
            run(&mut e, &format!("cmd{i}"), &lines(&format!("x{i}-"), 7), 0);
        }
        run(&mut e, "last", &lines("l", 4), 1);
        assert_eq!(output(&e, 0), None);
        let last = e.blocks().count() - 1;
        assert_eq!(output(&e, last).as_deref(), Some("l0\nl1\nl2\nl3"));
        assert_eq!(output(&e, last - 1).unwrap(), lines("x9-", 7).join("\n"));
    }

    #[test]
    fn blocks_follow_reflow_when_columns_change() {
        let mut e = Emulator::new(20, 6);
        run(
            &mut e,
            "wide",
            &["0123456789012345".to_owned(), "z".to_owned()],
            0,
        );
        run(&mut e, "next", &lines("n", 12), 0);
        e.resize(8, 6);
        assert_eq!(output(&e, 0).as_deref(), Some("0123456789012345\nz"));
        assert_eq!(output(&e, 1).unwrap(), lines("n", 12).join("\n"));
        e.resize(30, 6);
        assert_eq!(output(&e, 0).as_deref(), Some("0123456789012345\nz"));
        assert_eq!(e.blocks().nth(1).unwrap().command, "next");
    }

    #[test]
    fn clearing_the_scrollback_forgets_blocks() {
        let mut e = Emulator::new(40, 5);
        run(&mut e, "a", &lines("a", 10), 0);
        assert_eq!(e.blocks().count(), 1);
        e.feed(b"\x1b[H\x1b[2J\x1b[3J");
        e.feed(b"more\r\n");
        assert_eq!(e.blocks().count(), 0);
    }

    #[test]
    fn the_alternate_screen_does_not_move_blocks() {
        let mut e = Emulator::new(40, 5);
        run(&mut e, "a", &lines("a", 8), 0);
        e.feed(b"\x1b]133;A\x07PS> \x1b]133;B\x07vim\r\n\x1b]133;C\x07\x1b[?1049h");
        for _ in 0..20 {
            e.feed(b"full screen\r\n");
        }
        assert!(e.block_spans().is_empty());
        e.feed(b"\x1b[?1049l\x1b]133;D;0\x07");
        assert_eq!(output(&e, 0).unwrap(), lines("a", 8).join("\n"));
        assert_eq!(e.blocks().nth(1).unwrap().command, "vim");
    }

    #[test]
    fn jumping_to_a_block_puts_its_prompt_on_the_top_row() {
        let mut e = Emulator::new(40, 5);
        run(&mut e, "first", &lines("a", 3), 0);
        run(&mut e, "second", &lines("b", 30), 0);
        let id = e.blocks().next().unwrap().id;
        assert!(e.scroll_to_block(id));
        assert_eq!(e.block_spans()[0].first, 0);
        assert!(row_text(&e.screen(), 0).starts_with("PS> first"));
    }

    fn row_text(screen: &Screen, row: usize) -> String {
        screen.cells[row * screen.cols..(row + 1) * screen.cols]
            .iter()
            .filter(|c| !c.spacer)
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn plain_text_lands_on_the_grid() {
        let mut emu = Emulator::new(20, 3);
        emu.feed(b"hello\r\nworld");
        let screen = emu.screen();
        assert_eq!(row_text(&screen, 0), "hello");
        assert_eq!(row_text(&screen, 1), "world");
    }

    #[test]
    fn sgr_colors_and_bold_are_applied() {
        let mut emu = Emulator::new(10, 1);
        emu.feed(b"\x1b[1;31mR\x1b[0m\x1b[38;2;1;2;3mT");
        let screen = emu.screen();
        assert!(screen.cells[0].bold);
        assert_eq!(screen.cells[0].fg, [0xcc, 0x66, 0x66]);
        assert_eq!(screen.cells[1].fg, [1, 2, 3]);
        assert!(!screen.cells[1].bold);
    }

    #[test]
    fn cursor_position_request_produces_a_reply() {
        let mut emu = Emulator::new(10, 5);
        emu.feed(b"ab\x1b[6n");
        assert_eq!(emu.take_replies(), b"\x1b[1;3R");
    }

    #[test]
    fn cursor_cell_is_highlighted() {
        let mut emu = Emulator::new(10, 2);
        emu.feed(b"x");
        let screen = emu.screen();
        let palette = Palette::default();
        assert_eq!(screen.cells[1].bg, to_array(palette.cursor));
        assert_eq!(screen.cursor, Some((0, 1)));
    }

    #[test]
    fn screen_into_reuses_and_resizes_the_buffer() {
        let mut emu = Emulator::new(10, 2);
        let mut screen = Screen::default();
        emu.feed(b"abc");
        emu.screen_into(&mut screen, true);
        assert_eq!(row_text(&screen, 0), "abc");
        emu.resize(4, 3);
        emu.screen_into(&mut screen, true);
        assert_eq!(screen.cells.len(), 12);
        assert_eq!((screen.cols, screen.rows), (4, 3));
    }

    fn at(col: usize, row: usize) -> GridPos {
        GridPos {
            col,
            row,
            right_half: false,
        }
    }

    #[test]
    fn scrolling_shows_history_and_input_returns_to_bottom() {
        let mut emu = Emulator::new(10, 2);
        emu.feed(b"one\r\ntwo\r\nthree");
        assert_eq!(row_text(&emu.screen(), 0), "two");
        emu.scroll(1);
        assert_eq!(emu.display_offset(), 1);
        assert_eq!(row_text(&emu.screen(), 0), "one");
        emu.scroll_to_bottom();
        assert_eq!(emu.display_offset(), 0);
    }

    #[test]
    fn word_and_line_selection_text() {
        let mut emu = Emulator::new(20, 2);
        emu.feed(b"hello big world");
        emu.start_selection(SelectionKind::Word, at(7, 0));
        assert_eq!(emu.selection_text().as_deref(), Some("big"));
        emu.start_selection(SelectionKind::Line, at(0, 0));
        assert_eq!(emu.selection_text().as_deref(), Some("hello big world\n"));
    }

    #[test]
    fn drag_selection_is_highlighted_and_cleared() {
        let mut emu = Emulator::new(10, 1);
        emu.feed(b"abcdef");
        emu.start_selection(SelectionKind::Simple, at(1, 0));
        emu.extend_selection(GridPos {
            col: 3,
            row: 0,
            right_half: true,
        });
        assert_eq!(emu.selection_text().as_deref(), Some("bcd"));
        let selection = Palette::default().selection;
        let screen = emu.screen();
        assert_eq!(screen.cells[2].bg, to_array(selection));
        assert_ne!(screen.cells[5].bg, to_array(selection));
        emu.clear_selection();
        assert!(!emu.has_selection());
    }

    #[test]
    fn resize_changes_grid_size() {
        let mut emu = Emulator::new(10, 2);
        emu.resize(30, 7);
        assert_eq!(emu.size(), (30, 7));
        let screen = emu.screen();
        assert_eq!(screen.cells.len(), 30 * 7);
    }

    fn status(current: usize, total: usize) -> SearchStatus {
        SearchStatus { current, total }
    }

    #[test]
    fn search_starts_at_the_bottom_and_wraps() {
        let mut emu = Emulator::new(20, 3);
        emu.feed(b"foo one\r\nbar\r\nfoo two");
        assert_eq!(emu.search("foo"), status(2, 2));
        assert_eq!(emu.search_step(true), status(1, 2));
        assert_eq!(emu.search_step(true), status(2, 2));
        assert_eq!(emu.search_step(false), status(1, 2));
        assert_eq!(emu.search("nothing"), status(0, 0));
        assert_eq!(emu.search(""), status(0, 0));
    }

    #[test]
    fn search_is_literal_and_smart_case() {
        let mut emu = Emulator::new(20, 1);
        emu.feed(b"a.c abc ABC");
        assert_eq!(emu.search("a.c").total, 1);
        assert_eq!(emu.search("abc").total, 2);
        assert_eq!(emu.search("ABC").total, 1);
    }

    #[test]
    fn search_counts_matches_on_consecutive_lines() {
        let mut emu = Emulator::new(150, 40);
        emu.feed(b"PS> echo x\r\nneedle\r\nneedle\r\nPS> ");
        assert_eq!(emu.search("needle"), status(2, 2));
    }

    #[test]
    fn search_reaches_into_history() {
        let mut emu = Emulator::new(10, 2);
        emu.feed(b"needle\r\n1\r\n2\r\n3\r\n4");
        assert_eq!(emu.search("needle"), status(1, 1));
        assert!(emu.display_offset() > 0);
    }

    #[test]
    fn new_output_is_searched_and_keeps_the_focused_match() {
        let mut emu = Emulator::new(10, 2);
        emu.feed(b"needle 1\r\nneedle 2");
        assert_eq!(emu.search("needle"), status(2, 2));
        assert_eq!(emu.search_step(true), status(1, 2));
        assert!(!emu.search_stale());
        emu.feed(b"\r\nx\r\nneedle 3");
        assert!(emu.search_stale());
        assert_eq!(emu.refresh_search(), status(1, 3));
        assert_eq!(emu.search_step(false), status(2, 3));
        assert_eq!(row_text(&emu.screen(), 0), "needle 2");
        emu.clear_search();
        assert!(!emu.search_stale());
    }

    #[test]
    fn the_focused_match_is_followed_when_the_history_is_full() {
        let mut emu = Emulator::with_history(10, 2, 3);
        emu.feed(b"a\r\nb\r\nc\r\nneedle 1\r\nneedle 2");
        emu.search("needle");
        assert_eq!(emu.search_step(true), status(1, 2));
        emu.feed(b"\r\nneedle 3\r\nneedle 4");
        assert_eq!(emu.refresh_search(), status(1, 4));
        emu.feed(b"\r\nneedle 5\r\nneedle 6");
        assert_eq!(emu.refresh_search().total, 5);
    }

    #[test]
    fn the_first_match_that_arrives_takes_the_focus() {
        let mut emu = Emulator::new(20, 4);
        assert_eq!(emu.search("needle"), status(0, 0));
        emu.feed(b"needle\r\nneedle");
        assert_eq!(emu.refresh_search(), status(2, 2));
        emu.resize(9, 4);
        assert_eq!(emu.refresh_search(), status(2, 2));
    }

    #[test]
    fn the_screen_says_where_matches_are() {
        let mut emu = Emulator::new(5, 2);
        emu.feed(b"abcneedle");
        emu.search("needle");
        let span = |row, first, last| MatchSpan {
            row,
            first,
            last,
            focused: true,
        };
        assert_eq!(emu.screen().matches, [span(0, 3, 4), span(1, 0, 3)]);
    }

    #[test]
    fn matches_are_highlighted() {
        let mut emu = Emulator::new(10, 1);
        emu.feed(b"ab ab");
        emu.search("ab");
        let palette = Palette::default();
        let screen = emu.screen();
        assert_eq!(screen.cells[0].bg, to_array(palette.search_match));
        assert_eq!(screen.cells[4].bg, to_array(palette.search_focus));
        assert_eq!(screen.cells[2].bg, to_array(palette.background));
        emu.clear_search();
        assert_eq!(emu.screen().cells[4].bg, to_array(palette.background));
    }

    #[test]
    fn urls_are_found_without_trailing_punctuation() {
        let mut emu = Emulator::new(60, 2);
        emu.feed(b"see (https://example.com/a_(b)). ok");
        let link = emu.link_at(at(10, 0)).expect("link");
        assert_eq!(link.uri, "https://example.com/a_(b)");
        assert!(emu.link_at(at(33, 0)).is_none());
        assert!(emu.link_at(at(1, 0)).is_none());
    }

    #[test]
    fn urls_wrap_across_lines() {
        let mut emu = Emulator::new(10, 3);
        emu.feed(b"x http://a.io/long/path");
        let link = emu.link_at(at(2, 1)).expect("link");
        assert_eq!(link.uri, "http://a.io/long/path");
    }

    #[test]
    fn osc8_links_cover_their_text_and_other_schemes_are_ignored() {
        let mut emu = Emulator::new(40, 2);
        emu.feed(b"a \x1b]8;;file:///C:/tmp\x07here\x1b]8;;\x07 b\r\n");
        emu.feed(b"\x1b]8;;javascript:alert(1)\x07bad\x1b]8;;\x07");
        let link = emu.link_at(at(3, 0)).expect("link");
        assert_eq!(link.uri, "file:///C:/tmp");
        assert!(emu.link_at(at(1, 0)).is_none());
        assert!(emu.link_at(at(1, 1)).is_none());
        assert!(emu.set_hovered_link(Some(link.clone())));
        assert!(!emu.set_hovered_link(Some(link)));
        let screen = emu.screen();
        let underlined: Vec<bool> = screen.cells[..8].iter().map(|c| c.underline).collect();
        assert_eq!(
            underlined,
            [false, false, true, true, true, true, false, false]
        );
    }
}
