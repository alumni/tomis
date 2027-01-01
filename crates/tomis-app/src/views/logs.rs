//! What containers print, updated as it's written. Several can be read
//! together, in the order of time.

use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, App, Context, Entity, HighlightStyle, Hsla, ListHorizontalSizingBehavior, Render,
    SharedString, StyledText, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, div,
    px, rgb, uniform_list,
};
use jiff::Timestamp;
use tomis_engine::{Engine, LogLine};

use crate::{format, runtime};

/// How much of the past to ask for.
const TAIL: usize = 2_000;
/// Older lines are dropped beyond this many.
const LIMIT: usize = 20_000;
/// How long to wait before asking again after the output ended or failed.
const REOPEN: Duration = Duration::from_secs(2);

/// Names longer than this are cut off.
const LONGEST_LABEL: usize = 24;

/// A container to read from.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub container: String,
    /// Tells its lines from those of others.
    pub label: SharedString,
    /// Whether more output can come.
    pub running: bool,
}

struct Line {
    /// The number of its feed.
    feed: usize,
    time: SharedString,
    text: SharedString,
    /// What the lines of several containers are sorted by. Engines write times
    /// in more than one way, so the text wouldn't do.
    moment: Timestamp,
}

/// The most recent lines, and which of them are shown.
#[derive(Default)]
struct Buffer {
    lines: VecDeque<Line>,
    /// How many lines were dropped so far. Lines are numbered from the first
    /// that ever arrived, so their numbers stay valid when others are dropped.
    dropped: usize,
    query: String,
    /// The feeds to show, if not all.
    feeds: Option<BTreeSet<usize>>,
    matches: VecDeque<usize>,
}

impl Buffer {
    /// Adds lines after the others, or between them if that's their place.
    fn push(&mut self, mut lines: Vec<Line>, limit: usize) {
        // The lines of one container come in the order they should have.
        let is_mixed = |line: &Line| self.lines.iter().any(|other| other.feed != line.feed);
        let is_mixed = lines.first().is_some_and(is_mixed);
        if is_mixed {
            lines.sort_by_key(|line| line.moment);
        }
        let last = self.lines.back().map(|line| line.moment);
        let first = lines.first().map(|line| line.moment);
        let is_late = is_mixed && first < last;
        for line in lines {
            if !is_late && self.is_shown(&line) {
                self.matches.push_back(self.dropped + self.lines.len());
            }
            self.lines.push_back(line);
        }
        if is_late {
            let lines = self.lines.make_contiguous();
            lines.sort_by_key(|line| line.moment);
        }
        let surplus = self.lines.len().saturating_sub(limit);
        self.lines.drain(..surplus);
        self.dropped += surplus;
        if is_late {
            self.look_again();
        }
        while self
            .matches
            .front()
            .is_some_and(|&number| number < self.dropped)
        {
            self.matches.pop_front();
        }
    }

    /// Forgets what one container printed.
    fn clear(&mut self, feed: usize) {
        self.lines.retain(|line| line.feed != feed);
        self.look_again();
    }

    fn search(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.look_again();
    }

    fn show(&mut self, feeds: Option<BTreeSet<usize>>) {
        if self.feeds != feeds {
            self.feeds = feeds;
            self.look_again();
        }
    }

    fn is_shown(&self, line: &Line) -> bool {
        let feeds = self.feeds.as_ref();
        feeds.is_none_or(|feeds| feeds.contains(&line.feed))
            && find(&line.text, &self.query, 0).is_some()
    }

