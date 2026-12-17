//! Opening links: web and mail links go to the default handler; `file://` links are only
//! shown in the file manager, so a link can never run a program.

use std::path::PathBuf;
use std::process::Command;

use terminal_infra::Link;
use winit::window::CursorIcon;

use crate::App;
use crate::layout::PaneId;

pub(crate) fn open(uri: &str) {
    if !terminal_infra::allowed(uri) {
        log::warn!("link not opened: {uri}");
        return;
    }
    let uri = uri.to_owned();
    std::thread::spawn(move || {
        let result = match file_path(&uri) {
            Some(path) => reveal(&path),
            None if uri.to_ascii_lowercase().starts_with("file:") => {
                Err(std::io::Error::other("not a local path"))
            }
            None => open_default(&uri),
        };
        if let Err(e) = result {
            log::warn!("open {uri}: {e}");
        }
    });
}

/// The local path of a `file://` URI: host dropped, percent-escapes decoded.
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .get(..7)?
        .eq_ignore_ascii_case("file://")
        .then(|| &uri[7..])?;
    let path = &rest[rest.find('/')?..];
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                i += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                i += 1;
            }
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    if cfg!(windows) {
        // "/C:/dir" is "C:\dir".
        let path = path
            .strip_prefix('/')
            .filter(|p| p.get(1..2) == Some(":"))?;
        Some(PathBuf::from(path.replace('/', "\\")))
    } else {
        Some(PathBuf::from(path))
    }
}

#[cfg(windows)]
fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()
        .map(drop)
}

#[cfg(target_os = "macos")]
fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    Command::new("open").arg("-R").arg(path).spawn().map(drop)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    Command::new("xdg-open").arg(dir).spawn().map(drop)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn open_default(uri: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(uri));
    // SAFETY: both strings are NUL-terminated and outlive the call; null means no parent window.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success.
    if result as usize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn open_default(uri: &str) -> std::io::Result<()> {
    Command::new("open").arg(uri).spawn().map(drop)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn open_default(uri: &str) -> std::io::Result<()> {
    Command::new("xdg-open").arg(uri).spawn().map(drop)
}

impl App {
    /// Ctrl (Cmd on macOS) turns links into clickable ones.
    pub(crate) fn link_modifier(&self) -> bool {
        if cfg!(target_os = "macos") {
            self.logo
        } else {
            self.mods.ctrl
        }
    }

    /// Underlines the link under the pointer while the link modifier is held.
    pub(crate) fn refresh_link_hover(&mut self) {
        let found = self.link_under_pointer();
        if self.hovered_link == found {
            return;
        }
        if let Some((pane, _)) = self.hovered_link.take()
            && let Some(target) = self.workspace.pane_mut(pane)
        {
            target.emulator.set_hovered_link(None);
        }
        if let Some((pane, link)) = &found
            && let Some(target) = self.workspace.pane_mut(*pane)
        {
            target.emulator.set_hovered_link(Some(link.clone()));
        }
        if let Some(window) = &self.window {
            window.set_cursor(if found.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
        self.hovered_link = found;
        self.pacer.mark_dirty();
    }

    fn link_under_pointer(&mut self) -> Option<(PaneId, Link)> {
        if !self.link_modifier() || self.pointer_busy() {
            return None;
        }
        let pane = self.pane_at_pointer()?;
        let pos = self.pointer_cell(pane)?;
        let link = self.workspace.pane_mut(pane)?.emulator.link_at(pos)?;
        Some((pane, link))
    }

    /// Opens the hovered link; returns whether there was one.
    pub(crate) fn open_hovered_link(&mut self) -> bool {
        self.refresh_link_hover();
        let Some((_, link)) = &self.hovered_link else {
            return false;
        };
        open(&link.uri);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_become_local_paths() {
        if cfg!(windows) {
            assert_eq!(
                file_path("file:///C:/Program%20Files/a.txt"),
                Some(PathBuf::from(r"C:\Program Files\a.txt"))
            );
            assert_eq!(file_path("FILE://host/D:/x"), Some(PathBuf::from(r"D:\x")));
            assert_eq!(file_path("file://server/share/x"), None);
        } else {
            assert_eq!(
                file_path("file://host/home/me/a%20b"),
                Some(PathBuf::from("/home/me/a b"))
            );
        }
        assert_eq!(file_path("https://example.com"), None);
    }
}
