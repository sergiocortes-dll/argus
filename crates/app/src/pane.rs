//! One shell: its emulator, its pty and what was last drawn from it.

use std::path::Path;

use terminal_infra::{Emulator, Palette, Pty, PtyGrid, Screen, ShellCommand};
use winit::event_loop::EventLoopProxy;

use crate::AppEvent;
use crate::layout::PaneId;

pub(crate) struct Pane {
    pub emulator: Emulator,
    pty: Option<Pty>,
    pub screen: Screen,
    title: Option<String>,
    shell_name: String,
    /// Plain Ctrl+V goes to the shell, which pastes itself (PowerShell).
    pub shell_pastes: bool,
}

impl Pane {
    pub(crate) fn spawn(
        id: PaneId,
        (cols, rows): (usize, usize),
        command: &ShellCommand,
        palette: &Palette,
        proxy: EventLoopProxy<AppEvent>,
    ) -> Self {
        let command = command.clone();
        log::info!("pane {id} shell: {}", command.program);
        let shell_name = Path::new(&command.program).file_stem().map_or_else(
            || command.program.clone(),
            |s| s.to_string_lossy().into_owned(),
        );
        let shell_pastes = command.pastes_on_ctrl_v();
        let pty = match Pty::spawn(command, pty_grid(cols, rows), move |event| {
            let _ = proxy.send_event(AppEvent::Pty(id, event));
        }) {
            Ok(pty) => Some(pty),
            Err(e) => {
                log::error!("spawn shell: {e:#}");
                None
            }
        };
        let mut emulator = Emulator::new(cols, rows);
        emulator.set_palette(palette.clone());
        Self {
            emulator,
            pty,
            screen: Screen::default(),
            title: None,
            shell_name,
            shell_pastes,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.pty.is_some()
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        if let Some(pty) = &mut self.pty
            && let Err(e) = pty.write(bytes)
        {
            log::warn!("write to pty: {e:#}");
        }
    }

    /// Returns whether the title changed.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> bool {
        self.emulator.feed(bytes);
        let replies = self.emulator.take_replies();
        if !replies.is_empty() {
            self.write(&replies);
        }
        match self.emulator.take_title() {
            Some(title) => {
                self.title = Some(title);
                true
            }
            None => false,
        }
    }

    pub(crate) fn resize(&mut self, (cols, rows): (usize, usize)) {
        if self.emulator.size() == (cols, rows) {
            return;
        }
        self.emulator.resize(cols, rows);
        if let Some(pty) = &self.pty
            && let Err(e) = pty.resize(pty_grid(cols, rows))
        {
            log::warn!("resize pty: {e:#}");
        }
    }

    pub(crate) fn label(&self) -> &str {
        self.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&self.shell_name)
    }
}

fn pty_grid(cols: usize, rows: usize) -> PtyGrid {
    PtyGrid {
        cols: u16::try_from(cols).unwrap_or(u16::MAX),
        rows: u16::try_from(rows).unwrap_or(u16::MAX),
    }
}
