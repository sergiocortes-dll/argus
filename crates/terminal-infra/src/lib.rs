mod blocks;
mod emulator;
mod keys;
mod mouse;
mod palette;
mod paste;
mod pty;
mod shell;

pub use blocks::{Block, BlockPart, BlockSpan};
pub use emulator::{
    Emulator, GridPos, LINK_SCHEMES, Link, MatchSpan, Screen, ScreenCell, SearchStatus,
    SelectionKind, allowed,
};
pub use keys::{InputModes, Key, Mods, NamedKey, encode_key};
pub use mouse::{MouseAction, MouseButton, MouseModes, encode_mouse};
pub use palette::{Palette, PaletteSlot};
pub use paste::encode_paste;
pub use pty::{Pty, PtyEvent, PtyGrid};
pub use shell::{ShellCommand, install_integration};
