//! Terminal state: bytes in, cells and replies out. No UI.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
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

    pub fn size(&self) -> GridSize {
        self.size
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub(crate) fn term(&self) -> &Term<EventQueue> {
        &self.term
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
