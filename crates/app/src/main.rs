#![windows_subsystem = "windows"]

mod actions_ui;
mod agent_ui;
mod approval;
mod bench;
mod blocks;
mod builtins;
mod canvas;
mod check;
mod cli;
mod clipboard;
mod config;
mod factory;
mod fake_llm;
mod fake_provider;
mod follow;
mod form;
mod frame;
mod github;
mod headless;
mod ime;
mod layout;
mod library;
mod links;
mod markdown;
mod mcp;
mod pages;
mod pane;
mod panel;
mod pipeline;
mod pipelines_ui;
mod placement;
mod pointer;
mod remotes;
mod route;
mod runs_ui;
mod screens;
mod script;
mod search;
mod sections;
mod shortcuts;
mod split;
mod teams;
mod trace;
mod view;
mod watch;
mod work_ui;
mod workspace;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use config::Settings;
use frame::{FramePacer, Pace};
use layout::{Area, Axis, PaneId};
use pane::Pane;
use pointer::Pointer;
use render::{GridCell, GridPlacement, Quad, Renderer};
use shortcuts::Action;
use terminal_infra::{Key, Mods, NamedKey, PtyEvent, ScreenCell, encode_key};
use view::Metrics;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamedKey, PhysicalKey, SmolStr};
use winit::window::{UserAttentionType, Window, WindowId};

#[derive(Debug)]
enum AppEvent {
    Pty(PaneId, PtyEvent),
    ConfigChanged,
    Job(u64, remotes::Job),
    Agent(u64, agent_ui::AgentMsg),
    Follow(u64, follow::FollowMsg),
    Watched(Vec<(teams_domain::TeamName, watch::Watch)>),
    Factory(teams_domain::TeamName, Box<pages::Loaded>),
}

#[derive(Default)]
struct View {
    bar: Option<Area>,
    status: Option<Area>,
    tab_spans: Vec<(usize, usize)>,
    panes: Vec<(PaneId, Area)>,
    gaps: Vec<(Axis, Area)>,
}

#[derive(Default, PartialEq)]
struct FrameData {
    cells: Vec<GridCell>,
    grids: Vec<GridPlacement>,
    quads: Vec<Quad>,
    labels: Vec<render::Label>,
    images: Vec<render::Image>,
    background: [u8; 3],
}

impl FrameData {
    fn clear(&mut self) {
        self.cells.clear();
        self.grids.clear();
        self.quads.clear();
        self.labels.clear();
        self.images.clear();
    }
}

impl FrameData {
    // Blanks the part of the grids already in the frame that is under `area`.
    fn cut_grids(&mut self, area: Area, m: Metrics) {
        let mut offset = 0;
        for grid in &self.grids {
            for row in 0..grid.rows {
                let y = grid.y + (row as f32 + 0.5) * m.cell.height;
                for col in 0..grid.cols {
                    let x = grid.x + (col as f32 + 0.5) * m.cell.width;
                    let near = Area {
                        x: area.x - m.cell.width,
                        w: area.w + 2.0 * m.cell.width,
                        y: area.y - m.cell.height * 0.5,
                        h: area.h + m.cell.height,
                    };
                    if near.contains(x, y) {
                        self.cells[offset + row * grid.cols + col].ch = ' ';
                    }
                }
            }
            offset += grid.cols * grid.rows;
        }
    }

    fn marks(&self) -> [usize; 5] {
        [
            self.cells.len(),
            self.grids.len(),
            self.quads.len(),
            self.labels.len(),
            self.images.len(),
        ]
    }

    fn rewind(&mut self, [cells, grids, quads, labels, images]: [usize; 5]) {
        self.cells.truncate(cells);
        self.grids.truncate(grids);
        self.quads.truncate(quads);
        self.labels.truncate(labels);
        self.images.truncate(images);
    }

    // Text always draws above backgrounds, so what a panel covers must go.
    fn cover(
        &mut self,
        cells: &[GridCell],
        blank: GridCell,
        (cols, rows): (usize, usize),
        area: Area,
        m: Metrics,
    ) {
        let drawn = |at: &usize| cells[*at] != blank;
        let used: Vec<usize> = (0..cells.len()).filter(drawn).collect();
        let (Some(top), Some(bottom)) = (used.first(), used.last()) else {
            return;
        };
        let (top, bottom) = (top / cols, (bottom / cols + 1).min(rows));
        let left = used.iter().map(|at| at % cols).min().unwrap_or(0);
        let right = used.iter().map(|at| at % cols + 1).max().unwrap_or(cols);
        let covered = Area {
            x: area.x + left as f32 * m.cell.width,
            y: area.y + top as f32 * m.cell.height,
            w: (right - left) as f32 * m.cell.width,
            h: (bottom - top) as f32 * m.cell.height,
        };
        let gap = m.pad;
        let apart = |[x, y, w, h]: [f32; 4]| {
            x + w <= covered.x - gap
                || x >= covered.x + covered.w + gap
                || y + h <= covered.y
                || y >= covered.y + covered.h
        };
        self.labels.retain(|label| {
            let top = label.y.max(label.clip[1]);
            let bottom = (label.y + label.height).min(label.clip[1] + label.clip[3]);
            apart([label.x, top, label.width, bottom - top])
        });
        self.images.retain(|image| apart(image.area));
        self.cut_grids(covered, m);
        for row in top..bottom {
            self.cells
                .extend(&cells[row * cols + left..row * cols + right]);
        }
        self.grids.push(GridPlacement {
            x: covered.x,
            y: covered.y,
            cols: right - left,
            rows: bottom - top,
        });
    }
}

