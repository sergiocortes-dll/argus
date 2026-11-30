mod clipboard;
mod frame;
mod pointer;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use frame::{FramePacer, Pace};
use pointer::Pointer;
use render::{FontConfig, GridCell, GridFrame, Renderer};
use terminal_infra::{
    Emulator, Key, Mods, NamedKey, Pty, PtyEvent, PtyGrid, Screen, ScreenCell, ShellCommand,
    encode_key,
};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

#[derive(Debug)]
enum AppEvent {
    Pty(PtyEvent),
}

struct App {
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    pty: Option<Pty>,
    emulator: Emulator,
    screen: Screen,
    /// Cells of the last presented frame.
    cells: Vec<GridCell>,
    next_cells: Vec<GridCell>,
    /// Present the next frame even if the cells did not change (resize, lost frame).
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
    /// Plain Ctrl+V goes to the shell, which pastes itself (PowerShell).
    shell_pastes: bool,
}

#[derive(Default)]
struct Stats {
    presented: u64,
    skipped: u64,
    outputs: u64,
}

impl App {
    fn new(proxy: EventLoopProxy<AppEvent>) -> Self {
        Self {
            proxy,
            window: None,
            renderer: None,
            pty: None,
            emulator: Emulator::new(80, 24),
            screen: Screen::default(),
            cells: Vec::new(),
            next_cells: Vec::new(),
            force: true,
            pacer: FramePacer::new(None),
            stats: Stats::default(),
            mods: Mods::default(),
            logo: false,
            pointer: Pointer::default(),
            clipboard: None,
            held_keys: HashSet::new(),
            shell_pastes: false,
        }
    }

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state == ElementState::Released {
            self.held_keys.remove(&event.physical_key);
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
        if let Key::Char { base, .. } = key
            && let Some(action) = clipboard::shortcut(
                base,
                self.mods,
                self.logo,
                self.emulator.has_selection(),
                self.shell_pastes && !self.emulator.input_modes().bracketed_paste,
            )
        {
            self.clipboard_action(action);
            return;
        }
        if self.mods.shift
            && let Key::Named(page @ (NamedKey::PageUp | NamedKey::PageDown)) = key
        {
            self.emulator.scroll_page(page == NamedKey::PageUp);
            self.pacer.mark_dirty();
            return;
        }
        let Some(bytes) = encode_key(&key, self.mods, self.emulator.input_modes()) else {
            return;
        };
        if self.emulator.display_offset() > 0 || self.emulator.has_selection() {
            self.emulator.scroll_to_bottom();
            self.emulator.clear_selection();
            self.pacer.mark_dirty();
        }
        self.write_pty(&bytes);
    }

    fn write_pty(&mut self, bytes: &[u8]) {
        if let Some(pty) = &mut self.pty
            && let Err(e) = pty.write(bytes)
        {
            log::warn!("write to pty: {e:#}");
        }
    }

    fn grid(&self) -> (usize, usize) {
        self.renderer.as_ref().map_or((80, 24), Renderer::grid_size)
    }

    fn spawn_shell(&mut self) {
        let proxy = self.proxy.clone();
        let command = ShellCommand::default_shell();
        log::info!("shell: {}", command.program);
        self.shell_pastes = command.pastes_on_ctrl_v();
        match Pty::spawn(command, pty_grid(self.grid()), move |event| {
            let _ = proxy.send_event(AppEvent::Pty(event));
        }) {
            Ok(pty) => self.pty = Some(pty),
            Err(e) => log::error!("spawn shell: {e:#}"),
        }
    }

    fn resize_grid(&mut self) {
        let (cols, rows) = self.grid();
        if self.emulator.size() == (cols, rows) {
            return;
        }
        self.emulator.resize(cols, rows);
        if let Some(pty) = &self.pty
            && let Err(e) = pty.resize(pty_grid((cols, rows)))
        {
            log::warn!("resize pty: {e:#}");
        }
    }

    fn on_output(&mut self, bytes: &[u8]) {
        self.emulator.feed(bytes);
        let replies = self.emulator.take_replies();
        if !replies.is_empty() {
            self.write_pty(&replies);
        }
        if let Some(title) = self.emulator.take_title()
            && let Some(window) = &self.window
        {
            window.set_title(&format!("{title} — Argus"));
        }
        self.stats.outputs += 1;
        self.pacer.mark_dirty();
    }

