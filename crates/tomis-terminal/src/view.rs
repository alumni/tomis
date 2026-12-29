//! Paints the terminal and collects input.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, Font, FontStyle, FontWeight, Hsla,
    KeyDownEvent, MouseButton, Pixels, Point, Render, ShapedLine, SharedString, Size,
    StrikethroughStyle, Task, TextAlign, TextRun, UnderlineStyle, Window, canvas, div, fill, font,
    outline, point, px, size,
};

use crate::emulator::{Emulator, GridSize};
use crate::keys;
use crate::palette::Palette;

const FONT_SIZE: Pixels = px(13.);
const LINE_HEIGHT: Pixels = px(18.);
const PADDING: Pixels = px(8.);

/// How the terminal looks.
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub palette: Palette,
    /// Must be installed and monospaced.
    pub font_family: SharedString,
}

pub enum TerminalEvent {
    /// Bytes to send to the program.
    Input(Vec<u8>),
    Resized(GridSize),
}

pub struct TerminalView {
    emulator: Emulator,
    appearance: Appearance,
    focus: FocusHandle,
    frame_timeout: Option<Task<()>>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    pub fn new(appearance: Appearance, cx: &mut Context<Self>) -> Self {
        Self {
            emulator: Emulator::default(),
            appearance,
            focus: cx.focus_handle(),
            frame_timeout: None,
        }
    }

    pub fn emulator(&self) -> &Emulator {
        &self.emulator
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        if self.appearance != appearance {
            self.appearance = appearance;
            cx.notify();
        }
    }

