use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use terminal_infra::Mods;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamedKey, NativeKeyCode, PhysicalKey};

use crate::{App, KeyInput};

pub(crate) const SIZE: PhysicalSize<u32> = PhysicalSize::new(1200, 720);
const TICK: Duration = Duration::from_millis(20);
const WAIT_FOR: Duration = Duration::from_secs(15);
const WAIT_LONG: Duration = Duration::from_secs(1800);

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Wait(Duration),
    WaitFor(String, Duration),
    ClickText(String),
    WaitBlocks(usize),
    Type(String),
    Key(Combo),
    Hold(Combo),
    Move(f64, f64),
    Cell(usize, usize),
    Press(MouseButton),
    Release(MouseButton),
    Click(MouseButton),
    Wheel(f32),
    Preedit(String),
    Commit(String),
    Resize(u32, u32),
    Shot(String),
    Dump(String),
    Expect(String),
    ExpectNot(String),
    ExpectFocused(String),
    SetClipboard(String),
    ExpectClipboard(String),
    ExpectOpened(String),
    Cli(String),
    FakeProvider(String),
    FakeLlm(String),
    FakeComment(String),
    ExpectComment(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Combo {
    mods: Mods,
    logo: bool,
    key: Option<WinitKey>,
}

enum Block {
    Until(Instant),
    Text(String, Instant),
    Blocks(usize, Instant),
}

pub(crate) struct Script {
    steps: Vec<(usize, Step)>,
    next: usize,
    block: Option<Block>,
    out: PathBuf,
    pub(crate) opened: Vec<String>,
    provider: Option<crate::fake_provider::Fake>,
    pub(crate) failure: Option<String>,
    done: bool,
}

impl Script {
    pub(crate) fn load(path: &Path, out: PathBuf) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        std::fs::create_dir_all(&out).with_context(|| format!("create {}", out.display()))?;
        Ok(Self {
            steps: parse(&text)?,
            next: 0,
            block: None,
            out,
            opened: Vec::new(),
            provider: None,
            failure: None,
            done: false,
        })
    }

    pub(crate) fn result(&self) -> Result<()> {
        match &self.failure {
            Some(failure) => bail!("{failure}"),
            None if !self.done => bail!("the app quit before the script ended"),
            None => Ok(()),
        }
    }
}

fn parse(text: &str) -> Result<Vec<(usize, Step)>> {
    let mut steps = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        let step =
            parse_step(cmd, arg.trim()).with_context(|| format!("line {}: {line}", index + 1))?;
        steps.push((index + 1, step));
    }
    Ok(steps)
}

fn parse_step(cmd: &str, arg: &str) -> Result<Step> {
    let text = || {
        if arg.is_empty() {
            bail!("missing text");
        }
        Ok(arg.to_owned())
    };
    let numbers = || -> Result<Vec<f64>> {
        arg.split_whitespace()
            .map(|n| n.parse::<f64>().context("not a number"))
            .collect()
    };
    let pair = || -> Result<(f64, f64)> {
        match numbers()?[..] {
            [a, b] => Ok((a, b)),
            _ => bail!("expected two numbers"),
        }
    };
    Ok(match cmd {
        "wait" => Step::Wait(Duration::from_millis(arg.parse().context("milliseconds")?)),
        "wait-for" => Step::WaitFor(text()?, WAIT_FOR),
        "wait-long" => Step::WaitFor(text()?, WAIT_LONG),
        "click-text" => Step::ClickText(text()?),
        "wait-blocks" => Step::WaitBlocks(arg.parse().context("block count")?),
        "type" => Step::Type(text()?),
        "key" => {
            let combo = combo(arg)?;
            if combo.key.is_none() {
                bail!("missing key");
            }
            Step::Key(combo)
        }
        "hold" => Step::Hold(combo(arg)?),
        "move" => {
            let (x, y) = pair()?;
            Step::Move(x, y)
        }
        "cell" => {
            let (col, row) = pair()?;
            Step::Cell(col as usize, row as usize)
        }
        "press" => Step::Press(button(arg)?),
        "release" => Step::Release(button(arg)?),
        "click" => Step::Click(button(arg)?),
        "wheel" => Step::Wheel(arg.parse().context("lines")?),
        "preedit" => Step::Preedit(text()?),
        "commit" => Step::Commit(text()?),
        "resize" => {
            let (w, h) = pair()?;
            Step::Resize(w as u32, h as u32)
        }
        "shot" => Step::Shot(text()?),
        "dump" => Step::Dump(text()?),
        "expect" => Step::Expect(text()?),
        "expect-not" => Step::ExpectNot(text()?),
        "expect-focused" => Step::ExpectFocused(text()?),
        "clipboard" => Step::SetClipboard(arg.to_owned()),
        "expect-clipboard" => Step::ExpectClipboard(arg.replace("\\n", "\n")),
        "expect-opened" => Step::ExpectOpened(text()?),
        "cli" => Step::Cli(text()?),
        "fake-provider" => Step::FakeProvider(text()?),
        "fake-llm" => Step::FakeLlm(text()?),
        "fake-comment" => Step::FakeComment(text()?),
        "expect-comment" => Step::ExpectComment(text()?),
        _ => bail!("unknown command {cmd:?}"),
    })
}