    fn draw(&mut self) -> Result<()> {
        self.pacer.frame_drawn(Instant::now());
        let Some(renderer) = &mut self.renderer else {
            return Ok(());
        };
        self.emulator.screen_into(&mut self.screen);
        self.next_cells.clear();
        self.next_cells
            .extend(self.screen.cells.iter().map(to_grid_cell));
        if !self.force && self.next_cells == self.cells {
            self.stats.skipped += 1;
            return Ok(());
        }
        let presented = renderer.render(GridFrame {
            cols: self.screen.cols,
            background: self.screen.background,
            cells: &self.next_cells,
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
        std::mem::swap(&mut self.cells, &mut self.next_cells);
        self.stats.presented += 1;
        match self.stats.presented {
            1 => diag::checkpoint("first frame"),
            100 => diag::checkpoint("frame 100"),
            500 => diag::checkpoint("frame 500"),
            2000 => diag::checkpoint("frame 2000"),
            _ => {}
        }
        Ok(())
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
        let attrs = Window::default_attributes().with_title("Argus");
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
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;
        self.pacer.set_refresh(
            window
                .current_monitor()
                .and_then(|m| m.refresh_rate_millihertz()),
        );
        let init = Renderer::new(
            window.clone(),
            size.width,
            size.height,
            scale,
            FontConfig::default(),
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
        self.resize_grid();
        self.spawn_shell();
        diag::checkpoint("shell spawned");
        self.redraw_now();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        match self.pacer.poll(Instant::now()) {
            Pace::Idle => event_loop.set_control_flow(ControlFlow::Wait),
            Pace::DrawNow => {
                event_loop.set_control_flow(ControlFlow::Wait);
                self.request_redraw();
            }
            Pace::WaitUntil(due) => event_loop.set_control_flow(ControlFlow::WaitUntil(due)),
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        let Stats {
            presented,
            skipped,
            outputs,
        } = self.stats;
        log::info!("frames presented {presented}, skipped {skipped}, pty outputs {outputs}");
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Pty(PtyEvent::Output(bytes)) => self.on_output(&bytes),
            AppEvent::Pty(PtyEvent::Exited(code)) => {
                log::info!("shell exited: {code:?}");
                event_loop.exit();
            }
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
            }
            // Synthetic presses are keys already held when the window gained focus.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if !is_synthetic => self.on_key(&event),
            WindowEvent::Focused(false) => self.held_keys.clear(),
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(position),
            WindowEvent::MouseInput { state, button, .. } => self.on_mouse_button(state, button),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
                self.resize_grid();
                self.redraw_now();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.set_scale(scale_factor as f32);
                }
                if let Some(window) = &self.window {
                    self.pacer.set_refresh(
                        window
                            .current_monitor()
                            .and_then(|m| m.refresh_rate_millihertz()),
                    );
                }
                self.resize_grid();
                self.redraw_now();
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

fn pty_grid((cols, rows): (usize, usize)) -> PtyGrid {
    PtyGrid {
        cols: u16::try_from(cols).unwrap_or(u16::MAX),
        rows: u16::try_from(rows).unwrap_or(u16::MAX),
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
/// that GPU (~1 s). Implicit layers are always skipped; `ARGUS_VULKAN_DRIVERS` (e.g. `*amd*`)
/// restricts drivers for Argus only. Values the user already set win.
#[allow(unsafe_code)]
fn configure_vulkan_loader() {
    let mut vars = vec![("VK_LOADER_LAYERS_DISABLE", "~implicit~".into())];
    if let Some(drivers) = std::env::var_os("ARGUS_VULKAN_DRIVERS") {
        vars.push(("VK_LOADER_DRIVERS_SELECT", drivers));
    }
    for (name, value) in vars {
        if std::env::var_os(name).is_none() {
            // SAFETY: called first in `main`, before any other thread exists.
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
    configure_vulkan_loader();
    diag::start();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    diag::checkpoint("process start");
    #[cfg(windows)]
    enable_ctrl_c();
    let event_loop = EventLoop::<AppEvent>::with_user_event().build()?;
    diag::checkpoint("event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::new(event_loop.create_proxy());
    event_loop.run_app(&mut app)?;
    Ok(())
}