    fn look_again(&mut self) {
        self.matches = (self.dropped..)
            .zip(&self.lines)
            .filter(|(_, line)| self.is_shown(line))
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

    /// What's shown, each line with the label of its feed if there are any.
    fn text(&self, labels: &[SharedString]) -> String {
        self.rows().fold(String::new(), |mut text, line| {
            if let Some(label) = labels.get(line.feed) {
                text.push_str(label);
                text.push_str(" | ");
            }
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

/// Reads from one container.
struct Feed {
    source: Source,
    error: Option<SharedString>,
    loaded: bool,
    /// When its last line was written, for those that don't say.
    last: Timestamp,
    /// `None` once the output has ended.
    stream: Option<Task<()>>,
}

pub struct LogView {
    engine: Engine,
    /// Those of containers that are gone stay, and so do their lines.
    feeds: Vec<Feed>,
    /// Whether lines say which container they come from.
    is_labelled: bool,
    /// The labels to show. All if there are none.
    chosen: BTreeSet<SharedString>,
    buffer: Buffer,
    show_times: bool,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _search: Subscription,
}

impl LogView {
    /// Reads from one container.
    pub fn of_one(
        engine: Engine,
        container: String,
        running: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = Source {
            container,
            label: SharedString::default(),
            running,
        };
        let mut view = Self::new(engine, vec![source], window, cx);
        view.is_labelled = false;
        view
    }

    pub fn new(
        engine: Engine,
        sources: Vec<Source>,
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
            feeds: Vec::new(),
            is_labelled: true,
            chosen: BTreeSet::new(),
            buffer: Buffer::default(),
            show_times: false,
            search,
            scroll: UniformListScrollHandle::new(),
            _search: subscription,
        };
        view.set_sources(sources, cx);
        view
    }

    /// Picks up the output again when a stopped container starts.
    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        let mut sources: Vec<_> = self.feeds.iter().map(|feed| feed.source.clone()).collect();
        for source in &mut sources {
            source.running = running;
        }
        self.set_sources(sources, cx);
    }

    /// Reads from these from now on. A container's output is picked up again
    /// when it starts.
    pub fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        for feed in &mut self.feeds {
            let mut others = sources.iter();
            if !others.any(|source| source.container == feed.source.container) {
                feed.source.running = false;
                feed.stream = None;
            }
        }
        // All of them together should leave room for what's new.
        let tail = TAIL.min(LIMIT / 2 / sources.len().max(1));
        for source in sources {
            let mut feeds = self.feeds.iter();
            let known = feeds.position(|feed| feed.source.container == source.container);
            let running = source.running;
            let number = known.unwrap_or(self.feeds.len());
            match self.feeds.get_mut(number) {
                Some(feed) => feed.source = source,
                None => self.feeds.push(Feed {
                    source,
                    error: None,
                    loaded: false,
                    last: Timestamp::MIN,
                    stream: None,
                }),
            }
            // What a stopped one has printed is read once.
            let needs_reading = running || known.is_none();
            if needs_reading && self.feeds[number].stream.is_none() {
                self.feeds[number].stream = Some(Self::open(number, tail, cx));
            }
        }
        self.show_chosen();
        cx.notify();
    }

    fn open(number: usize, tail: usize, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while Self::read(&this, number, tail, cx).await {
                // The container may be restarting, or the engine unreachable.
                cx.background_executor().timer(REOPEN).await;
                let running = this.update(cx, |this, cx| {
                    let feed = &mut this.feeds[number];
                    if !feed.source.running {
                        feed.stream = None;
                        cx.notify();
                    }
                    feed.source.running
                });
                if !matches!(running, Ok(true)) {
                    return;
                }
            }
        })
    }

