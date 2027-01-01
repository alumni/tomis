//! Terminal state: bytes in, cells and replies out. No UI.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::viewport_to_point;
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::Processor;

const SCROLLBACK_LINES: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub columns: u16,
    pub rows: u16,
}

impl Default for GridSize {
    fn default() -> Self {
        Self {
            columns: 80,
            rows: 24,
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

/// A place in the visible part of the terminal, counted from its top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub row: usize,
    pub column: usize,
    /// Selecting starts and ends between characters, whichever is nearer.
    pub in_right_half: bool,
}

/// Collects what the terminal reports while it processes output.
#[derive(Clone, Default)]
pub(crate) struct EventQueue(Arc<Mutex<Vec<Event>>>);

impl EventQueue {
    fn take(&self) -> Vec<Event> {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EventListener for EventQueue {
    fn send_event(&self, event: Event) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

pub struct Emulator {
    term: Term<EventQueue>,
    parser: Processor,
    events: EventQueue,
    size: GridSize,
    /// What the program calls the terminal, if it has said.
    title: Option<String>,
}

impl Default for Emulator {
    fn default() -> Self {
        Self::new(GridSize::default())
    }
}

impl Emulator {
    pub fn new(size: GridSize) -> Self {
        let events = EventQueue::default();
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            // Programs in a container must not touch the user's clipboard.
            osc52: Osc52::Disabled,
            ..Default::default()
        };
        Self {
            term: Term::new(config, &size, events.clone()),
            parser: Processor::new(),
            events,
            size,
            title: None,
        }
    }

    /// Processes output and returns the terminal's replies, such as cursor
    /// position reports, which must be sent back as input.
    #[must_use]
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.parser.advance(&mut self.term, bytes);
        self.replies()
    }

    /// When a program holds back drawing until it finishes a frame, the time
    /// at which to stop waiting for it.
    pub fn frame_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Draws a held back frame.
    #[must_use]
    pub fn finish_frame(&mut self) -> Vec<u8> {
        self.parser.stop_sync(&mut self.term);
        self.replies()
    }

    fn replies(&mut self) -> Vec<u8> {
        let mut replies = Vec::new();
        for event in self.events.take() {
            match event {
                Event::PtyWrite(text) => replies.extend(text.into_bytes()),
                Event::TextAreaSizeRequest(format) => {
                    let size = WindowSize {
                        num_lines: self.size.rows,
                        num_cols: self.size.columns,
                        cell_width: 0,
                        cell_height: 0,
                    };
                    replies.extend(format(size).into_bytes());
                }
                Event::Title(title) => self.title = Some(title).filter(|title| !title.is_empty()),
                Event::ResetTitle => self.title = None,
                _ => {}
            }
        }
        replies
    }

    /// Returns whether the size changed.
    pub fn resize(&mut self, size: GridSize) -> bool {
        if size == self.size {
            return false;
        }
        self.size = size;
        self.term.resize(size);
        true
    }

    /// The name the program gave the terminal. Shells put the folder there.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub(crate) fn term(&self) -> &Term<EventQueue> {
        &self.term
    }

    /// Moves through earlier output, up for more than 0.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_end(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Whether the latest output is out of view.
    pub fn is_scrolled_back(&self) -> bool {
        self.term.grid().display_offset() > 0
    }

    /// Starts to select at a place in the view: characters, or whole words or
    /// lines after two or three clicks.
    pub fn start_selection(&mut self, place: Place, clicks: usize) {
        let kind = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let (point, side) = self.locate(place);
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn extend_selection(&mut self, place: Place) {
        let (point, side) = self.locate(place);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    fn locate(&self, place: Place) -> (Point, Side) {
        let row = place.row.min(usize::from(self.size.rows) - 1);
        let column = place.column.min(usize::from(self.size.columns) - 1);
        let offset = self.term.grid().display_offset();
        let side = if place.in_right_half {
            Side::Right
        } else {
            Side::Left
        };
        (
            viewport_to_point(offset, Point::new(row, Column(column))),
            side,
        )
    }

    /// The visible text, one line per row without trailing blanks.
    pub fn visible_text(&self) -> String {
        let mut lines = vec![String::new(); self.size.rows.into()];
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        for cell in content.display_iter {
            if let Some(line) = usize::try_from(cell.point.line.0 + offset)
                .ok()
                .and_then(|row| lines.get_mut(row))
            {
                line.push(cell.c);
            }
        }
        let lines: Vec<_> = lines.iter().map(|line| line.trim_end()).collect();
        lines.join("\n").trim_end().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_names_the_terminal() {
        let mut emulator = Emulator::default();
        assert_eq!(emulator.title(), None);
        assert!(emulator.feed(b"\x1b]0;~/shop\x07").is_empty());
        assert_eq!(emulator.title(), Some("~/shop"));
        assert!(emulator.feed(b"\x1b]2;vim\x1b\\").is_empty());
        assert_eq!(emulator.title(), Some("vim"));
        assert!(emulator.feed(b"\x1b]2;\x07").is_empty());
        assert_eq!(emulator.title(), None);
    }

    #[test]
    fn output_is_laid_out_on_the_grid() {
        let mut emulator = Emulator::default();
        assert!(emulator.feed(b"one\r\ntwo\x1b[1;1HO").is_empty());
        assert_eq!(emulator.visible_text(), "One\ntwo");
    }

    #[test]
    fn a_character_split_across_chunks_survives() {
        let mut emulator = Emulator::default();
        let bytes = "é".as_bytes();
        let _ = emulator.feed(&bytes[..1]);
        let _ = emulator.feed(&bytes[1..]);
        assert_eq!(emulator.visible_text(), "é");
    }

    #[test]
    fn a_cursor_position_request_is_answered() {
        let mut emulator = Emulator::default();
        assert_eq!(emulator.feed(b"ab\x1b[6n"), b"\x1b[1;3R");
    }

    #[test]
    fn a_size_request_reports_the_current_size() {
        let mut emulator = Emulator::default();
        emulator.resize(GridSize {
            columns: 100,
            rows: 30,
        });
        assert_eq!(emulator.feed(b"\x1b[18t"), b"\x1b[8;30;100t");
    }

    #[test]
    fn clipboard_requests_from_the_container_are_ignored() {
        let mut emulator = Emulator::default();
        assert!(
            emulator
                .feed(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;?\x07")
                .is_empty()
        );
    }

    #[test]
    fn a_held_back_frame_is_drawn_once_finished() {
        let mut emulator = Emulator::default();
        let _ = emulator.feed(b"\x1b[?2026hdraft");
        assert!(emulator.frame_deadline().is_some());
        assert_eq!(emulator.visible_text(), "");
        let _ = emulator.finish_frame();
        assert_eq!(emulator.visible_text(), "draft");
    }

    fn place(row: usize, column: usize) -> Place {
        Place {
            row,
            column,
            in_right_half: false,
        }
    }

    #[test]
    fn earlier_output_can_be_scrolled_to_and_selected() {
        let mut emulator = Emulator::new(GridSize {
            columns: 20,
            rows: 3,
        });
        let _ = emulator.feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        assert_eq!(emulator.visible_text(), "three\nfour\nfive");
        emulator.scroll(2);
        assert!(emulator.is_scrolled_back());
        assert_eq!(emulator.visible_text(), "one\ntwo\nthree");

        emulator.start_selection(place(0, 1), 1);
        emulator.extend_selection(place(1, 2));
        assert_eq!(emulator.selected_text().as_deref(), Some("ne\ntw"));
        emulator.scroll_to_end();
        assert!(!emulator.is_scrolled_back());
        assert_eq!(emulator.selected_text().as_deref(), Some("ne\ntw"));
        emulator.clear_selection();
        assert_eq!(emulator.selected_text(), None);
    }

    #[test]
    fn more_clicks_select_words_and_lines() {
        let mut emulator = Emulator::default();
        let _ = emulator.feed(b"cat /etc/hosts now");
        emulator.start_selection(place(0, 6), 2);
        assert_eq!(emulator.selected_text().as_deref(), Some("/etc/hosts"));
        emulator.start_selection(place(0, 6), 3);
        assert_eq!(
            emulator.selected_text().as_deref(),
            Some("cat /etc/hosts now\n")
        );
        // A click alone selects nothing.
        emulator.start_selection(place(0, 6), 1);
        assert_eq!(emulator.selected_text(), None);
    }

    #[test]
    fn resizing_to_the_same_size_is_not_a_change() {
        let mut emulator = Emulator::default();
        assert!(!emulator.resize(GridSize::default()));
        assert!(emulator.resize(GridSize {
            columns: 40,
            rows: 10
        }));
    }
}
