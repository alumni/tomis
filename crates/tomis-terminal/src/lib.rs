//! A terminal for GPUI. It knows nothing about where the bytes come from: feed
//! it output, and it hands back input and size changes.

mod emulator;
mod keys;
mod palette;
mod view;

pub use emulator::{Emulator, GridSize};
pub use palette::Palette;
pub use view::{Appearance, TerminalEvent, TerminalView, init};
