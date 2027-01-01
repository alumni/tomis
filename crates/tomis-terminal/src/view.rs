//! Paints the terminal and collects input.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::TextSelection;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font, FontStyle,
    FontWeight, Hsla, KeyBinding, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ScrollEvent, ShapedLine, SharedString,
    Size, StrikethroughStyle, Task, TextAlign, TextRun, UnderlineStyle, Window, actions, canvas,
    div, fill, font, outline, point, px, size,
};

use crate::emulator::{Emulator, GridSize, Place};
use crate::keys::{self, Pointer};
use crate::palette::Palette;

actions!(terminal, [Tab, BackTab, Interrupt]);

/// The terminal's name for key bindings.
const CONTEXT: &str = "Terminal";

/// Keeps the keys that move the focus elsewhere, or copy what's selected
/// elsewhere, for the program. Call it once, after what binds those.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", Tab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", BackTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-c", Interrupt, Some(CONTEXT)),
    ]);
}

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
    /// Where the grid was last drawn, to tell what the pointer is on.
    area: Bounds<Pixels>,
    cell: Size<Pixels>,
    selecting: bool,
    /// The button whose press the program was told of, so it hears of the
    /// release as well.
    reported: Option<MouseButton>,
    /// The row and column the program last heard of.
    reported_at: Option<(usize, usize)>,
    /// Turns of the wheel that don't make a whole line yet.
    turned: Pixels,
    frame_timeout: Option<Task<()>>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    pub fn new(appearance: Appearance, cx: &mut Context<Self>) -> Self {
        Self {
            emulator: Emulator::default(),
            appearance,
            focus: cx.focus_handle(),
            area: Bounds::default(),
            cell: size(px(8.), LINE_HEIGHT),
            selecting: false,
            reported: None,
            reported_at: None,
            turned: px(0.),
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

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let page = i32::from(self.emulator.size().rows);
        if keys::is_paste(keystroke) {
            self.paste(cx);
        } else if keys::is_copy(keystroke) {
            // A press in the terminal clears what's selected elsewhere, so
            // that's the newer of the two.
            let elsewhere = TextSelection::selected_text(window, cx);
            if elsewhere.is_empty() {
                self.copy(cx);
            } else {
                cx.write_to_clipboard(ClipboardItem::new_string(elsewhere));
            }
        } else if keystroke.modifiers.shift && keystroke.key == "pageup" {
            self.emulator.scroll(page);
        } else if keystroke.modifiers.shift && keystroke.key == "pagedown" {
            self.emulator.scroll(-page);
        } else if let Some(bytes) = keys::encode(keystroke, self.emulator.mode()) {
            self.type_in(bytes, cx);
        } else {
            return;
        }
        cx.notify();
        cx.stop_propagation();
    }

    /// Sends what the user entered, and shows where it goes.
    fn type_in(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.emulator.clear_selection();
        self.emulator.scroll_to_end();
        self.send(bytes, cx);
        cx.notify();
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.emulator.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        self.paste_item(cx.read_from_clipboard(), cx);
    }

    fn paste_item(&mut self, item: Option<ClipboardItem>, cx: &mut Context<Self>) {
        if let Some(text) = item.and_then(|item| item.text()) {
            self.type_in(keys::encode_paste(&text, self.emulator.mode()), cx);
        }
    }

    /// What the pointer is on. Outside the grid, the nearest place in it.
    fn place(&self, position: Point<Pixels>) -> Place {
        let inside = position - self.area.origin;
        let column = (inside.x / self.cell.width).max(0.);
        Place {
            row: (inside.y / self.cell.height).max(0.) as usize,
            column: column as usize,
            in_right_half: column.fract() >= 0.5,
        }
    }

    /// Tells the program what the pointer did, if it asked for that. Shift
    /// keeps the mouse for selecting, as in other terminals.
    fn report(
        &mut self,
        pointer: Pointer,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let mode = self.emulator.mode();
        if modifiers.shift || !keys::wants_pointer(pointer, mode) {
            return false;
        }
        let place = self.place(position);
        let size = self.emulator.size();
        let row = place.row.min(usize::from(size.rows) - 1);
        let column = place.column.min(usize::from(size.columns) - 1);
        let is_move = matches!(pointer, Pointer::Moved(_));
        // Moving within a character is nothing new.
        if !is_move || self.reported_at != Some((row, column)) {
            self.reported_at = Some((row, column));
            self.send(
                keys::encode_pointer(pointer, modifiers, row, column, mode),
                cx,
            );
        }
        true
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let pressed = Pointer::Pressed(event.button);
        if self.report(pressed, event.position, &event.modifiers, cx) {
            self.reported = Some(event.button);
            self.emulator.clear_selection();
            cx.notify();
            // The menu isn't for a click that's the program's.
            cx.stop_propagation();
            return;
        }
        match event.button {
            MouseButton::Left => {}
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            MouseButton::Middle => return self.paste_item(cx.read_from_primary(), cx),
            _ => return,
        }
        // Or the window would select what's elsewhere along with it.
        cx.stop_propagation();
        let place = self.place(event.position);
        // Without a selection to extend, Shift only keeps it from the program.
        if event.modifiers.shift && self.emulator.selected_text().is_some() {
            self.emulator.extend_selection(place);
        } else {
            self.emulator.start_selection(place, event.click_count);
        }
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(button) = self.reported
            && event.pressed_button != Some(button)
        {
            // The button was let go outside the window.
            self.reported = None;
            self.report(
                Pointer::Released(button),
                event.position,
                &event.modifiers,
                cx,
            );
        }
        if !self.selecting {
            let moved = Pointer::Moved(self.reported);
            self.report(moved, event.position, &event.modifiers, cx);
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was let go outside the window.
            self.selecting = false;
            return;
        }
        // Dragging past an edge brings more into view.
        if event.position.y < self.area.top() {
            self.emulator.scroll(1);
        } else if event.position.y > self.area.bottom() {
            self.emulator.scroll(-1);
        }
        self.emulator.extend_selection(self.place(event.position));
        cx.notify();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.reported == Some(event.button) {
            self.reported = None;
            // Shift may be down by now, but the press was the program's.
            let modifiers = Modifiers {
                shift: false,
                ..event.modifiers
            };
            self.report(
                Pointer::Released(event.button),
                event.position,
                &modifiers,
                cx,
            );
            return;
        }
        if event.button != MouseButton::Left || !std::mem::take(&mut self.selecting) {
            return;
        }
        match self.emulator.selected_text() {
            // Linux keeps selected text ready for the middle button.
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            Some(text) => cx.write_to_primary(ClipboardItem::new_string(text)),
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            Some(_) => {}
            None => self.emulator.clear_selection(),
        }
        cx.notify();
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.turned += event.delta.pixel_delta(self.cell.height).y;
        let lines = (self.turned / self.cell.height).trunc();
        if lines == 0. {
            return;
        }
        self.turned -= self.cell.height * lines;
        let lines = lines as i32;
        let place = self.place(event.position);
        match keys::encode_wheel(lines, place.row, place.column, self.emulator.mode()) {
            Some(bytes) => self.send(bytes, cx),
            None => self.emulator.scroll(lines),
        }
        cx.notify();
        cx.stop_propagation();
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
            let selected = content
                .selection
                .is_some_and(|selection| selection.contains(indexed.point));
            let columns = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            if filled {
                frame.fill(row, column, columns, background);
            }
            if selected {
                frame.select(row, column, columns);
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
        // Out of view when the user has scrolled back.
        let visible = cursor.point.line.0 + offset < i32::from(self.emulator.size().rows);
        frame.cursor = (visible && cursor.shape != CursorShape::Hidden).then(|| Cursor {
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
        let selection_color = self.appearance.palette.selection;
        let has_selection = self.emulator.selected_text().is_some();
        let view = cx.entity();
        let font_family = self.appearance.font_family.clone();
        div()
            .id("terminal")
            .test_support()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Tab, _, cx| {
                this.type_in(b"\t".to_vec(), cx);
            }))
            .on_action(cx.listener(|this, _: &BackTab, _, cx| {
                this.type_in(b"\x1b[Z".to_vec(), cx);
            }))
            .on_action(cx.listener(|this, _: &Interrupt, _, cx| {
                this.type_in(b"\x03".to_vec(), cx);
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .map(|mut terminal| {
                for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
                    terminal = terminal
                        .on_mouse_up(button, cx.listener(Self::on_mouse_up))
                        .on_mouse_up_out(button, cx.listener(Self::on_mouse_up));
                }
                terminal
            })
            .on_scroll(cx.listener(Self::on_scroll))
            .size_full()
            .overflow_hidden()
            .p(PADDING)
            .bg(self.appearance.palette.background)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let cell = cell_size(font_family, window);
                        this.update(cx, |this, cx| {
                            this.area = bounds;
                            this.cell = cell;
                            this.fit(bounds.size, cell, cx);
                            (this.frame(cell, window), cell)
                        })
                    },
                    move |bounds, (frame, cell), window, cx| {
                        let focused = focus.is_focused(window);
                        frame.paint(
                            bounds,
                            cell,
                            (cursor_color, selection_color),
                            focused,
                            window,
                            cx,
                        );
                    },
                )
                .size_full(),
            )
            .context_menu(move |menu, _, _| {
                let (copy, paste) = (view.clone(), view.clone());
                menu.item(
                    PopupMenuItem::new("Copy")
                        .disabled(!has_selection)
                        .on_click(move |_, _, cx| copy.update(cx, |view, cx| view.copy(cx))),
                )
                .item(
                    PopupMenuItem::new("Paste")
                        .on_click(move |_, _, cx| paste.update(cx, |view, cx| view.paste(cx))),
                )
            })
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
    selected: Vec<(i32, usize, usize)>,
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

    fn select(&mut self, row: i32, column: usize, columns: usize) {
        match self.selected.last_mut() {
            Some((last_row, start, count)) if *last_row == row && *start + *count == column => {
                *count += columns;
            }
            _ => self.selected.push((row, column, columns)),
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
        (cursor_color, selection_color): (Hsla, Hsla),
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
        for (row, column, columns) in self.selected {
            let area = size(cell.width * columns as f32, cell.height);
            let area = Bounds::new(position(row, column), area);
            window.paint_quad(fill(area, selection_color));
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

#[cfg(test)]
mod tests {
    use gpui_kit::base::{SelectableText, TextSelectionLayer};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext, black, white};

    use super::*;

    /// Text that can be selected, and a terminal below it.
    struct Page(Entity<TerminalView>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = SelectableText::new("text", "elsewhere").in_paint_order();
            div()
                .size_full()
                .child(TextSelectionLayer)
                .child(div().h(px(100.)).child(text))
                .child(div().h(px(200.)).child(self.0.clone()))
        }
    }

    fn page(cx: &mut TestAppContext) -> (Entity<TerminalView>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
        });
        let (page, cx) = cx.add_window_view(|_, cx| {
            let appearance = Appearance {
                palette: Palette::light(black(), white()),
                font_family: "monospace".into(),
            };
            Page(cx.new(|cx| TerminalView::new(appearance, cx)))
        });
        let terminal = page.read_with(cx, |page, _| page.0.clone());
        terminal.update(cx, |terminal, cx| {
            terminal.feed(b"first line\r\nsecond line\r\n", cx);
        });
        cx.run_until_parked();
        (terminal, cx)
    }

    fn drag(places: [Point<Pixels>; 2], modifiers: Modifiers, cx: &mut VisualTestContext) {
        let [from, to] = places;
        let button = MouseButton::Left;
        cx.simulate_mouse_down(from, button, modifiers);
        // In small steps, as the terminal only hears of those on it.
        for step in 1..=20 {
            let place = from + (to - from) * (step as f32 / 20.);
            cx.simulate_mouse_move(place, button, modifiers);
        }
        cx.simulate_mouse_up(to, button, modifiers);
    }

    fn selected_elsewhere(cx: &mut VisualTestContext) -> String {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            TextSelection::selected_text(window, cx)
        })
    }

    /// Where a row of the terminal starts.
    fn row(terminal: &Entity<TerminalView>, index: f32, cx: &VisualTestContext) -> Point<Pixels> {
        let area = terminal.read_with(cx, |terminal, _| terminal.area);
        area.origin + point(px(1.), LINE_HEIGHT * (index + 0.5))
    }

    #[gpui_kit::test]
    fn dragging_out_of_the_terminal_selects_nothing_elsewhere(cx: &mut TestAppContext) {
        let (terminal, cx) = page(cx);
        let from = row(&terminal, 1., cx) + point(px(40.), px(0.));
        drag([from, point(px(1.), px(5.))], Modifiers::default(), cx);

        assert_eq!(selected_elsewhere(cx), "");
        let selected = terminal.read_with(cx, |terminal, _| terminal.emulator.selected_text());
        assert!(selected.is_some_and(|text| text.ends_with("\nsecon")));
    }

    #[gpui_kit::test]
    fn the_terminal_s_selection_replaces_the_one_elsewhere(cx: &mut TestAppContext) {
        for modifiers in [Modifiers::default(), Modifiers::shift()] {
            let (terminal, cx) = page(cx);
            let text = [point(px(1.), px(5.)), point(px(300.), px(5.))];
            drag(text, Modifiers::default(), cx);
            assert_eq!(selected_elsewhere(cx), "elsewhere");

            let from = row(&terminal, 0., cx);
            drag([from, from + point(px(300.), px(0.))], modifiers, cx);
            assert_eq!(selected_elsewhere(cx), "", "with {modifiers:?}");
            let copy = if cfg!(target_os = "macos") {
                "cmd-c"
            } else {
                "ctrl-shift-c"
            };
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            cx.simulate_keystrokes(copy);
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some("first line"), "with {modifiers:?}");
        }
    }
}