fn button(arg: &str) -> Result<MouseButton> {
    Ok(match arg {
        "" | "left" => MouseButton::Left,
        "right" => MouseButton::Right,
        "middle" => MouseButton::Middle,
        _ => bail!("unknown button {arg:?}"),
    })
}

fn combo(arg: &str) -> Result<Combo> {
    let mut combo = Combo {
        mods: Mods::default(),
        logo: false,
        key: None,
    };
    if arg == "none" {
        return Ok(combo);
    }
    for part in arg.split('+') {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" => combo.mods.ctrl = true,
            "shift" => combo.mods.shift = true,
            "alt" => combo.mods.alt = true,
            "super" | "cmd" => combo.logo = true,
            name => {
                if combo.key.is_some() {
                    bail!("two keys in {arg:?}");
                }
                combo.key = Some(key(name)?);
            }
        }
    }
    if let Some(WinitKey::Character(c)) = &combo.key
        && combo.mods.shift
    {
        combo.key = Some(WinitKey::Character(c.to_uppercase().into()));
    }
    Ok(combo)
}

fn key(name: &str) -> Result<WinitKey> {
    let named = match name {
        "enter" => WinitNamedKey::Enter,
        "backspace" => WinitNamedKey::Backspace,
        "tab" => WinitNamedKey::Tab,
        "esc" | "escape" => WinitNamedKey::Escape,
        "space" => WinitNamedKey::Space,
        "up" => WinitNamedKey::ArrowUp,
        "down" => WinitNamedKey::ArrowDown,
        "left" => WinitNamedKey::ArrowLeft,
        "right" => WinitNamedKey::ArrowRight,
        "home" => WinitNamedKey::Home,
        "end" => WinitNamedKey::End,
        "insert" => WinitNamedKey::Insert,
        "delete" => WinitNamedKey::Delete,
        "pageup" => WinitNamedKey::PageUp,
        "pagedown" => WinitNamedKey::PageDown,
        "plus" => return Ok(WinitKey::Character("+".into())),
        _ => {
            if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                return f_key(n);
            }
            let mut chars = name.chars();
            return match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(WinitKey::Character(c.to_string().into())),
                _ => bail!("unknown key {name:?}"),
            };
        }
    };
    Ok(WinitKey::Named(named))
}

fn f_key(n: u8) -> Result<WinitKey> {
    const KEYS: [WinitNamedKey; 12] = [
        WinitNamedKey::F1,
        WinitNamedKey::F2,
        WinitNamedKey::F3,
        WinitNamedKey::F4,
        WinitNamedKey::F5,
        WinitNamedKey::F6,
        WinitNamedKey::F7,
        WinitNamedKey::F8,
        WinitNamedKey::F9,
        WinitNamedKey::F10,
        WinitNamedKey::F11,
        WinitNamedKey::F12,
    ];
    match KEYS.get(usize::from(n).wrapping_sub(1)) {
        Some(key) => Ok(WinitKey::Named(*key)),
        None => bail!("unknown key f{n}"),
    }
}

