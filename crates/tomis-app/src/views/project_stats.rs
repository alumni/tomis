//! What the containers of a project use right now, and all of them together.

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, Pixels, Render, SharedString, Subscription, Window, div, px,
};
use tomis_engine::Engine;
use tomis_engine::stats::{Rates, Usage};

use super::facts;
use super::stats::{UsageFeed, bytes, percent, speed};

/// Room for all columns. In a small window they can be scrolled to.
const LEAST_WIDTH: Pixels = px(720.);

const COLUMNS: [&str; 6] = [
    "CPU",
    "Memory",
    "Network in",
    "Network out",
    "Disk read",
    "Disk written",
];

/// A running container, and what it's called here.
#[derive(Clone, PartialEq)]
pub struct Measured {
    pub container: String,
    pub label: SharedString,
}

pub struct ProjectStats {
    engine: Engine,
    feeds: Vec<(Measured, Entity<UsageFeed>, Subscription)>,
}

impl ProjectStats {
    pub fn new(engine: Engine, containers: Vec<Measured>, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            engine,
            feeds: Vec::new(),
        };
        view.set_containers(containers, cx);
        view
    }

    /// Measures these, and no others.
    pub fn set_containers(&mut self, containers: Vec<Measured>, cx: &mut Context<Self>) {
        if containers.iter().eq(self.feeds.iter().map(|(one, ..)| one)) {
            return;
        }
        let mut old = std::mem::take(&mut self.feeds);
        for measured in containers {
            let mut known = old.iter();
            let known = known.position(|(one, ..)| one.container == measured.container);
            let (feed, subscription) = match known {
                Some(index) => {
                    let (_, feed, subscription) = old.swap_remove(index);
                    (feed, subscription)
                }
                None => {
                    let (engine, id) = (self.engine.clone(), measured.container.clone());
                    let feed = cx.new(|cx| UsageFeed::new(engine, id, true, cx));
                    let subscription = cx.observe(&feed, |_, _, cx| cx.notify());
                    (feed, subscription)
                }
            };
            self.feeds.push((measured, feed, subscription));
        }
        cx.notify();
    }
}

/// All of them together, as far as they've been measured.
fn total<'a>(usages: impl Iterator<Item = &'a Usage>) -> Option<Usage> {
    usages.copied().reduce(|a, b| Usage {
        time: a.time.max(b.time),
        memory: a.memory + b.memory,
        // They may share what there is, so adding would say too much.
        memory_limit: None,
        rates: match (a.rates, b.rates) {
            (Some(a), Some(b)) => Some(Rates {
                cpu: a.cpu + b.cpu,
                received: a.received + b.received,
                sent: a.sent + b.sent,
                read: a.read + b.read,
                written: a.written + b.written,
            }),
            (a, b) => a.or(b),
        },
    })
}

/// What the columns say. An ellipsis stands for what isn't known yet.
fn cells(usage: Option<&Usage>) -> [String; COLUMNS.len()] {
    let rates = usage.and_then(|usage| usage.rates);
    let rate = |show: fn(f64) -> String, value: fn(&Rates) -> f64| {
        let value = rates.as_ref().map(value);
        value.map_or_else(|| "…".to_owned(), show)
    };
    [
        rate(percent, |rates| rates.cpu),
        usage.map_or_else(|| "…".to_owned(), |usage| bytes(usage.memory as f64)),
        rate(speed, |rates| rates.received),
        rate(speed, |rates| rates.sent),
        rate(speed, |rates| rates.read),
        rate(speed, |rates| rates.written),
    ]
}

fn row(name: SharedString, cells: impl IntoIterator<Item = SharedString>) -> Div {
    let cells = cells.into_iter().map(|cell| {
        // Numbers are easier to compare when they end in the same place.
        div()
            .w(px(92.))
            .flex_none()
            .truncate()
            .text_right()
            .child(cell)
    });
    h_flex()
        .px_4()
        .py_1()
        .gap_2()
        .child(div().flex_1().min_w(px(80.)).truncate().child(name))
        .children(cells)
}

impl Render for ProjectStats {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.feeds.is_empty() {
            return facts::notice("None of its containers is running.", cx);
        }
        let app: &App = cx;
        let muted = app.theme().muted_foreground;
        let latest = self
            .feeds
            .iter()
            .filter_map(|(_, feed, _)| feed.read(app).latest());
        let all = total(latest);
        let rows = self.feeds.iter().map(|(measured, feed, _)| {
            let feed = feed.read(app);
            let cells = cells(feed.latest()).map(SharedString::from);
            let error = feed.error().cloned();
            v_flex()
                .child(row(measured.label.clone(), cells))
                .children(error.map(|error| facts::error(error, app)))
        });
        let table = v_flex()
            .min_w(LEAST_WIDTH)
            .py_2()
            .text_sm()
            .child(row("Service".into(), COLUMNS.map(SharedString::from)).text_color(muted))
            .children(rows)
            .child(
                row("Total".into(), cells(all.as_ref()).map(SharedString::from))
                    .border_t_1()
                    .border_color(app.theme().border)
                    .font_semibold(),
            );
        div()
            .id("project-stats")
            .size_full()
            .overflow_scrollbar()
            .child(table)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_has_what_was_measured_so_far() {
        let usage = |memory, cpu: Option<f64>| Usage {
            time: 1,
            memory,
            memory_limit: Some(10),
            rates: cpu.map(|cpu| Rates {
                cpu,
                sent: 1.,
                ..Rates::default()
            }),
        };
        assert_eq!(total([].into_iter()), None);
        let all = total([&usage(5, Some(20.)), &usage(7, None), &usage(1, Some(30.))].into_iter());
        let all = all.expect("a total");
        assert_eq!((all.memory, all.memory_limit), (13, None));
        let rates = all.rates.expect("rates");
        assert_eq!((rates.cpu, rates.sent), (50., 2.));
        assert_eq!(cells(None), ["…"; 6]);
        assert_eq!(cells(Some(&usage(5, None)))[0], "…");
        assert_eq!(cells(Some(&all))[0], "50 %");
    }
}