    /// Shows output from the program.
    pub fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let replies = self.emulator.feed(bytes);
        self.send(replies, cx);
        self.frame_timeout = self.emulator.frame_deadline().map(|deadline| {
            let wait = deadline.saturating_duration_since(std::time::Instant::now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| {
                    let replies = this.emulator.finish_frame();
                    this.send(replies, cx);
                    cx.notify();
                })
                .ok();
            })
        });
        cx.notify();
    }

    fn send(&self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if !bytes.is_empty() {
            cx.emit(TerminalEvent::Input(bytes));
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if keys::is_paste(&event.keystroke) {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.send(keys::encode_paste(&text, self.emulator.mode()), cx);
            }
            cx.stop_propagation();
        } else if let Some(bytes) = keys::encode(&event.keystroke, self.emulator.mode()) {
            self.send(bytes, cx);
            cx.stop_propagation();
        }
    }

    fn fit(&mut self, space: Size<Pixels>, cell: Size<Pixels>, cx: &mut Context<Self>) {
        let count = |space: Pixels, cell: Pixels| (space / cell).floor().clamp(1., 1000.) as u16;
        let size = GridSize {
            columns: count(space.width, cell.width),
            rows: count(space.height, cell.height),
        };
        if self.emulator.resize(size) {
            cx.emit(TerminalEvent::Resized(size));
        }
    }

    fn frame(&self, cell: Size<Pixels>, window: &Window) -> Frame {
        let palette = &self.appearance.palette;
        let content = self.emulator.term().renderable_content();
        let offset = content.display_offset as i32;
        let mut frame = Frame {
            font_family: self.appearance.font_family.clone(),
            ..Default::default()
        };
        let mut run: Option<Run> = None;
        for indexed in content.display_iter {
            let cell_data = indexed.cell;
            let row = indexed.point.line.0 + offset;
            let column = indexed.point.column.0;
            let flags = cell_data.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }

            let mut foreground = palette.resolve(cell_data.fg, content.colors);
            let mut background = palette.resolve(cell_data.bg, content.colors);
            let mut filled = cell_data.bg != Color::Named(NamedColor::Background);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut foreground, &mut background);
                filled = true;
            }
            if flags.contains(Flags::DIM) {
                foreground.a *= 0.66;
            }
            let columns = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            if filled {
                frame.fill(row, column, columns, background);
            }

            let underlined = flags.intersects(Flags::ALL_UNDERLINES);
            let struck = flags.contains(Flags::STRIKEOUT);
            let blank = cell_data.c == ' ' || flags.contains(Flags::HIDDEN);
            if blank && !underlined && !struck {
                frame.flush(run.take(), cell, window);
                continue;
            }
            let style = RunStyle {
                color: foreground,
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underlined,
                struck,
            };
            // Only plain ASCII is sure to take one glyph per cell. Everything
            // else is placed on its own so it can't push its neighbours.
            let combining = cell_data.zerowidth().unwrap_or_default();
            let simple = cell_data.c.is_ascii() && combining.is_empty();
            let continues = run.as_ref().is_some_and(|run| {
                simple && run.simple && run.row == row && run.end == column && run.style == style
            });
            if !continues {
                frame.flush(run.take(), cell, window);
            }
            let run = run.get_or_insert_with(|| Run {
                row,
                start: column,
                end: column,
                text: String::new(),
                style,
                simple,
            });
            run.text.push(if blank { ' ' } else { cell_data.c });
            run.text.extend(combining);
            run.end = column + columns;
        }
        frame.flush(run, cell, window);

        let cursor = content.cursor;
        frame.cursor = (cursor.shape != CursorShape::Hidden).then(|| Cursor {
            row: cursor.point.line.0 + offset,
            column: cursor.point.column.0,
            shape: cursor.shape,
        });
        frame
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let focus = self.focus.clone();
        let cursor_color = self.appearance.palette.cursor;
        let font_family = self.appearance.font_family.clone();
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .size_full()
            .overflow_hidden()
            .p(PADDING)
            .bg(self.appearance.palette.background)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let cell = cell_size(font_family, window);
                        this.update(cx, |this, cx| {
                            this.fit(bounds.size, cell, cx);
                            (this.frame(cell, window), cell)
                        })
                    },
                    move |bounds, (frame, cell), window, cx| {
                        let focused = focus.is_focused(window);
                        frame.paint(bounds, cell, cursor_color, focused, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

fn cell_size(font_family: SharedString, window: &Window) -> Size<Pixels> {
    let text = window.text_system();
    let width = text
        .ch_advance(text.resolve_font(&font(font_family)), FONT_SIZE)
        .unwrap_or(FONT_SIZE * 0.6);
    size(width, LINE_HEIGHT)
}

#[derive(Clone, Copy, PartialEq)]
struct RunStyle {
    color: Hsla,
    bold: bool,
    italic: bool,
    underlined: bool,
    struck: bool,
}

/// Neighbouring cells that are drawn together.
struct Run {
    row: i32,
    start: usize,
    end: usize,
    text: String,
    style: RunStyle,
    simple: bool,
}

struct Cursor {
    row: i32,
    column: usize,
    shape: CursorShape,
}

/// Everything needed to paint, in grid positions.
#[derive(Default)]
struct Frame {
    font_family: SharedString,
    fills: Vec<(i32, usize, usize, Hsla)>,
    text: Vec<(i32, usize, ShapedLine)>,
    cursor: Option<Cursor>,
}

impl Frame {
    fn fill(&mut self, row: i32, column: usize, columns: usize, color: Hsla) {
        if let Some((last_row, start, count, last_color)) = self.fills.last_mut()
            && *last_row == row
            && *start + *count == column
            && *last_color == color
        {
            *count += columns;
        } else {
            self.fills.push((row, column, columns, color));
        }
    }

    fn flush(&mut self, run: Option<Run>, cell: Size<Pixels>, window: &Window) {
        let Some(run) = run else { return };
        let style = run.style;
        let text_run = TextRun {
            len: run.text.len(),
            font: Font {
                weight: if style.bold {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                },
                style: if style.italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..font(self.font_family.clone())
            },
            color: style.color,
            background_color: None,
            underline: style.underlined.then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(style.color),
                wavy: false,
            }),
            strikethrough: style.struck.then(|| StrikethroughStyle {
                thickness: px(1.),
                color: Some(style.color),
            }),
        };
        let line = window.text_system().shape_line(
            SharedString::from(run.text),
            FONT_SIZE,
            &[text_run],
            run.simple.then_some(cell.width),
        );
        self.text.push((run.row, run.start, line));
    }

    fn paint(
        self,
        bounds: Bounds<Pixels>,
        cell: Size<Pixels>,
        cursor_color: Hsla,
        focused: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let position = |row: i32, column: usize| -> Point<Pixels> {
            bounds.origin + point(cell.width * column as f32, cell.height * row as f32)
        };
        for (row, column, columns, color) in self.fills {
            let area = size(cell.width * columns as f32, cell.height);
            window.paint_quad(fill(Bounds::new(position(row, column), area), color));
        }
        for (row, column, line) in self.text {
            // A glyph that can't be drawn leaves a gap; there's no one to tell.
            let _ = line.paint(
                position(row, column),
                cell.height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if let Some(cursor) = self.cursor {
            let origin = position(cursor.row, cursor.column);
            let area = Bounds::new(origin, cell);
            let thin = px(2.);
            window.paint_quad(match cursor.shape {
                _ if !focused => outline(area, cursor_color, Default::default()),
                CursorShape::Beam => {
                    fill(Bounds::new(origin, size(thin, cell.height)), cursor_color)
                }
                CursorShape::Underline => fill(
                    Bounds::new(
                        origin + point(px(0.), cell.height - thin),
                        size(cell.width, thin),
                    ),
                    cursor_color,
                ),
                // Translucent, so the character below stays readable.
                _ => fill(area, cursor_color.opacity(0.5)),
            });
        }
    }
}