struct App {
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    preload: Option<render::Preload>,
    first_grid: Option<(usize, usize)>,
    scale: f32,
    workspace: workspace::Workspace<Pane>,
    view: View,
    presented: FrameData,
    next: FrameData,
    force: bool,
    pacer: FramePacer,
    stats: Stats,
    mods: Mods,
    logo: bool,
    pointer: Pointer,
    clipboard: clipboard::Clipboard,
    held_keys: HashSet<PhysicalKey>,
    quit: bool,
    settings: Settings,
    search: Option<search::SearchBar>,
    hovered_link: Option<(PaneId, terminal_infra::Link)>,
    bench: Option<bench::Bench>,
    script: Option<script::Script>,
    preedit: Option<ime::Preedit>,
    teams: Option<teams::Teams>,
    team_env: Option<teams::Env>,
    next_job: u64,
    integration_installed: bool,
    panel: Option<panel::Panel>,
    agent: Option<agent_ui::AgentView>,
    factory: factory::Factory,
    llm: Option<(config::Profile, Arc<dyn llm::LlmProvider>)>,
    fake_llm: Option<Arc<dyn llm::LlmProvider>>,
    ime_area: Option<[u32; 4]>,
    placement: Option<placement::Placement>,
    // Read after the event batch: Windows reports a move before the maximized state.
    placement_stale: bool,
    placement_path: Option<PathBuf>,
    config_path: Option<PathBuf>,
    _config_watcher: Option<notify::RecommendedWatcher>,
}

pub(crate) struct KeyInput {
    pressed: bool,
    repeat: bool,
    physical: PhysicalKey,
    logical: WinitKey,
    text: Option<SmolStr>,
}

impl From<&KeyEvent> for KeyInput {
    fn from(event: &KeyEvent) -> Self {
        Self {
            pressed: event.state == ElementState::Pressed,
            repeat: event.repeat,
            physical: event.physical_key,
            logical: event.logical_key.clone(),
            text: event.text.clone(),
        }
    }
}

#[derive(Default)]
struct Stats {
    presented: u64,
    skipped: u64,
    outputs: u64,
}

impl App {
    fn new(
        proxy: EventLoopProxy<AppEvent>,
        settings: Settings,
        config_path: Option<PathBuf>,
        placement_path: Option<PathBuf>,
    ) -> Self {
        let watcher = config_path.as_deref().and_then(|path| {
            let proxy = proxy.clone();
            config::watch(path, move || {
                let _ = proxy.send_event(AppEvent::ConfigChanged);
            })
        });
        Self {
            proxy,
            window: None,
            renderer: None,
            preload: None,
            first_grid: None,
            scale: 1.0,
            workspace: workspace::Workspace::new(),
            view: View::default(),
            presented: FrameData::default(),
            next: FrameData::default(),
            force: true,
            pacer: FramePacer::new(None),
            stats: Stats::default(),
            mods: Mods::default(),
            logo: false,
            pointer: Pointer::default(),
            clipboard: clipboard::Clipboard::Closed,
            held_keys: HashSet::new(),
            quit: false,
            settings,
            search: None,
            hovered_link: None,
            bench: None,
            script: None,
            preedit: None,
            teams: None,
            team_env: None,
            next_job: 0,
            integration_installed: false,
            panel: None,
            agent: None,
            factory: factory::Factory::default(),
            llm: None,
            fake_llm: None,
            ime_area: None,
            placement: placement_path.as_deref().and_then(placement::load),
            placement_path,
            placement_stale: false,
            config_path,
            _config_watcher: watcher,
        }
    }

    fn on_key(&mut self, event: &KeyInput) {
        if !event.pressed {
            self.held_keys.remove(&event.physical);
            return;
        }
        if self.preedit.is_some() {
            return;
        }
        if event.repeat && !self.held_keys.contains(&event.physical) {
            return;
        }
        self.held_keys.insert(event.physical);
        let key = match &event.logical {
            WinitKey::Named(named) => match map_named(*named) {
                Some(named) => Key::Named(named),
                None => return,
            },
            WinitKey::Character(base) => Key::Char {
                base: base.as_str(),
                text: event.text.as_deref(),
            },
            _ => return,
        };
        if self.panel.is_some() {
            self.panel_key(&key);
            return;
        }
        if self.agent_open() {
            self.agent_key(&key);
            return;
        }
        if self.on_page() {
            self.page_key(&key);
            return;
        }
        if self.search.is_some() && self.search_key(&key) {
            return;
        }
        if let Some(action) = self.settings.keymap.action(&key, self.mods, self.logo) {
            self.perform(action);
            return;
        }
        let searching = self.search.is_some();
        if searching && !clipboard::is_ctrl_c(&key, self.mods, self.logo) {
            return;
        }
        let (mods, logo) = (self.mods, self.logo);
        let Some(pane) = self.workspace.focused_pane_mut() else {
            return;
        };
        if let Key::Char { base, .. } = key
            && let Some(action) = clipboard::plain_ctrl(
                base,
                mods,
                logo,
                pane.emulator.has_selection(),
                pane.shell_pastes && !pane.emulator.input_modes().bracketed_paste,
            )
        {
            self.clipboard_action(action);
            return;
        }
        if mods.shift
            && let Key::Named(page @ (NamedKey::PageUp | NamedKey::PageDown)) = key
        {
            pane.emulator.scroll_page(page == NamedKey::PageUp);
            self.pacer.mark_dirty();
            return;
        }
        if pane.block.take().is_some() {
            self.pacer.mark_dirty();
            if key == Key::Named(NamedKey::Escape) {
                return;
            }
        }
        let Some(bytes) = encode_key(&key, mods, pane.emulator.input_modes()) else {
            return;
        };
        if !searching && (pane.emulator.display_offset() > 0 || pane.emulator.has_selection()) {
            pane.emulator.scroll_to_bottom();
            pane.emulator.clear_selection();
            self.pacer.mark_dirty();
        }
        pane.write(&bytes);
    }