    /// Reads until the output ends or fails. Returns whether the view is still
    /// there to try again.
    async fn read(
        this: &WeakEntity<Self>,
        number: usize,
        tail: usize,
        cx: &mut gpui_kit::AsyncApp,
    ) -> bool {
        let Ok(mut output) = this.update(cx, |this, cx| {
            let container = &this.feeds[number].source.container;
            runtime::stream(cx, 64, this.engine.logs(container, tail))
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
                    this.buffer.clear(number);
                    this.feeds[number].error = None;
                }
                this.feeds[number].loaded = true;
                cx.notify();
                let mut lines = Vec::new();
                let mut goes_on = true;
                for batch in batches {
                    match batch {
                        Ok(batch) => lines.extend(batch),
                        Err(error) => {
                            this.feeds[number].error = Some(error.to_string().into());
                            goes_on = false;
                            break;
                        }
                    }
                }
                this.add(number, lines);
                goes_on
            });
            match going_on {
                Ok(true) => {}
                Ok(false) => return true,
                Err(_) => return false,
            }
        }
        this.update(cx, |this, cx| {
            this.feeds[number].loaded = true;
            cx.notify();
        })
        .is_ok()
    }

    /// Follows the output, unless the user has scrolled up to read.
    fn add(&mut self, number: usize, lines: Vec<LogLine>) {
        let following = self.is_at_end();
        // Dropping lines would move what's being read.
        let limit = if following { LIMIT } else { 2 * LIMIT };
        let feed = &mut self.feeds[number];
        let lines = lines.into_iter().map(|line| {
            feed.last = line.timestamp.parse().unwrap_or(feed.last);
            Line {
                feed: number,
                time: line.timestamp.into(),
                text: line.text.into(),
                moment: feed.last,
            }
        });
        let lines = lines.collect();
        self.buffer.push(lines, limit);
        if following {
            self.scroll.scroll_to_bottom();
        }
    }

    /// The label of each feed, or nothing if they have none.
    fn labels(&self) -> Vec<SharedString> {
        let feeds = self.feeds.iter().filter(|_| self.is_labelled);
        feeds.map(|feed| feed.source.label.clone()).collect()
    }

    /// Shows the lines of one label, or doesn't any more.
    fn toggle(&mut self, label: &SharedString, cx: &mut Context<Self>) {
        if !self.chosen.remove(label) {
            self.chosen.insert(label.clone());
        }
        self.show_chosen();
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn show_all(&mut self, cx: &mut Context<Self>) {
        self.chosen.clear();
        self.show_chosen();
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn show_chosen(&mut self) {
        let feeds = self.feeds.iter().enumerate();
        // A label can go when its container does.
        self.chosen
            .retain(|label| self.feeds.iter().any(|feed| feed.source.label == *label));
        let feeds = feeds.filter(|(_, feed)| self.chosen.contains(&feed.source.label));
        let feeds = feeds.map(|(number, _)| number).collect();
        self.buffer.show((!self.chosen.is_empty()).then_some(feeds));
    }

    fn is_at_end(&self) -> bool {
        self.scroll.is_scrolled_to_end() != Some(false)
    }

    /// Picks whose lines are shown.
    fn picker(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let labels: BTreeSet<_> = self.labels().into_iter().collect();
        if labels.len() < 2 {
            return None;
        }
        let text: SharedString = match self.chosen.first() {
            None => "All services".into(),
            Some(only) if self.chosen.len() == 1 => only.clone(),
            Some(_) => format!("{} services", self.chosen.len()).into(),
        };
        let view = cx.entity().downgrade();
        Some(
            Button::new("log-services")
                .label(text)
                .icon(IconName::ListFilter)
                .small()
                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
                    let chosen = view.read_with(cx, |view, _| view.chosen.clone());
                    let chosen = chosen.unwrap_or_default();
                    let all = view.clone();
                    let menu = menu
                        .item(
                            PopupMenuItem::new("All services")
                                .checked(chosen.is_empty())
                                .on_click(move |_, _, cx| {
                                    all.update(cx, |view, cx| view.show_all(cx)).ok();
                                }),
                        )
                        .separator();
                    labels.iter().fold(menu, |menu, label| {
                        let (view, toggled) = (view.clone(), label.clone());
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(chosen.contains(label))
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |view, cx| view.toggle(&toggled, cx)).ok();
                                }),
                        )
                    })
                }),
        )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        h_flex()
            .flex_none()
            .px_4()
            .py_2()
            .gap_2()
            .child(
                div().w(px(280.)).min_w(px(100.)).child(
                    Input::new(&self.search)
                        .id("search-logs")
                        .aria_label("Search the logs")
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true)
                        .small(),
                ),
            )
            .children(self.picker(cx))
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
                        view.read_with(cx, |view, _| view.buffer.text(&view.labels()).into())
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
        let label = line.filter(|_| self.is_labelled).map(|line| {
            let label = self.feeds[line.feed].source.label.clone();
            div()
                .flex_none()
                .w(self.label_width())
                .truncate()
                .text_color(self.color(&label, cx))
                .child(label)
        });
        h_flex()
            .px_4()
            .gap_3()
            .whitespace_nowrap()
            .children(label)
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

    /// Enough for the longest, in letters that are all as wide.
    fn label_width(&self) -> gpui_kit::Rems {
        let labels = self.feeds.iter().map(|feed| &feed.source.label);
        let longest = labels.map(|label| label.chars().count()).max();
        gpui_kit::rems(longest.unwrap_or_default().min(LONGEST_LABEL) as f32 * 0.55)
    }

    /// The same for as long as the view exists.
    fn color(&self, label: &SharedString, cx: &App) -> Hsla {
        let mut seen = Vec::new();
        for feed in &self.feeds {
            if feed.source.label == *label {
                break;
            }
            if !seen.contains(&&feed.source.label) {
                seen.push(&feed.source.label);
            }
        }
        let (light, dark) = COLORS[seen.len() % COLORS.len()];
        rgb(if cx.theme().is_dark() { dark } else { light }).into()
    }

    /// What to say when there are no lines to show.
    fn notice(&self) -> Option<&'static str> {
        if self.buffer.len() > 0 {
            None
        } else if !self.buffer.query.is_empty() && !self.buffer.lines.is_empty() {
            Some("No lines match")
        } else if (self.feeds.iter()).any(|feed| feed.loaded || feed.source.running) {
            Some("No output yet")
        } else {
            Some("Loading…")
        }
    }
}

