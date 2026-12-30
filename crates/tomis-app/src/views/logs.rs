//! A container's output, updated as it's written.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, HighlightStyle, ListHorizontalSizingBehavior, Render, SharedString,
    StyledText, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, div, px,
    uniform_list,
};
use tomis_engine::{Engine, LogLine};

use crate::{format, runtime};

/// How much of the past to ask for.
const TAIL: usize = 2_000;
/// Older lines are dropped beyond this many.
const LIMIT: usize = 20_000;
/// How long to wait before asking again after the output ended or failed.
const REOPEN: Duration = Duration::from_secs(2);

struct Line {
    time: SharedString,
    text: SharedString,
}

/// The most recent lines, and which of them match the search.
#[derive(Default)]
struct Buffer {
    lines: VecDeque<Line>,
    /// How many lines were dropped so far. Lines are numbered from the first
    /// that ever arrived, so their numbers stay valid when others are dropped.
    dropped: usize,
    query: String,
    matches: VecDeque<usize>,
}

impl Buffer {
    fn push(&mut self, lines: impl IntoIterator<Item = LogLine>, limit: usize) {
        for line in lines {
            if find(&line.text, &self.query, 0).is_some() {
                self.matches.push_back(self.dropped + self.lines.len());
            }
            self.lines.push_back(Line {
                time: line.timestamp.into(),
                text: line.text.into(),
            });
        }
        let surplus = self.lines.len().saturating_sub(limit);
        self.lines.drain(..surplus);
        self.dropped += surplus;
        while self
            .matches
            .front()
            .is_some_and(|&number| number < self.dropped)
        {
            self.matches.pop_front();
        }
    }

    fn search(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.matches = (self.dropped..)
            .zip(&self.lines)
            .filter(|(_, line)| find(&line.text, query, 0).is_some())
            .map(|(number, _)| number)
            .collect();
    }

    /// How many lines are shown.
    fn len(&self) -> usize {
        self.matches.len()
    }

    fn get(&self, row: usize) -> Option<&Line> {
        self.lines.get(self.matches.get(row)? - self.dropped)
    }

    fn rows(&self) -> impl Iterator<Item = &Line> {
        (0..self.len()).filter_map(|row| self.get(row))
    }

    fn widest(&self) -> Option<usize> {
        let widest = self
            .rows()
            .enumerate()
            .max_by_key(|(_, line)| line.text.len());
        widest.map(|(row, _)| row)
    }

    fn text(&self) -> String {
        self.rows().fold(String::new(), |mut text, line| {
            text.push_str(&line.text);
            text.push('\n');
            text
        })
    }
}

/// Finds the query from a position on, ignoring the case of basic letters.
/// Any text is found at character boundaries only, as UTF-8 guarantees.
fn find(text: &str, query: &str, from: usize) -> Option<Range<usize>> {
    if query.is_empty() {
        return Some(from..from);
    }
    text.as_bytes()
        .get(from..)?
        .windows(query.len())
        .position(|part| part.eq_ignore_ascii_case(query.as_bytes()))
        .map(|start| from + start..from + start + query.len())
}

fn highlights(text: &str, query: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    if !query.is_empty() {
        while let Some(range) = find(
            text,
            query,
            found.last().map_or(0, |last: &Range<_>| last.end),
        ) {
            found.push(range);
        }
    }
    found
}

pub struct LogView {
    engine: Engine,
    container: String,
    /// Whether more output can come.
    running: bool,
    buffer: Buffer,
    error: Option<SharedString>,
    loaded: bool,
    show_times: bool,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// `None` once the output has ended.
    stream: Option<Task<()>>,
    _search: Subscription,
}