    fn set_mods(&mut self, mods: Mods, logo: bool) {
        self.mods = mods;
        self.logo = logo;
        self.refresh_link_hover();
    }

    fn perform(&mut self, action: Action) {
        let page = self.on_page();
        if page {
            match action {
                Action::NewTab
                | Action::NextTab
                | Action::PreviousTab
                | Action::SelectTab(_)
                | Action::Split(_) => self.show_screen(factory::Screen::Terminal),
                Action::ClosePane
                | Action::Focus(_)
                | Action::Paste
                | Action::PreviousBlock
                | Action::NextBlock
                | Action::CopyCommand
                | Action::Search => return,
                Action::Copy => return self.copy_page(),
                _ => {}
            }
        }
        let changed = match action {
            Action::Home => {
                self.show_screen(if self.on_page() {
                    factory::Screen::Terminal
                } else {
                    factory::Screen::Home
                });
                false
            }
            Action::Sidebar => {
                self.factory.sidebar = !self.factory.sidebar;
                self.relayout();
                false
            }
            Action::NewTab => self.new_tab(),
            Action::ClosePane => {
                if let Some(id) = self.workspace.focused() {
                    self.close_pane(id);
                }
                false
            }
            Action::NextTab => self.workspace.cycle(1),
            Action::PreviousTab => self.workspace.cycle(-1),
            Action::SelectTab(index) => self.workspace.select(index),
            Action::Split(axis) => self.split(axis),
            Action::Focus(dir) => self
                .workspace
                .focused()
                .and_then(|from| layout::neighbor(&self.view.panes, from, dir))
                .is_some_and(|to| self.workspace.focus(to)),
            Action::Copy => {
                self.clipboard_action(clipboard::ClipboardAction::Copy);
                false
            }
            Action::Paste => {
                self.clipboard_action(clipboard::ClipboardAction::Paste);
                false
            }
            Action::Teams => {
                self.open_teams_panel();
                false
            }
            Action::Work if page => {
                self.show_screen(factory::Screen::Work);
                false
            }
            Action::Pipelines if page => {
                self.show_screen(factory::Screen::Pipelines);
                false
            }
            Action::Runs if page => {
                self.show_screen(factory::Screen::Agents);
                false
            }
            Action::Work => {
                self.open_work_panel();
                false
            }
            Action::PreviousBlock => {
                self.step_block(true);
                false
            }
            Action::NextBlock => {
                self.step_block(false);
                false
            }
            Action::CopyCommand => {
                self.copy_block(terminal_infra::BlockPart::Command);
                false
            }
            Action::Search => {
                self.open_search();
                false
            }
            Action::Agent => {
                self.toggle_agent();
                false
            }
            Action::Runs => {
                self.open_runs_panel();
                false
            }
            Action::Actions => {
                self.open_actions_panel();
                false
            }
            Action::Pipelines => {
                self.open_pipelines_panel();
                false
            }
        };
        if changed {
            self.relayout();
            self.update_title();
        }
    }

    fn spawn_pane(&mut self) -> Option<(PaneId, Pane)> {
        let cwd = self.focused_cwd().or_else(|| self.team_cwd());
        self.spawn_pane_in(cwd)
    }