/// For light and dark backgrounds, checked for contrast against both. Red is
/// left out, as it would look like an error.
const COLORS: [(u32, u32); 5] = [
    (0x1a66c9, 0x6cb0ff),
    (0x0f7a4a, 0x5fd39a),
    (0x9a3fb5, 0xd79bf0),
    (0xa05a00, 0xf0b35a),
    (0x0b7285, 0x5cc8dc),
];

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.feeds.iter().find_map(|feed| {
            let error = feed.error.clone()?;
            Some(if self.is_labelled {
                format!("{}: {error}", feed.source.label).into()
            } else {
                error
            })
        });
        let notice = self.notice().filter(|_| error.is_none());
        v_flex()
            .size_full()
            .child(self.toolbar(cx))
            .children(error.map(|error: SharedString| {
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

    fn line(feed: usize, text: &str, time: &str) -> Line {
        Line {
            feed,
            time: time.to_owned().into(),
            text: text.to_owned().into(),
            moment: time.parse().expect("a time"),
        }
    }

    fn lines(range: Range<usize>) -> Vec<Line> {
        let time = "2026-12-30T00:12:44Z";
        range
            .map(|number| line(0, &format!("line {number}"), time))
            .collect()
    }

    #[test]
    fn old_lines_make_room_and_matches_stay_right() {
        let mut buffer = Buffer::default();
        buffer.push(lines(0..10), 10);
        buffer.search("LINE 1");
        assert_eq!(buffer.text(&[]), "line 1\n");
        buffer.push(lines(10..13), 10);
        assert_eq!(buffer.text(&[]), "line 10\nline 11\nline 12\n");
        buffer.search("");
        assert_eq!(buffer.len(), 10);
        assert_eq!(buffer.get(0).map(|line| line.text.as_ref()), Some("line 3"));
        assert_eq!(buffer.widest().map(|row| row >= 7), Some(true));
    }

    /// As two engines would write them.
    fn mixed() -> Buffer {
        let mut buffer = Buffer::default();
        let web = vec![
            line(0, "web 1", "2026-12-30T00:12:44.1Z"),
            line(0, "web 3", "2026-12-30T00:12:44.3Z"),
        ];
        let db = vec![
            line(1, "db 2", "2026-12-30T01:12:44.123456789+01:00"),
            line(1, "db 4", "2026-12-30T01:12:45+01:00"),
        ];
        buffer.push(web, 10);
        buffer.push(db, 10);
        buffer
    }

    #[test]
    fn lines_of_several_containers_are_in_the_order_of_time() {
        let mut buffer = mixed();
        assert_eq!(buffer.text(&[]), "web 1\ndb 2\nweb 3\ndb 4\n");
        let labels = ["web".into(), "db".into()];
        assert!(buffer.text(&labels).starts_with("web | web 1\ndb | db 2\n"));
        buffer.push(vec![line(0, "web 5", "2026-12-30T00:12:46Z")], 10);
        // Lines of the same moment stay in the order they came in.
        buffer.push(vec![line(1, "db 5", "2026-12-30T00:12:46Z")], 10);
        assert!(buffer.text(&[]).ends_with("db 4\nweb 5\ndb 5\n"));
        buffer.push(vec![line(1, "db 0", "2026-12-30T00:12:44Z")], 3);
        assert_eq!(buffer.text(&[]), "db 4\nweb 5\ndb 5\n");
    }

    #[test]
    fn some_containers_can_be_shown_and_started_over() {
        let mut buffer = mixed();
        buffer.show(Some([1].into()));
        assert_eq!(buffer.text(&[]), "db 2\ndb 4\n");
        buffer.push(vec![line(0, "web 5", "2026-12-30T00:12:46Z")], 10);
        buffer.push(vec![line(1, "db 6", "2026-12-30T00:12:47Z")], 10);
        assert_eq!(buffer.text(&[]), "db 2\ndb 4\ndb 6\n");
        buffer.search("4");
        assert_eq!(buffer.text(&[]), "db 4\n");
        buffer.search("");
        buffer.clear(1);
        assert_eq!(buffer.len(), 0);
        buffer.show(None);
        assert_eq!(buffer.text(&[]), "web 1\nweb 3\nweb 5\n");
    }

    #[test]
    fn every_match_in_a_line_is_marked() {
        assert_eq!(highlights("Été: Error, error", "error"), [7..12, 14..19]);
        assert_eq!(highlights("aaa bb aa", "aa"), [0..2, 7..9]);
        assert!(highlights("anything", "").is_empty());
        assert!(highlights("short", "much longer").is_empty());
    }
}