fn key_text(key: &WinitKey, mods: Mods) -> Option<String> {
    if mods.ctrl && !mods.alt {
        return None;
    }
    match key {
        WinitKey::Character(c) => Some(c.to_string()),
        WinitKey::Named(WinitNamedKey::Enter) => Some("\r".into()),
        WinitKey::Named(WinitNamedKey::Tab) => Some("\t".into()),
        WinitKey::Named(WinitNamedKey::Space) => Some(" ".into()),
        WinitKey::Named(WinitNamedKey::Backspace) => Some("\u{8}".into()),
        WinitKey::Named(WinitNamedKey::Escape) => Some("\u{1b}".into()),
        _ => None,
    }
}

fn push_rows<T>(out: &mut String, cells: &[T], cols: usize, ch: impl Fn(&T) -> Option<char>) {
    for row in cells.chunks(cols.max(1)) {
        let line: String = row.iter().filter_map(&ch).collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
}

impl App {
    pub(crate) fn script_tick(&mut self) {
        if self.quit || self.renderer.is_none() {
            return;
        }
        loop {
            let Some(script) = &mut self.script else {
                return;
            };
            if script.failure.is_some() {
                self.quit = true;
                return;
            }
            let now = Instant::now();
            match script.block.take() {
                Some(Block::Until(due)) if now < due => {
                    script.block = Some(Block::Until(due));
                    return;
                }
                Some(Block::Blocks(count, deadline)) => {
                    let found = self.finished_blocks() >= count;
                    let Some(script) = &mut self.script else {
                        return;
                    };
                    if !found {
                        if now < deadline {
                            script.block = Some(Block::Blocks(count, deadline));
                            return;
                        }
                        let line = script.steps[script.next - 1].0;
                        script.failure =
                            Some(format!("line {line}: timed out waiting for {count} blocks"));
                        continue;
                    }
                }
                Some(Block::Text(text, deadline)) => {
                    let found = self.frame_text().contains(&text);
                    let Some(script) = &mut self.script else {
                        return;
                    };
                    if !found {
                        if now < deadline {
                            script.block = Some(Block::Text(text, deadline));
                            return;
                        }
                        let line = script.steps[script.next - 1].0;
                        script.failure =
                            Some(format!("line {line}: timed out waiting for {text:?}"));
                        continue;
                    }
                }
                _ => {}
            }
            let Some(script) = &mut self.script else {
                return;
            };
            let Some((line, step)) = script.steps.get(script.next).cloned() else {
                script.done = true;
                self.quit = true;
                return;
            };
            script.next += 1;
            if let Err(e) = self.run_step(step)
                && let Some(script) = &mut self.script
            {
                script.failure = Some(format!("line {line}: {e:#}"));
            }
        }
    }

    pub(crate) fn script_wait(&self, event_loop: &ActiveEventLoop) {
        if self.script.is_none() {
            return;
        }
        let tick = Instant::now() + TICK;
        let due = match event_loop.control_flow() {
            ControlFlow::WaitUntil(due) => due.min(tick),
            _ => tick,
        };
        event_loop.set_control_flow(ControlFlow::WaitUntil(due));
    }

    fn run_step(&mut self, step: Step) -> Result<()> {
        let now = Instant::now();
        match step {
            Step::Wait(duration) => self.block(Block::Until(now + duration)),
            Step::WaitFor(text, limit) => self.block(Block::Text(text, now + limit)),
            Step::ClickText(text) => {
                let (x, y) = self
                    .find_text(&text)
                    .with_context(|| format!("{text:?} is not on screen"))?;
                self.on_cursor_moved(PhysicalPosition::new(f64::from(x), f64::from(y)));
                self.on_mouse_button(ElementState::Pressed, MouseButton::Left);
                self.on_mouse_button(ElementState::Released, MouseButton::Left);
            }
            Step::WaitBlocks(count) => self.block(Block::Blocks(count, now + WAIT_FOR)),
            Step::Type(text) => {
                let text = match &self.team_env {
                    Some(env) => text.replace("{home}", &env.home.to_string_lossy()),
                    None => text,
                };
                let text = match std::env::current_exe() {
                    Ok(exe) => text.replace("{bin}", &exe.with_file_name("").to_string_lossy()),
                    Err(_) => text,
                };
                let text = match std::env::current_dir() {
                    Ok(dir) => text.replace("{cwd}", &dir.to_string_lossy()),
                    Err(_) => text,
                };
                for c in text.chars() {
                    let key = if c == ' ' {
                        WinitKey::Named(WinitNamedKey::Space)
                    } else {
                        WinitKey::Character(c.to_string().into())
                    };
                    self.tap(key, Some(c.to_string()));
                }
            }
            Step::Key(combo) => {
                let saved = (self.mods, self.logo);
                self.set_mods(combo.mods, combo.logo);
                if let Some(key) = combo.key {
                    let text = key_text(&key, combo.mods);
                    self.tap(key, text);
                }
                self.set_mods(saved.0, saved.1);
            }
            Step::Hold(combo) => self.set_mods(combo.mods, combo.logo),
            Step::Move(x, y) => self.on_cursor_moved(PhysicalPosition::new(x, y)),
            Step::Cell(col, row) => {
                let (Some(m), Some(id)) = (self.metrics(), self.workspace.focused()) else {
                    bail!("no focused pane");
                };
                let Some((_, area)) = self.view.panes.iter().find(|(p, _)| *p == id) else {
                    bail!("focused pane is not laid out");
                };
                let x = area.x + (col as f32 + 0.25) * m.cell.width;
                let y = area.y + (row as f32 + 0.5) * m.cell.height;
                self.on_cursor_moved(PhysicalPosition::new(f64::from(x), f64::from(y)));
            }
            Step::Press(button) => self.on_mouse_button(ElementState::Pressed, button),
            Step::Release(button) => self.on_mouse_button(ElementState::Released, button),
            Step::Click(button) => {
                self.on_mouse_button(ElementState::Pressed, button);
                self.on_mouse_button(ElementState::Released, button);
            }
            Step::Wheel(lines) => self.on_wheel(MouseScrollDelta::LineDelta(0.0, lines)),
            Step::Preedit(text) => {
                let end = text.len();
                self.on_ime(Ime::Preedit(text, Some((end, end))));
            }
            Step::Commit(text) => self.on_ime(Ime::Commit(text)),
            Step::Resize(w, h) => self.on_resized(PhysicalSize::new(w, h)),
            Step::Shot(name) => self.shot(&name)?,
            Step::Dump(name) => {
                let path = self.out_path(&name, "txt")?;
                std::fs::write(&path, self.frame_text())
                    .with_context(|| format!("write {}", path.display()))?;
            }
            Step::Expect(text) => {
                if !self.frame_text().contains(&text) {
                    bail!("{text:?} is not on screen");
                }
            }
            Step::ExpectNot(text) => {
                if self.frame_text().contains(&text) {
                    bail!("{text:?} is on screen");
                }
            }
            Step::ExpectFocused(text) => {
                if !self.focused_text().contains(&text) {
                    bail!("{text:?} is not in the focused pane");
                }
            }
            Step::SetClipboard(text) => {
                self.clipboard = crate::clipboard::Clipboard::Memory(text);
            }
            Step::ExpectClipboard(text) => {
                let actual = self.clipboard.get().unwrap_or_default();
                if actual != text {
                    bail!("clipboard is {actual:?}, expected {text:?}");
                }
            }
            Step::Cli(line) => {
                let Some(env) = self.team_env.clone() else {
                    bail!("teams are unavailable");
                };
                let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
                crate::cli::run(&env, &args)?;
                if let Some(teams) = &mut self.teams {
                    teams.reload()?;
                }
                self.relayout();
            }
            Step::FakeLlm(path) => {
                let path = std::path::absolute(path)?;
                crate::fake_llm::set_for_commands(&path);
                let scripted = crate::fake_llm::Scripted::load(&path)?;
                self.fake_llm = Some(std::sync::Arc::new(scripted));
            }
            Step::FakeProvider(spec) => {
                let mut repos = Vec::new();
                for pair in spec.split_whitespace() {
                    let (name, path) = pair.split_once('=').context("expected name=path")?;
                    repos.push((name, std::path::absolute(path)?));
                }
                let refs: Vec<_> = repos.iter().map(|(n, p)| (*n, p.as_path())).collect();
                let fake = crate::fake_provider::start(&refs)?;
                let Some(env) = &mut self.team_env else {
                    bail!("teams are unavailable");
                };
                env.hosts = teams_infra::HttpHosts::with_urls(&fake.base, &fake.base);
                if let Some(script) = &mut self.script {
                    script.provider = Some(fake);
                }
            }
            Step::FakeComment(text) => {
                let provider = self.script.as_ref().and_then(|s| s.provider.as_ref());
                provider.context("no fake-provider yet")?.comment(&text);
            }
            Step::ExpectComment(text) => {
                let provider = self.script.as_ref().and_then(|s| s.provider.as_ref());
                if !provider.context("no fake-provider yet")?.has(&text) {
                    bail!("no comment of the pull request says {text:?}");
                }
            }
            Step::ExpectOpened(uri) => {
                let opened = self.script.as_ref().map(|s| s.opened.clone());
                if !opened.is_some_and(|o| o.contains(&uri)) {
                    bail!("{uri:?} was not opened");
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, block: Block) {
        if let Some(script) = &mut self.script {
            script.block = Some(block);
        }
    }

    fn tap(&mut self, logical: WinitKey, text: Option<String>) {
        let physical = PhysicalKey::Unidentified(NativeKeyCode::Unidentified);
        let mut input = KeyInput {
            pressed: true,
            repeat: false,
            physical,
            logical,
            text: text.map(Into::into),
        };
        self.on_key(&input);
        input.pressed = false;
        self.on_key(&input);
    }

    fn out_path(&self, name: &str, ext: &str) -> Result<PathBuf> {
        if name.contains(['/', '\\']) || name.starts_with('.') {
            bail!("{name:?} must be a plain file name");
        }
        let out = self
            .script
            .as_ref()
            .map(|s| s.out.clone())
            .unwrap_or_default();
        Ok(out.join(format!("{name}.{ext}")))
    }

    fn frame_text(&mut self) -> String {
        let Some(m) = self.metrics() else {
            return String::new();
        };
        self.build_frame(m);
        let mut out = String::new();
        let mut offset = 0;
        for grid in &self.next.grids {
            let len = grid.cols * grid.rows;
            let Some(cells) = self.next.cells.get(offset..offset + len) else {
                break;
            };
            offset += len;
            push_rows(&mut out, cells, grid.cols, |c| (!c.spacer).then_some(c.ch));
            out.push('\n');
        }
        for label in &self.next.labels {
            out.extend(label.spans.iter().map(|span| span.text.as_str()));
            out.push('\n');
        }
        out
    }

    // Middle of the first label, or else grid row, that shows the text.
    fn find_text(&mut self, text: &str) -> Option<(f32, f32)> {
        self.frame_text();
        let m = self.metrics()?;
        let labels = |exact: bool| {
            self.next.labels.iter().filter(move |label| {
                let shown: String = label.spans.iter().map(|s| s.text.as_str()).collect();
                if exact {
                    shown.trim() == text
                } else {
                    shown.contains(text)
                }
            })
        };
        let clickable = |label: &&render::Label| {
            let (x, y) = (label.x + 4.0, label.y + label.size * 0.7);
            let spots = &self.factory.spots;
            spots.iter().any(|spot| spot.visible.contains(x, y))
        };
        let mut found = Vec::new();
        for exact in [true, false] {
            found.extend(labels(exact));
        }
        let best = found.iter().find(|l| clickable(l)).or(found.first());
        if let Some(label) = best {
            return Some((label.x + 4.0, label.y + label.size * 0.7));
        }
        let mut offset = 0;
        for grid in &self.next.grids {
            let cells = self
                .next
                .cells
                .get(offset..offset + grid.cols * grid.rows)?;
            offset += cells.len();
            for (row, cells) in cells.chunks(grid.cols.max(1)).enumerate() {
                let line: String = cells.iter().map(|c| c.ch).collect();
                if let Some(at) = line.find(text) {
                    let col = line[..at].chars().count() as f32;
                    return Some((
                        grid.x + (col + 0.5) * m.cell.width,
                        grid.y + (row as f32 + 0.5) * m.cell.height,
                    ));
                }
            }
        }
        None
    }

    fn finished_blocks(&self) -> usize {
        self.workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))
            .map_or(0, |p| p.emulator.blocks().filter(|b| b.finished()).count())
    }

    pub(crate) fn focused_text(&mut self) -> String {
        let mut out = String::new();
        if let Some(pane) = self.workspace.focused_pane_mut() {
            pane.emulator.screen_into(&mut pane.screen, true);
            let screen = &pane.screen;
            push_rows(&mut out, &screen.cells, screen.cols, |c| {
                (!c.spacer).then_some(c.ch)
            });
        }
        out
    }

    fn shot(&mut self, name: &str) -> Result<()> {
        let path = self.out_path(name, "png")?;
        let Some(m) = self.metrics() else {
            bail!("no renderer");
        };
        self.build_frame(m);
        let Some(renderer) = &mut self.renderer else {
            bail!("no renderer");
        };
        let capture = renderer.capture(render::Frame {
            background: self.next.background,
            cells: &self.next.cells,
            grids: &self.next.grids,
            quads: &self.next.quads,
            labels: &self.next.labels,
            images: &self.next.images,
        })?;
        let file =
            std::fs::File::create(&path).with_context(|| format!("create {}", path.display()))?;
        let mut encoder =
            png::Encoder::new(std::io::BufWriter::new(file), capture.width, capture.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut w| w.write_image_data(&capture.rgba))
            .with_context(|| format!("write {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_parse_into_steps_with_line_numbers() {
        let steps = parse("# setup\n\nwait 250\ntype echo hi\nkey ctrl+shift+t\nclick\n").unwrap();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0], (3, Step::Wait(Duration::from_millis(250))));
        assert_eq!(steps[1], (4, Step::Type("echo hi".into())));
        let Step::Key(combo) = &steps[2].1 else {
            panic!("not a key");
        };
        assert!(combo.mods.ctrl && combo.mods.shift && !combo.mods.alt);
        assert_eq!(combo.key, Some(WinitKey::Character("T".into())));
        assert_eq!(steps[3].1, Step::Click(MouseButton::Left));
    }

    #[test]
    fn named_and_function_keys() {
        assert_eq!(key("enter").unwrap(), WinitKey::Named(WinitNamedKey::Enter));
        assert_eq!(key("f12").unwrap(), WinitKey::Named(WinitNamedKey::F12));
        assert_eq!(key("plus").unwrap(), WinitKey::Character("+".into()));
        assert!(key("f13").is_err());
        assert!(key("nope").is_err());
    }

    #[test]
    fn bad_lines_report_their_number() {
        let err = parse("wait 1\nfly away\n").unwrap_err();
        assert!(format!("{err:#}").contains("line 2"));
        assert!(parse("key ctrl").is_err());
        assert!(parse("move 1").is_err());
    }

    #[test]
    fn ctrl_keys_carry_no_text() {
        let c = WinitKey::Character("c".into());
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(key_text(&c, ctrl), None);
        assert_eq!(key_text(&c, Mods::default()), Some("c".into()));
    }
}