    fn focused_cwd(&self) -> Option<PathBuf> {
        let pane = self
            .workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))?;
        let dir = PathBuf::from(pane.emulator.cwd()?);
        dir.is_dir().then_some(dir)
    }

    fn spawn_pane_in(&mut self, cwd: Option<PathBuf>) -> Option<(PaneId, Pane)> {
        let size = match self
            .workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))
        {
            Some(pane) => pane.emulator.size(),
            None => self.window_grid(),
        };
        let id = self.workspace.reserve_id();
        let mut shell = self.settings.shell.clone();
        if self.settings.shell_integration
            && let Some(dir) = self.integration_dir()
        {
            shell = shell.with_integration(&dir);
        }
        if let Some(cwd) = cwd {
            shell = shell.cwd(cwd);
        }
        let pane = Pane::spawn(id, size, &shell, &self.settings.palette, self.proxy.clone());
        pane.is_running().then_some((id, pane))
    }

    fn integration_dir(&mut self) -> Option<PathBuf> {
        let dir = self.team_env.as_ref()?.home.join("shell");
        if !self.integration_installed {
            if let Err(e) = terminal_infra::install_integration(&dir) {
                log::error!("shell integration: {e}");
                return None;
            }
            self.integration_installed = true;
        }
        Some(dir)
    }

    fn window_grid(&self) -> (usize, usize) {
        let (Some(renderer), Some(m)) = (&self.renderer, self.metrics()) else {
            return self.first_grid.unwrap_or((80, 24));
        };
        self.grid_in(renderer.size(), m)
    }

    fn grid_in(&self, (width, height): (u32, u32), m: Metrics) -> (usize, usize) {
        let layout = view::split_window(
            screens::content(self.factory.sidebar, (width, height), self.scale),
            1,
            status_line(self.teams.as_ref()).is_some(),
            m,
        );
        view::grid_size(layout.content, m.cell)
    }

    fn new_tab(&mut self) -> bool {
        let cwd = self.team_cwd();
        self.new_tab_in(cwd)
    }

    fn new_tab_in(&mut self, cwd: Option<PathBuf>) -> bool {
        let Some((id, pane)) = self.spawn_pane_in(cwd) else {
            return false;
        };
        self.workspace.add_tab(id, pane);
        true
    }

    fn split(&mut self, axis: Axis) -> bool {
        let Some((id, pane)) = self.spawn_pane() else {
            return false;
        };
        self.workspace.split(axis, id, pane)
    }

    fn close_pane(&mut self, id: PaneId) {
        if self.workspace.remove(id).is_none() {
            return;
        }
        self.pointer.forget(id);
        if self.workspace.is_empty() {
            self.quit = true;
            return;
        }
        self.relayout();
        self.update_title();
    }

    fn metrics(&self) -> Option<Metrics> {
        let renderer = self.renderer.as_ref()?;
        Some(Metrics::new(renderer.cell_size(), self.scale))
    }

    fn relayout(&mut self) {
        let (Some(renderer), Some(m)) = (&self.renderer, self.metrics()) else {
            return;
        };
        let (width, height) = renderer.size();
        let tabs = self.workspace.tabs().len();
        let layout = view::split_window(
            screens::content(self.factory.sidebar, (width, height), self.scale),
            tabs,
            status_line(self.teams.as_ref()).is_some(),
            m,
        );
        let content = layout.content;
        let active = self.workspace.active_index();
        self.view.bar = layout.bar;
        self.view.status = layout.status;
        let mut sizes = Vec::new();
        let (mut panes, mut gaps) = (Vec::new(), Vec::new());
        for (index, tab) in self.workspace.tabs().iter().enumerate() {
            panes.clear();
            gaps.clear();
            tab.root.layout(content, m.pad, &mut panes, &mut gaps);
            sizes.extend(
                panes
                    .iter()
                    .map(|(id, area)| (*id, view::grid_size(*area, m.cell))),
            );
            if index == active {
                self.view.panes.clone_from(&panes);
                self.view.gaps.clone_from(&gaps);
            }
        }
        for (id, size) in sizes {
            if let Some(pane) = self.workspace.pane_mut(id) {
                pane.resize(size);
            }
        }
        self.redraw_now();
    }

    fn reload_teams(&mut self) {
        let Some(teams) = &mut self.teams else {
            return;
        };
        let before = teams.active_name().ok();
        if let Err(e) = teams.reload() {
            log::error!("teams: {e:#}");
            return;
        }
        if teams.active_name().ok() != before {
            log::info!("active team changed outside this window");
            self.pacer.mark_dirty();
        }
    }

    fn reload_config(&mut self) {
        let Some(path) = &self.config_path else {
            return;
        };
        let settings = match config::load(path) {
            Ok(settings) => settings,
            Err(e) => {
                log::error!("config {}: {e}", path.display());
                return;
            }
        };
        if settings == self.settings {
            return;
        }
        log::info!("config reloaded");
        if settings.vulkan_drivers != self.settings.vulkan_drivers {
            log::info!("gpu.vulkan_drivers applies after a restart");
        }
        if settings.shell != self.settings.shell {
            log::info!("shell applies to new panes");
        }
        if settings.palette != self.settings.palette {
            for pane in self.workspace.panes_mut() {
                pane.emulator.set_palette(settings.palette.clone());
            }
        }
        let font_changed = self
            .renderer
            .as_mut()
            .is_some_and(|r| r.set_font(settings.font.clone()));
        self.settings = settings;
        if font_changed {
            self.relayout();
        } else {
            self.redraw_now();
        }
    }

    fn pulls_changed(&mut self, news: &[(teams_domain::TeamName, watch::Watch)]) {
        for (team, watch) in news {
            log::info!("{team}: {}: {}", watch.url, watch.note);
        }
        if let Some(window) = self.window.as_ref().filter(|window| !window.has_focus()) {
            window.request_user_attention(Some(UserAttentionType::Informational));
        }
        self.refresh_factory();
        self.pacer.mark_dirty();
    }

    fn update_title(&self) {
        if self.on_page() {
            if let Some(window) = &self.window {
                window.set_title("Argus");
            }
            return;
        }
        let (Some(window), Some(id)) = (&self.window, self.workspace.focused()) else {
            return;
        };
        if let Some(pane) = self.workspace.pane(id) {
            window.set_title(&format!("{} — Argus", pane.label()));
        }
    }

    fn on_output(&mut self, id: PaneId, bytes: &[u8]) {
        let Some(pane) = self.workspace.pane_mut(id) else {
            return;
        };
        if pane.feed(bytes) && self.workspace.focused() == Some(id) {
            self.update_title();
        }
        self.stats.outputs += 1;
        if let Some(bench) = &mut self.bench {
            bench.output();
        }
        self.pacer.mark_dirty();
    }

    fn draw(&mut self) -> Result<()> {
        self.pacer.frame_drawn(Instant::now());
        let Some(m) = self.metrics() else {
            return Ok(());
        };
        self.build_frame(m);
        if !self.force && self.next == self.presented {
            self.stats.skipped += 1;
            return Ok(());
        }
        let Some(renderer) = &mut self.renderer else {
            return Ok(());
        };
        let presented = renderer.render(render::Frame {
            background: self.next.background,
            cells: &self.next.cells,
            grids: &self.next.grids,
            quads: &self.next.quads,
            labels: &self.next.labels,
            images: &self.next.images,
        })?;
        if !presented {
            self.force = true;
            let minimized = self
                .window
                .as_ref()
                .and_then(|w| w.is_minimized())
                .unwrap_or(false);
            if !minimized {
                self.pacer.mark_dirty();
            }
            return Ok(());
        }
        self.force = false;
        std::mem::swap(&mut self.presented, &mut self.next);
        self.stats.presented += 1;
        match self.stats.presented {
            1 => {
                diag::checkpoint("first frame");
                if let Some(bench) = &mut self.bench {
                    bench.first_frame();
                }
            }
            100 => diag::checkpoint("frame 100"),
            500 => diag::checkpoint("frame 500"),
            2000 => diag::checkpoint("frame 2000"),
            _ => {}
        }
        Ok(())
    }

    fn build_frame(&mut self, m: Metrics) {
        self.next.clear();
        if self.on_page() {
            let color = self.settings.palette.background;
            self.next.background = [color.r, color.g, color.b];
            self.draw_factory(m);
            self.draw_over_page(m);
        } else {
            self.draw_terminal(m);
            self.draw_factory(m);
        }
    }

    fn draw_factory(&mut self, m: Metrics) {
        let covered = self.on_page() && (self.panel.is_some() || self.agent_open());
        let content = self.content();
        let (x, y) = self.pointer_xy();
        let pointer = (!covered || !content.contains(x, y)).then_some((x, y));
        let team = self.teams.as_ref().and_then(|t| t.active.as_ref());
        let team = team.map(|team| team.name.to_string());
        let text = self.settings.palette.foreground;
        let tones = canvas::Tones::new(self.next.background, [text.r, text.g, text.b]);
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let scene = screens::Scene {
            renderer,
            frame: &mut self.next,
            metrics: m,
            tones,
            scale: self.scale,
            body: self.settings.font.size * self.scale,
            pointer,
            preedit: self.preedit.as_ref().map(ime::Preedit::text),
            team,
            now: runs::now_ms(),
        };
        let caret = screens::draw(&mut self.factory, scene);
        self.set_ime_area(caret.map(|area| [area.x, area.y, area.w, area.h].map(|v| v as u32)));
    }

    fn content(&self) -> Area {
        let size = self.renderer.as_ref().map_or((0, 0), Renderer::size);
        screens::content(self.factory.sidebar, size, self.scale)
    }

    // Where a panel or the agent goes: over a page, or in the focused pane.
    fn overlay_area(&self, m: Metrics) -> Option<Area> {
        if self.on_page() {
            return Some(view::split_window(self.content(), 1, false, m).content);
        }
        let focused = self.workspace.focused()?;
        let (_, area) = self.view.panes.iter().find(|(id, _)| *id == focused)?;
        Some(*area)
    }

    fn draw_over_page(&mut self, m: Metrics) {
        let agent = self.agent.as_ref().filter(|view| view.open);
        if self.panel.is_none() && agent.is_none() {
            return;
        }
        let Some(area) = self.overlay_area(m) else {
            return;
        };
        let (cols, rows) = view::grid_size(area, m.cell);
        let blank = view::cell('\0', view::TAB_FG, self.next.background, false);
        let mut cells = vec![blank; cols * rows];
        match (&self.panel, agent) {
            (Some(panel), _) => panel.draw(&mut cells, cols, rows),
            (None, Some(view)) => view.draw(&self.settings.agent.profile, &mut cells, cols, rows),
            (None, None) => {}
        }
        self.next.cover(&cells, blank, (cols, rows), area, m);
    }

    fn draw_terminal(&mut self, m: Metrics) {
        self.sync_search();
        let block_detail = self.selected_block();
        let next = &mut self.next;
        let focused = self.workspace.focused();
        let mut ime_area = None;
        for (id, area) in &self.view.panes {
            let Some(pane) = self.workspace.pane_mut(*id) else {
                continue;
            };
            let mut bar = self.search.as_mut().filter(|b| b.pane == *id);
            if let Some(bar) = &mut bar {
                bar.refresh(&mut pane.emulator, Instant::now());
            }
            pane.emulator
                .screen_into(&mut pane.screen, focused == Some(*id));
            let spans = pane.emulator.block_spans();
            blocks::block_quads(
                &spans,
                pane.block,
                *area,
                pane.screen.rows,
                m,
                &mut next.quads,
            );
            let screen = &pane.screen;
            if focused == Some(*id) || next.grids.is_empty() {
                next.background = screen.background;
            }
            let start = next.cells.len();
            next.cells.extend(screen.cells.iter().map(to_grid_cell));
            let typing_at = bar.map(|bar| {
                let preedit = self.preedit.as_ref().filter(|_| self.panel.is_none());
                bar.draw(&mut next.cells[start..], screen, preedit)
            });
            if focused == Some(*id)
                && let Some(panel) = &self.panel
            {
                panel.draw(&mut next.cells[start..], screen.cols, screen.rows);
            } else if focused == Some(*id)
                && let Some(view) = self.agent.as_ref().filter(|view| view.open)
            {
                view.draw(
                    &self.settings.agent.profile,
                    &mut next.cells[start..],
                    screen.cols,
                    screen.rows,
                );
            }
            if focused == Some(*id)
                && let Some((row, col)) = typing_at.or(screen.cursor)
            {
                let at = start + row * screen.cols;
                if let Some(preedit) = self.preedit.as_ref().filter(|_| typing_at.is_none()) {
                    preedit.draw(
                        &mut next.cells[at..at + screen.cols],
                        col,
                        screen.foreground,
                        screen.background,
                    );
                }
                ime_area = Some([
                    (area.x + col as f32 * m.cell.width) as u32,
                    (area.y + row as f32 * m.cell.height) as u32,
                    m.cell.width.ceil() as u32,
                    m.cell.height.ceil() as u32,
                ]);
            }
            next.grids.push(GridPlacement {
                x: area.x,
                y: area.y,
                cols: screen.cols,
                rows: screen.rows,
            });
        }
        next.quads.extend(
            self.view
                .gaps
                .iter()
                .map(|(axis, gap)| view::divider(*axis, *gap, m.divider)),
        );
        self.view.tab_spans.clear();
        if let Some(bar) = self.view.bar {
            let labels: Vec<&str> = self
                .workspace
                .tabs()
                .iter()
                .map(|t| self.workspace.pane(t.focused).map_or("", Pane::label))
                .collect();
            let cols = (bar.w / m.cell.width).floor() as usize;
            self.view.tab_spans = view::tab_bar(
                &labels,
                self.workspace.active_index(),
                cols,
                next.background,
                &mut next.cells,
            );
            next.grids.push(GridPlacement {
                x: bar.x,
                y: bar.y,
                cols,
                rows: 1,
            });
        }
        let status_line = status_line(self.teams.as_ref());
        let status_line = status_line.map(|(team, detail)| (team, block_detail.unwrap_or(detail)));
        if let (Some(status), Some((team, detail))) = (self.view.status, status_line) {
            let cols = (status.w / m.cell.width).floor() as usize;
            view::status_bar(&team, &detail, cols, next.background, &mut next.cells);
            next.grids.push(GridPlacement {
                x: status.x,
                y: status.y,
                cols,
                rows: 1,
            });
        }
        self.set_ime_area(ime_area);
    }

    fn on_resized(&mut self, size: winit::dpi::PhysicalSize<u32>) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(size.width, size.height);
        }
        self.placement_stale = true;
        self.relayout();
    }

    fn track_placement(&mut self) {
        if let Some(window) = &self.window {
            self.placement = placement::current(window, self.placement);
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn redraw_now(&mut self) {
        self.force = true;
        self.request_redraw();
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes().with_title("Argus");
        #[cfg(windows)]
        {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            if let Ok(icon) = winit::window::Icon::from_resource(1, None) {
                attrs = attrs
                    .with_window_icon(Some(icon.clone()))
                    .with_taskbar_icon(Some(icon));
            }
        }
        if self.script.is_some() {
            attrs = attrs.with_inner_size(script::SIZE).with_visible(false);
        } else if let Some(saved) = self.placement {
            attrs = placement::apply(attrs, saved, event_loop);
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => {
                diag::checkpoint("window");
                Arc::new(w)
            }
            Err(e) => {
                log::error!("create window: {e}");
                event_loop.exit();
                return;
            }
        };
        window.set_ime_allowed(true);
        let size = window.inner_size();
        self.scale = window.scale_factor() as f32;
        self.pacer.set_refresh(
            window
                .current_monitor()
                .and_then(|m| m.refresh_rate_millihertz()),
        );
        let preload = self
            .preload
            .take()
            .unwrap_or_else(|| render::Preload::start(self.settings.font.family.clone()));
        let (preload, cell) = preload.cell_size(&self.settings.font, self.scale);
        self.first_grid =
            Some(self.grid_in((size.width, size.height), Metrics::new(cell, self.scale)));
        if !self.new_tab() {
            event_loop.exit();
            return;
        }
        diag::checkpoint("shell spawned");
        let init = Renderer::new(
            window.clone(),
            size.width,
            size.height,
            self.scale,
            self.settings.font.clone(),
            preload,
        );
        match pollster::block_on(init) {
            Ok(renderer) => self.renderer = Some(renderer),
            Err(e) => {
                log::error!("init renderer: {e:#}");
                event_loop.exit();
                return;
            }
        }
        self.window = Some(window);
        self.track_placement();
        self.relayout();
        self.update_title();
        // The first paint request arrives ~75 ms late.
        if let Err(e) = self.draw() {
            log::error!("render: {e:#}");
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if std::mem::take(&mut self.placement_stale) {
            self.track_placement();
        }
        self.bench_tick();
        self.script_tick();
        if self.quit || event_loop.exiting() {
            event_loop.exit();
            // Windows only notices the exit on the next message.
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }
        let now = Instant::now();
        let search_due = self.search_due();
        if search_due.is_some_and(|due| due <= now) {
            self.pacer.mark_dirty();
        }
        let wake = [search_due, self.factory_tick(now)]
            .into_iter()
            .flatten()
            .min();
        match self.pacer.poll(now) {
            Pace::Idle => {
                event_loop.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
            }
            Pace::DrawNow => {
                event_loop.set_control_flow(ControlFlow::Wait);
                self.request_redraw();
            }
            Pace::WaitUntil(due) => event_loop.set_control_flow(ControlFlow::WaitUntil(due)),
        }
        self.bench_wait(event_loop);
        self.script_wait(event_loop);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        let Stats {
            presented,
            skipped,
            outputs,
        } = self.stats;
        log::info!("frames presented {presented}, skipped {skipped}, pty outputs {outputs}");
        if self.bench.is_none()
            && self.script.is_none()
            && let (Some(path), Some(placement)) = (&self.placement_path, self.placement)
        {
            placement::save(path, placement);
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Pty(id, PtyEvent::Output(bytes)) => self.on_output(id, &bytes),
            AppEvent::Pty(id, PtyEvent::Exited(code)) => {
                log::info!("pane {id} shell exited: {code:?}");
                self.close_pane(id);
            }
            AppEvent::ConfigChanged => {
                self.reload_config();
                self.reload_teams();
            }
            AppEvent::Watched(news) => self.pulls_changed(&news),
            AppEvent::Job(id, job) => self.job_done(id, job),
            AppEvent::Agent(id, message) => self.agent_message(id, message),
            AppEvent::Follow(id, message) => self.follow_message(id, message),
            AppEvent::Factory(team, loaded) => self.factory_loaded(&team, *loaded),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::ModifiersChanged(modifiers) => {
                let state = modifiers.state();
                let mods = Mods {
                    shift: state.shift_key(),
                    ctrl: state.control_key(),
                    alt: state.alt_key(),
                };
                self.set_mods(mods, state.super_key());
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if !is_synthetic => self.on_key(&KeyInput::from(&event)),
            WindowEvent::Focused(false) => {
                self.held_keys.clear();
                self.preedit = None;
            }
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(position),
            WindowEvent::MouseInput { state, button, .. } => self.on_mouse_button(state, button),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::Resized(size) => self.on_resized(size),
            WindowEvent::Moved(_) => self.placement_stale = true,
            WindowEvent::Ime(ime) => self.on_ime(ime),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                if let Some(renderer) = &mut self.renderer {
                    renderer.set_scale(self.scale);
                }
                if let Some(window) = &self.window {
                    self.pacer.set_refresh(
                        window
                            .current_monitor()
                            .and_then(|m| m.refresh_rate_millihertz()),
                    );
                }
                self.relayout();
            }
            WindowEvent::Occluded(false) => self.redraw_now(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.draw() {
                    log::error!("render: {e:#}");
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }
}

fn map_named(key: WinitNamedKey) -> Option<NamedKey> {
    Some(match key {
        WinitNamedKey::Enter => NamedKey::Enter,
        WinitNamedKey::Backspace => NamedKey::Backspace,
        WinitNamedKey::Tab => NamedKey::Tab,
        WinitNamedKey::Escape => NamedKey::Escape,
        WinitNamedKey::Space => NamedKey::Space,
        WinitNamedKey::ArrowUp => NamedKey::Up,
        WinitNamedKey::ArrowDown => NamedKey::Down,
        WinitNamedKey::ArrowLeft => NamedKey::Left,
        WinitNamedKey::ArrowRight => NamedKey::Right,
        WinitNamedKey::Home => NamedKey::Home,
        WinitNamedKey::End => NamedKey::End,
        WinitNamedKey::Insert => NamedKey::Insert,
        WinitNamedKey::Delete => NamedKey::Delete,
        WinitNamedKey::PageUp => NamedKey::PageUp,
        WinitNamedKey::PageDown => NamedKey::PageDown,
        WinitNamedKey::F1 => NamedKey::F(1),
        WinitNamedKey::F2 => NamedKey::F(2),
        WinitNamedKey::F3 => NamedKey::F(3),
        WinitNamedKey::F4 => NamedKey::F(4),
        WinitNamedKey::F5 => NamedKey::F(5),
        WinitNamedKey::F6 => NamedKey::F(6),
        WinitNamedKey::F7 => NamedKey::F(7),
        WinitNamedKey::F8 => NamedKey::F(8),
        WinitNamedKey::F9 => NamedKey::F(9),
        WinitNamedKey::F10 => NamedKey::F(10),
        WinitNamedKey::F11 => NamedKey::F(11),
        WinitNamedKey::F12 => NamedKey::F(12),
        _ => return None,
    })
}

fn status_line(teams: Option<&teams::Teams>) -> Option<(String, String)> {
    let team = teams?.active.as_ref()?;
    Some((team.name.to_string(), team.root.display().to_string()))
}

fn to_grid_cell(c: &ScreenCell) -> GridCell {
    GridCell {
        ch: c.ch,
        fg: c.fg,
        bg: c.bg,
        bold: c.bold,
        italic: c.italic,
        underline: c.underline,
        spacer: c.spacer,
    }
}

// Keeps the discrete GPU of hybrid laptops asleep.
#[allow(unsafe_code)]
fn configure_vulkan_loader(drivers: Option<&str>) {
    let mut vars = vec![("VK_LOADER_LAYERS_DISABLE", "~implicit~".into())];
    let drivers = std::env::var_os("ARGUS_VULKAN_DRIVERS").or_else(|| drivers.map(Into::into));
    if let Some(drivers) = drivers {
        vars.push(("VK_LOADER_DRIVERS_SELECT", drivers));
    }
    for (name, value) in vars {
        if std::env::var_os(name).is_none() {
            // SAFETY: no other thread exists yet.
            unsafe { std::env::set_var(name, value) };
        }
    }
}

// A parent with CREATE_NEW_PROCESS_GROUP leaves Ctrl+C ignored for the shell.
fn watch_pulls(env: teams::Env, proxy: EventLoopProxy<AppEvent>) {
    let look = move || {
        std::thread::sleep(Duration::from_secs(5));
        loop {
            match cli::load_settings(&env) {
                Ok(settings) => {
                    let news = watch::every_team(&env, &settings);
                    if !news.is_empty() && proxy.send_event(AppEvent::Watched(news)).is_err() {
                        return;
                    }
                }
                Err(error) => log::warn!("config: {error:#}; not looking at pull requests"),
            }
            std::thread::sleep(watch::EVERY);
        }
    };
    let started = std::thread::Builder::new()
        .name("argus-watch".into())
        .spawn(look);
    if let Err(error) = started {
        log::error!("cannot look at the pull requests: {error}");
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn enable_ctrl_c() {
    // SAFETY: only clears the ignore-Ctrl+C flag.
    if unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) } == 0 {
        log::debug!("enable ctrl+c: {}", std::io::Error::last_os_error());
    }
}

// A windows-subsystem app has no console; borrow the caller's for CLI output.
#[cfg(windows)]
#[allow(unsafe_code)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: plain Win32 call without pointers.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn main() -> Result<()> {
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        attach_console();
    }
    let args = Args::parse()?;
    if let Some(info) = &args.info {
        println!("{info}");
        return Ok(());
    }
    if let Some(command) = &args.command {
        let home = config::dir().ok_or_else(|| anyhow::anyhow!("no home folder"))?;
        return cli::run(&teams::Env::os(home), command);
    }
    diag::start();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    diag::checkpoint("process start");
    let config_path = if args.script.is_some() && !args.live {
        None
    } else {
        config::path()
    };
    let settings = match config_path.as_deref().map(config::load) {
        Some(Ok(settings)) => settings,
        Some(Err(e)) => {
            log::error!("config: {e}; using defaults");
            Settings::default()
        }
        None => Settings::default(),
    };
    configure_vulkan_loader(settings.vulkan_drivers.as_deref());
    let preload = render::Preload::start(settings.font.family.clone());
    diag::checkpoint("config");
    #[cfg(windows)]
    enable_ctrl_c();
    let event_loop = EventLoop::<AppEvent>::with_user_event().build()?;
    diag::checkpoint("event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let placement_path = if args.script.is_some() {
        None
    } else {
        placement::path()
    };
    let mut app = App::new(
        event_loop.create_proxy(),
        settings,
        config_path,
        placement_path,
    );
    app.preload = Some(preload);
    if args.bench {
        app.bench = Some(bench::Bench::new());
    }
    if let Some(path) = &args.script {
        let out = args.out.clone().unwrap_or_else(|| {
            let name = path.file_stem().unwrap_or_default();
            PathBuf::from("target").join("ui").join(name)
        });
        let home = std::path::absolute(out.join("home"))?;
        if home.exists() {
            std::fs::remove_dir_all(&home)?;
        }
        app.script = Some(script::Script::load(path, out)?);
        app.clipboard = clipboard::Clipboard::Memory(String::new());
        app.team_env = if args.live {
            config::dir().map(teams::Env::os)
        } else {
            Some(teams::Env::isolated(home))
        };
    } else {
        app.team_env = config::dir().map(teams::Env::os);
    }
    if let Some(env) = &app.team_env {
        match teams::Teams::open(&env.home) {
            Ok(teams) => app.teams = Some(teams),
            Err(e) => log::error!("teams: {e:#}"),
        }
    }
    if app.script.is_none() && app.settings.start == config::Start::Home {
        app.factory.screen = factory::Screen::Home;
    }
    diag::checkpoint("teams");
    if let Some(env) = app
        .team_env
        .clone()
        .filter(|_| !args.bench && args.script.is_none())
    {
        watch_pulls(env, app.proxy.clone());
    }
    event_loop.run_app(&mut app)?;
    if let Some(script) = &app.script {
        script.result()?;
        println!("SCRIPT ok");
    }
    Ok(())
}

#[derive(Default)]
struct Args {
    command: Option<Vec<String>>,
    info: Option<String>,
    bench: bool,
    script: Option<PathBuf>,
    live: bool,
    out: Option<PathBuf>,
}

impl Args {
    fn parse() -> Result<Self> {
        let mut args = Self::default();
        let mut it = std::env::args_os().skip(1).peekable();
        if it
            .peek()
            .and_then(|a| a.to_str())
            .is_some_and(|a| cli::COMMANDS.contains(&a))
        {
            args.command = Some(it.map(|a| a.to_string_lossy().into_owned()).collect());
            return Ok(args);
        }
        while let Some(arg) = it.next() {
            match arg.to_str() {
                Some("--help" | "-h" | "help") => args.info = Some(cli::USAGE.into()),
                Some("--version" | "-V") => {
                    args.info = Some(format!("argus {}", env!("CARGO_PKG_VERSION")));
                }
                Some("--bench") => args.bench = true,
                Some("--script") => args.script = it.next().map(PathBuf::from),
                Some("--live") => args.live = true,
                Some("--out") => args.out = it.next().map(PathBuf::from),
                _ => anyhow::bail!(
                    "unknown argument {}; see argus --help",
                    arg.to_string_lossy()
                ),
            }
        }
        Ok(args)
    }
}