impl LogView {
    pub fn new(
        engine: Engine,
        container: String,
        running: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search the logs"));
        let subscription = cx.subscribe(&search, |this, search, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.buffer.search(&search.read(cx).value());
                this.scroll.scroll_to_bottom();
                cx.notify();
            }
        });
        let mut view = Self {
            engine,
            container,
            running,
            buffer: Buffer::default(),
            error: None,
            loaded: false,
            show_times: false,
            search,
            scroll: UniformListScrollHandle::new(),
            stream: None,
            _search: subscription,
        };
        view.open(cx);
        view
    }

    /// Picks up the output again when a stopped container starts.
    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        self.running = running;
        if running && self.stream.is_none() {
            self.open(cx);
        }
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        self.stream = Some(cx.spawn(async move |this, cx| {
            while Self::read(&this, cx).await {
                // The container may be restarting, or the engine unreachable.
                cx.background_executor().timer(REOPEN).await;
                let running = this.update(cx, |this, cx| {
                    if !this.running {
                        this.stream = None;
                        cx.notify();
                    }
                    this.running
                });
                if !matches!(running, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// Reads until the output ends or fails. Returns whether the view is still
    /// there to try again.
    async fn read(this: &WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp) -> bool {
        let Ok(mut output) = this.update(cx, |this, cx| {
            runtime::stream(cx, 64, this.engine.logs(&this.container, TAIL))
        }) else {
            return false;
        };
        let mut first = true;
        while let Some(batch) = output.next().await {
            // Whatever else has arrived is shown in the same frame.
            let mut batches = vec![batch];
            while batches.len() < 64
                && let Ok(batch) = output.try_recv()
            {
                batches.push(batch);
            }
            let going_on = this.update(cx, |this, cx| {
                // The engine starts again from the past, so it replaces
                // what's there.
                if batches[0].is_ok() && std::mem::take(&mut first) {
                    let query = std::mem::take(&mut this.buffer.query);
                    this.buffer = Buffer {
                        query,
                        ..Buffer::default()
                    };
                    this.error = None;
                }
                this.loaded = true;
                cx.notify();
                for batch in batches {
                    match batch {
                        Ok(lines) => this.add(lines),
                        Err(error) => {
                            this.error = Some(error.to_string().into());
                            return false;
                        }
                    }
                }
                true
            });
            match going_on {
                Ok(true) => {}
                Ok(false) => return true,
                Err(_) => return false,
            }
        }
        this.update(cx, |this, cx| {
            this.loaded = true;
            cx.notify();
        })
        .is_ok()
    }

    /// Follows the output, unless the user has scrolled up to read.
    fn add(&mut self, lines: Vec<LogLine>) {
        let following = self.is_at_end();
        // Dropping lines would move what's being read.
        let limit = if following { LIMIT } else { 2 * LIMIT };
        self.buffer.push(lines, limit);
        if following {
            self.scroll.scroll_to_bottom();
        }
    }

    fn is_at_end(&self) -> bool {
        self.scroll.is_scrolled_to_end() != Some(false)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        h_flex()
            .flex_none()
            .px_4()
            .py_2()
            .gap_2()
            .child(
                div().w(px(280.)).child(
                    Input::new(&self.search)
                        .id("search-logs")
                        .aria_label("Search the logs")
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true)
                        .small(),
                ),
            )
            .when(!self.buffer.query.is_empty(), |bar| {
                let found = self.buffer.len();
                bar.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(match found {
                            1 => "1 line".to_owned(),
                            _ => format!("{found} lines"),
                        }),
                )
            })
            .child(div().flex_1())
            .when(!self.is_at_end(), |bar| {
                bar.child(
                    Button::new("follow-logs")
                        .label("Jump to latest")
                        .icon(IconName::ArrowDown)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scroll.scroll_to_bottom();
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("log-times")
                    .label("Times")
                    .small()
                    .selected(self.show_times)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_times = !this.show_times;
                        cx.notify();
                    })),
            )
            .child(
                Clipboard::new("copy-logs")
                    .tooltip("Copy these lines")
                    .accessibility_label("Copy these lines")
                    .value_fn(move |_, cx| {
                        view.read_with(cx, |view, _| view.buffer.text().into())
                            .unwrap_or_default()
                    }),
            )
    }

    fn row(&self, row: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let line = self.buffer.get(row);
        let text = line.map(|line| line.text.clone()).unwrap_or_default();
        let style = HighlightStyle {
            background_color: Some(cx.theme().warning.opacity(0.35)),
            ..Default::default()
        };
        let found = highlights(&text, &self.buffer.query);
        let time = line
            .filter(|_| self.show_times)
            .map(|line| format::local(&line.time));
        h_flex()
            .px_4()
            .gap_3()
            .whitespace_nowrap()
            .children(time.map(|time| {
                div()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(time)
            }))
            .child(
                StyledText::new(text)
                    .with_highlights(found.into_iter().map(|range| (range, style))),
            )
    }

    /// What to say when there are no lines to show.
    fn notice(&self) -> Option<&'static str> {
        if self.buffer.len() > 0 {
            None
        } else if !self.buffer.query.is_empty() && !self.buffer.lines.is_empty() {
            Some("No lines match")
        } else if self.loaded || self.running {
            Some("No output yet")
        } else {
            Some("Loading…")
        }
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notice = self.notice().filter(|_| self.error.is_none());
        v_flex()
            .size_full()
            .child(self.toolbar(cx))
            .children(self.error.clone().map(|error| {
                div()
                    .px_4()
                    .py_1()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .children(notice.map(|notice| {
                div()
                    .px_4()
                    .py_1()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(notice)
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_sm()
                    .child(
                        uniform_list(
                            "log-lines",
                            self.buffer.len(),
                            cx.processor(|this, rows: Range<usize>, _, cx| {
                                rows.map(|row| this.row(row, cx)).collect::<Vec<_>>()
                            }),
                        )
                        .size_full()
                        .with_width_from_item(self.buffer.widest())
                        .with_horizontal_sizing_behavior(
                            ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .track_scroll(&self.scroll),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(range: Range<usize>) -> impl Iterator<Item = LogLine> {
        range.map(|number| LogLine {
            is_error: false,
            timestamp: String::new(),
            text: format!("line {number}"),
        })
    }

    #[test]
    fn old_lines_make_room_and_matches_stay_right() {
        let mut buffer = Buffer::default();
        buffer.push(lines(0..10), 10);
        buffer.search("LINE 1");
        assert_eq!(buffer.text(), "line 1\n");
        buffer.push(lines(10..13), 10);
        assert_eq!(buffer.text(), "line 10\nline 11\nline 12\n");
        buffer.search("");
        assert_eq!(buffer.len(), 10);
        assert_eq!(buffer.get(0).map(|line| line.text.as_ref()), Some("line 3"));
        assert_eq!(buffer.widest().map(|row| row >= 7), Some(true));
    }

    #[test]
    fn every_match_in_a_line_is_marked() {
        assert_eq!(highlights("Été: Error, error", "error"), [7..12, 14..19]);
        assert_eq!(highlights("aaa bb aa", "aa"), [0..2, 7..9]);
        assert!(highlights("anything", "").is_empty());
        assert!(highlights("short", "much longer").is_empty());
    }
}
