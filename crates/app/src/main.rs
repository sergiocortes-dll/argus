mod bench;
mod clipboard;
mod config;
mod frame;
mod ime;
mod layout;
mod links;
mod pane;
mod placement;
mod pointer;
mod search;
mod shortcuts;
mod view;
mod workspace;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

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
use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

#[derive(Debug)]
enum AppEvent {
    Pty(PaneId, PtyEvent),
    ConfigChanged,
}

/// Geometry of the active tab, recomputed on every layout change.
#[derive(Default)]
struct View {
    bar: Option<Area>,
    /// Column ranges of the tabs in the bar, for clicks.
    tab_spans: Vec<(usize, usize)>,
    panes: Vec<(PaneId, Area)>,
    gaps: Vec<(Axis, Area)>,
}

/// What a frame draws; the last presented one is kept to skip identical frames.
#[derive(Default, PartialEq)]
struct FrameData {
    cells: Vec<GridCell>,
    grids: Vec<GridPlacement>,
    quads: Vec<Quad>,
    background: [u8; 3],
}

impl FrameData {
    fn clear(&mut self) {
        self.cells.clear();
        self.grids.clear();
        self.quads.clear();
    }
}

struct App {
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    scale: f32,
    workspace: workspace::Workspace<Pane>,
    view: View,
    presented: FrameData,
    next: FrameData,
    /// Present the next frame even if nothing changed (resize, lost frame).
    force: bool,
    pacer: FramePacer,
    stats: Stats,
    mods: Mods,
    /// Cmd on macOS, Windows key elsewhere.
    logo: bool,
    pointer: Pointer,
    clipboard: Option<arboard::Clipboard>,
    /// Keys pressed while focused, to drop auto-repeat of keys pressed in another window.
    held_keys: HashSet<PhysicalKey>,
    quit: bool,
    settings: Settings,
    search: Option<search::SearchBar>,
    hovered_link: Option<(PaneId, terminal_infra::Link)>,
    bench: Option<bench::Bench>,
    preedit: Option<ime::Preedit>,
    /// Last cursor area given to the IME, in physical pixels.
    ime_area: Option<[u32; 4]>,
    placement: Option<placement::Placement>,
    /// Read after the event batch: Windows reports a move before the maximized state.
    placement_stale: bool,
    placement_path: Option<PathBuf>,
    config_path: Option<PathBuf>,
    _config_watcher: Option<notify::RecommendedWatcher>,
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
            clipboard: None,
            held_keys: HashSet::new(),
            quit: false,
            settings,
            search: None,
            hovered_link: None,
            bench: None,
            preedit: None,
            ime_area: None,
            placement: placement_path.as_deref().and_then(placement::load),
            placement_path,
            placement_stale: false,
            config_path,
            _config_watcher: watcher,
        }
    }

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state == ElementState::Released {
            self.held_keys.remove(&event.physical_key);
            return;
        }
        if self.preedit.is_some() {
            return;
        }
        if event.repeat && !self.held_keys.contains(&event.physical_key) {
            return;
        }
        self.held_keys.insert(event.physical_key);
        let key = match &event.logical_key {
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
        if self.search.is_some() && self.search_key(&key) {
            return;
        }
        if let Some(action) = self.settings.keymap.action(&key, self.mods, self.logo) {
            self.perform(action);
            return;
        }
        if self.search.is_some() {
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
        let Some(bytes) = encode_key(&key, mods, pane.emulator.input_modes()) else {
            return;
        };
        if pane.emulator.display_offset() > 0 || pane.emulator.has_selection() {
            pane.emulator.scroll_to_bottom();
            pane.emulator.clear_selection();
            self.pacer.mark_dirty();
        }
        pane.write(&bytes);
    }

    fn perform(&mut self, action: Action) {
        let changed = match action {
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
            Action::Search => {
                self.open_search();
                false
            }
        };
        if changed {
            self.relayout();
            self.update_title();
        }
    }

    /// A new shell starts at the size of the focused pane (or the whole window for the
    /// first one); `relayout` fixes it right after.
    fn spawn_pane(&mut self) -> Option<(PaneId, Pane)> {
        let size = match self
            .workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))
        {
            Some(pane) => pane.emulator.size(),
            None => self.window_grid(),
        };
        let id = self.workspace.reserve_id();
        let pane = Pane::spawn(
            id,
            size,
            &self.settings.shell,
            &self.settings.palette,
            self.proxy.clone(),
        );
        pane.is_running().then_some((id, pane))
    }

    fn window_grid(&self) -> (usize, usize) {
        let (Some(renderer), Some(m)) = (&self.renderer, self.metrics()) else {
            return (80, 24);
        };
        let (width, height) = renderer.size();
        view::grid_size(view::split_window(width, height, 1, m).1, m.cell)
    }

    fn new_tab(&mut self) -> bool {
        let Some((id, pane)) = self.spawn_pane() else {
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

    /// Recomputes every tab's pane areas and resizes their grids.
    fn relayout(&mut self) {
        let (Some(renderer), Some(m)) = (&self.renderer, self.metrics()) else {
            return;
        };
        let (width, height) = renderer.size();
        let (bar, content) = view::split_window(width, height, self.workspace.tabs().len(), m);
        let active = self.workspace.active_index();
        self.view.bar = bar;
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

    /// A broken file is reported and the running config kept.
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

    fn update_title(&self) {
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

    /// Panes first, then the tab bar; dividers are quads below the cells.
    fn build_frame(&mut self, m: Metrics) {
        self.sync_search();
        let next = &mut self.next;
        next.clear();
        let focused = self.workspace.focused();
        let mut ime_area = None;
        for (id, area) in &self.view.panes {
            let Some(pane) = self.workspace.pane_mut(*id) else {
                continue;
            };
            pane.emulator
                .screen_into(&mut pane.screen, focused == Some(*id));
            let screen = &pane.screen;
            if focused == Some(*id) || next.grids.is_empty() {
                next.background = screen.background;
            }
            let start = next.cells.len();
            next.cells.extend(screen.cells.iter().map(to_grid_cell));
            if let Some(bar) = self.search.as_ref().filter(|b| b.pane == *id) {
                bar.draw(&mut next.cells[start..start + screen.cols]);
            }
            if focused == Some(*id)
                && let Some((row, col)) = screen.cursor
            {
                let at = start + row * screen.cols;
                if let Some(preedit) = self.preedit.as_ref().filter(|_| self.search.is_none()) {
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
        self.set_ime_area(ime_area);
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

    /// Geometry changes redraw right away instead of waiting for the pacer.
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
        if let Some(saved) = self.placement {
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
        let init = Renderer::new(
            window.clone(),
            size.width,
            size.height,
            self.scale,
            self.settings.font.clone(),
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
        if !self.new_tab() {
            event_loop.exit();
            return;
        }
        diag::checkpoint("shell spawned");
        self.relayout();
        self.update_title();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if std::mem::take(&mut self.placement_stale) {
            self.track_placement();
        }
        if self.quit {
            event_loop.exit();
            return;
        }
        match self.pacer.poll(Instant::now()) {
            Pace::Idle => event_loop.set_control_flow(ControlFlow::Wait),
            Pace::DrawNow => {
                event_loop.set_control_flow(ControlFlow::Wait);
                self.request_redraw();
            }
            Pace::WaitUntil(due) => event_loop.set_control_flow(ControlFlow::WaitUntil(due)),
        }
        self.bench_tick(event_loop);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        let Stats {
            presented,
            skipped,
            outputs,
        } = self.stats;
        log::info!("frames presented {presented}, skipped {skipped}, pty outputs {outputs}");
        if self.bench.is_none()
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
            AppEvent::ConfigChanged => self.reload_config(),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::ModifiersChanged(modifiers) => {
                let state = modifiers.state();
                self.mods = Mods {
                    shift: state.shift_key(),
                    ctrl: state.control_key(),
                    alt: state.alt_key(),
                };
                self.logo = state.super_key();
                self.refresh_link_hover();
            }
            // Synthetic presses are keys already held when the window gained focus.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if !is_synthetic => self.on_key(&event),
            WindowEvent::Focused(false) => {
                self.held_keys.clear();
                self.preedit = None;
            }
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(position),
            WindowEvent::MouseInput { state, button, .. } => self.on_mouse_button(state, button),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
                self.placement_stale = true;
                self.relayout();
            }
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

/// On hybrid laptops, implicit layers (OBS, overlays) and the discrete GPU's driver each wake
/// that GPU (~1 s). Implicit layers are always skipped; `ARGUS_VULKAN_DRIVERS` or
/// `gpu.vulkan_drivers` (e.g. `*amd*`) restricts drivers for Argus only. `VK_*` values the
/// user already set win.
#[allow(unsafe_code)]
fn configure_vulkan_loader(drivers: Option<&str>) {
    let mut vars = vec![("VK_LOADER_LAYERS_DISABLE", "~implicit~".into())];
    let drivers = std::env::var_os("ARGUS_VULKAN_DRIVERS").or_else(|| drivers.map(Into::into));
    if let Some(drivers) = drivers {
        vars.push(("VK_LOADER_DRIVERS_SELECT", drivers));
    }
    for (name, value) in vars {
        if std::env::var_os(name).is_none() {
            // SAFETY: called in `main` before any other thread exists.
            unsafe { std::env::set_var(name, value) };
        }
    }
}

/// A parent started with CREATE_NEW_PROCESS_GROUP leaves Ctrl+C ignored, and the shell
/// would inherit that; restore it so Ctrl+C interrupts programs in the terminal.
#[cfg(windows)]
#[allow(unsafe_code)]
fn enable_ctrl_c() {
    // SAFETY: a null handler with FALSE only clears the process's ignore-Ctrl+C flag.
    if unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) } == 0 {
        log::debug!("enable ctrl+c: {}", std::io::Error::last_os_error());
    }
}

fn main() -> Result<()> {
    diag::start();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    diag::checkpoint("process start");
    let config_path = config::path();
    let settings = match config_path.as_deref().map(config::load) {
        Some(Ok(settings)) => settings,
        Some(Err(e)) => {
            log::error!("config: {e}; using defaults");
            Settings::default()
        }
        None => Settings::default(),
    };
    configure_vulkan_loader(settings.vulkan_drivers.as_deref());
    diag::checkpoint("config");
    #[cfg(windows)]
    enable_ctrl_c();
    let event_loop = EventLoop::<AppEvent>::with_user_event().build()?;
    diag::checkpoint("event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::new(
        event_loop.create_proxy(),
        settings,
        config_path,
        placement::path(),
    );
    if std::env::args().any(|a| a == "--bench") {
        app.bench = Some(bench::Bench::new());
    }
    event_loop.run_app(&mut app)?;
    Ok(())
}
