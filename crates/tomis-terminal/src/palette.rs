//! Colours for the 256 colour table and the defaults.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui_kit::{Hsla, rgb};

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub foreground: Hsla,
    pub background: Hsla,
    pub cursor: Hsla,
    /// Behind selected text.
    pub selection: Hsla,
    /// The 8 normal colours, then the 8 bright ones.
    pub ansi: [Hsla; 16],
}

impl Palette {
    pub fn dark(foreground: Hsla, background: Hsla) -> Self {
        Self {
            foreground,
            background,
            cursor: foreground,
            selection: Hsla::from(rgb(0x3b82f6)).opacity(0.35),
            ansi: [
                0x3b4048, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xc8ccd4,
                0x737b88, 0xf0868e, 0xb1d695, 0xf0d197, 0x84c3f7, 0xd799ea, 0x7accd6, 0xffffff,
            ]
            .map(|hex| rgb(hex).into()),
        }
    }

    pub fn light(foreground: Hsla, background: Hsla) -> Self {
        Self {
            foreground,
            background,
            cursor: foreground,
            selection: Hsla::from(rgb(0x3b82f6)).opacity(0.35),
            ansi: [
                0x24292f, 0xb3261e, 0x2b7a34, 0x8a5a00, 0x1f5fbf, 0x8436a8, 0x11707c, 0x6b7280,
                0x57606a, 0xd13b32, 0x3a8f45, 0xa06a00, 0x3a78d6, 0x9d4fc2, 0x1f8a97, 0x8c959f,
            ]
            .map(|hex| rgb(hex).into()),
        }
    }

    /// `overrides` are colours the program itself redefined.
    pub(crate) fn resolve(&self, color: Color, overrides: &Colors) -> Hsla {
        match color {
            Color::Spec(rgb) => from_rgb(rgb),
            Color::Indexed(index) => {
                overrides[usize::from(index)].map_or_else(|| self.indexed(index), from_rgb)
            }
            Color::Named(name) => overrides[name].map_or_else(|| self.named(name), from_rgb),
        }
    }

    fn named(&self, name: NamedColor) -> Hsla {
        use NamedColor as N;
        let dim = |color: Hsla| Hsla {
            a: color.a * 0.66,
            ..color
        };
        match name {
            N::Foreground | N::BrightForeground => self.foreground,
            N::DimForeground => dim(self.foreground),
            N::Background => self.background,
            N::Cursor => self.cursor,
            N::DimBlack => dim(self.ansi[0]),
            N::DimRed => dim(self.ansi[1]),
            N::DimGreen => dim(self.ansi[2]),
            N::DimYellow => dim(self.ansi[3]),
            N::DimBlue => dim(self.ansi[4]),
            N::DimMagenta => dim(self.ansi[5]),
            N::DimCyan => dim(self.ansi[6]),
            N::DimWhite => dim(self.ansi[7]),
            // What's left are the 16 basic colours, numbered 0 to 15.
            basic => self.ansi[basic as usize],
        }
    }

    fn indexed(&self, index: u8) -> Hsla {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            // A 6x6x6 colour cube.
            16..=231 => {
                let index = index - 16;
                let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
                from_rgb(Rgb {
                    r: level(index / 36),
                    g: level(index / 6 % 6),
                    b: level(index % 6),
                })
            }
            232..=255 => {
                let level = 8 + 10 * (index - 232);
                from_rgb(Rgb {
                    r: level,
                    g: level,
                    b: level,
                })
            }
        }
    }
}

fn from_rgb(color: Rgb) -> Hsla {
    rgb(u32::from_be_bytes([0, color.r, color.g, color.b])).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_colour_cube_and_greys_match_xterm() {
        let palette = Palette::dark(rgb(0xffffff).into(), rgb(0).into());
        assert_eq!(palette.indexed(16), rgb(0x000000).into());
        assert_eq!(palette.indexed(196), rgb(0xff0000).into());
        assert_eq!(palette.indexed(231), rgb(0xffffff).into());
        assert_eq!(palette.indexed(232), rgb(0x080808).into());
        assert_eq!(palette.indexed(255), rgb(0xeeeeee).into());
    }
}
