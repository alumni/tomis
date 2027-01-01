//! Charts of what a container uses.

use std::collections::VecDeque;
use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, AsyncApp, Context, Entity, Hsla, Render, SharedString, Subscription, Task, WeakEntity,
    Window, div, px, rgb,
};
use tomis_engine::Engine;
use tomis_engine::stats::{Rates, Usage};

use super::facts;
use crate::{format, runtime};

/// How many measurements a chart shows. That's a minute with Docker, and five
/// with Podman, which measures less often.
const SHOWN: usize = 60;
const REOPEN: Duration = Duration::from_secs(2);

/// One of the charts.
struct Measure {
    title: &'static str,
    /// `None` until there have been two measurements.
    value: fn(&Usage) -> Option<f64>,
    format: fn(f64) -> String,
    /// The least the scale covers, so noise doesn't look like load.
    least: f64,
}

fn rate(usage: &Usage, value: fn(&Rates) -> f64) -> Option<f64> {
    usage.rates.as_ref().map(value)
}

pub fn percent(value: f64) -> String {
    if value > 0. && value < 9.95 {
        format!("{value:.1} %")
    } else {
        format!("{value:.0} %")
    }
}

pub fn bytes(value: f64) -> String {
    format::size(value.max(0.) as u64)
}

pub fn speed(value: f64) -> String {
    format!("{}/s", bytes(value))
}

const MEASURES: [Measure; 6] = [
    Measure {
        title: "CPU",
        value: |usage| rate(usage, |rates| rates.cpu),
        format: percent,
        least: 10.,
    },
    Measure {
        title: "Network in",
        value: |usage| rate(usage, |rates| rates.received),
        format: speed,
        least: 1_000.,
    },
    Measure {
        title: "Disk read",
        value: |usage| rate(usage, |rates| rates.read),
        format: speed,
        least: 1_000.,
    },
    Measure {
        title: "Memory",
        value: |usage| Some(usage.memory as f64),
        format: bytes,
        least: 1_000_000.,
    },
    Measure {
        title: "Network out",
        value: |usage| rate(usage, |rates| rates.sent),
        format: speed,
        least: 1_000.,
    },
    Measure {
        title: "Disk written",
        value: |usage| rate(usage, |rates| rates.written),
        format: speed,
        least: 1_000.,
    },
];

/// The top of a scale that fits the value and has round numbers at the top
/// and in the middle.
fn scale(largest: f64) -> f64 {
    if largest <= 0. {
        return 1.;
    }
    let power = 10f64.powf(largest.log10().floor());
    let step = [1., 2., 4., 6., 8., 10.]
        .into_iter()
        .find(|step| step * power >= largest * 0.999);
    step.unwrap_or(10.) * power
}

/// Measures one container for as long as someone wants to know.
pub struct UsageFeed {
    engine: Engine,
    container: String,
    running: bool,
    usage: VecDeque<Usage>,
    error: Option<SharedString>,
    /// `None` while the container doesn't run.
    stream: Option<Task<()>>,
}

impl UsageFeed {
    pub fn new(engine: Engine, container: String, running: bool, cx: &mut Context<Self>) -> Self {
        let mut feed = Self {
            engine,
            container,
            running: false,
            usage: VecDeque::new(),
            error: None,
            stream: None,
        };
        feed.set_running(running, cx);
        feed
    }

    /// The last measurement, if there was one.
    pub fn latest(&self) -> Option<&Usage> {
        self.usage.back()
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Goes on measuring when a stopped container starts.
    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        self.running = running;
        if !running || self.stream.is_some() {
            return;
        }
        self.stream = Some(cx.spawn(async move |this, cx| {
            while Self::read(&this, cx).await {
                // It may be restarting, or the engine unreachable.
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

    /// Reads until the measurements end. Returns whether the view is still
    /// there to try again.
    async fn read(this: &WeakEntity<Self>, cx: &mut AsyncApp) -> bool {
        let Ok(mut stats) = this.update(cx, |this, cx| {
            runtime::stream(cx, 4, this.engine.stats(&this.container))
        }) else {
            return false;
        };
        while let Some(usage) = stats.next().await {
            let updated = this.update(cx, |this, cx| {
                match usage {
                    Ok(usage) => {
                        this.error = None;
                        this.usage.push_back(usage);
                        if this.usage.len() > SHOWN {
                            this.usage.pop_front();
                        }
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
            if updated.is_err() {
                return false;
            }
        }
        true
    }
}

pub struct StatsView {
    feed: Entity<UsageFeed>,
    _feed: Subscription,
}

impl StatsView {
    pub fn new(engine: Engine, container: String, running: bool, cx: &mut Context<Self>) -> Self {
        let feed = cx.new(|cx| UsageFeed::new(engine, container, running, cx));
        Self {
            _feed: cx.observe(&feed, |_, _, cx| cx.notify()),
            feed,
        }
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        self.feed
            .update(cx, |feed, cx| feed.set_running(running, cx));
    }

    fn chart(&self, measure: &'static Measure, cx: &App) -> impl IntoElement + use<> {
        let feed = self.feed.read(cx);
        // All charts start with the first measurement that has rates, so that
        // they cover the same time.
        let points: Vec<_> = feed
            .usage
            .iter()
            .filter(|usage| usage.rates.is_some())
            .filter_map(|usage| Some((usage.time, (measure.value)(usage)?)))
            .collect();
        let largest = points.iter().map(|(_, value)| *value).fold(0., f64::max);
        let current = feed.latest().and_then(measure.value);
        let text: SharedString = match current {
            _ if !feed.running => "–".into(),
            Some(value) => (measure.format)(value).into(),
            None => "Measuring…".into(),
        };
        let limit = feed.latest().and_then(|usage| usage.memory_limit);
        let limit = limit.filter(|_| measure.title == "Memory" && feed.running);
        let color = color(cx);
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_baseline()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(measure.title),
                    )
                    .child(div().font_semibold().child(text.clone()))
                    .children(limit.map(|limit| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("of {}", format::size(limit)))
                    })),
            )
            .child(
                div().h(px(100.)).child(
                    AreaChart::new(points)
                        .id(measure.title)
                        .accessibility_label(format!("{}: {text}", measure.title))
                        .appear(false)
                        .linear()
                        .x(|(time, _): &(i64, f64)| SharedString::from(format::clock(*time)))
                        .y(|(_, value): &(i64, f64)| *value)
                        .y_domain(0., scale(largest.max(measure.least)))
                        .y_padding(0., 0.)
                        .y_axis(true)
                        .y_tick_count(3)
                        .y_tick_format(|value| SharedString::from((measure.format)(value)))
                        .x_tick_count(2)
                        .stroke(color)
                        .fill(color.opacity(0.12))
                        .name(measure.title)
                        .tooltip_value(|_, _, value| (measure.format)(value).into()),
                ),
            )
    }
}

/// Checked for contrast against the light and the dark background.
fn color(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() {
        0x338ced
    } else {
        0x257de0
    })
    .into()
}

impl Render for StatsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let feed = self.feed.read(cx);
        if !feed.running && feed.usage.is_empty() {
            return facts::notice("The container must be running to be measured.", cx);
        }
        let row = |measures: &'static [Measure]| {
            let charts: Vec<_> = measures
                .iter()
                .map(|measure| self.chart(measure, cx))
                .collect();
            h_flex().items_start().gap_6().children(charts)
        };
        let (first, second) = MEASURES.split_at(3);
        let rows = [row(first), row(second)];
        use gpui_kit::component::scroll::ScrollableElement as _;
        v_flex()
            .id("stats")
            .size_full()
            .overflow_y_scrollbar()
            .children(feed.error.clone().map(|error| facts::error(error, cx)))
            .child(v_flex().p_4().gap_4().children(rows))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_end_at_round_numbers() {
        assert_eq!(scale(0.), 1.);
        assert_eq!(scale(10.), 10.);
        assert_eq!(scale(11.), 20.);
        assert_eq!(scale(37.), 40.);
        assert_eq!(scale(850_000.), 1_000_000.);
        assert_eq!(scale(5_000.), 6_000.);
    }

    #[test]
    fn percentages_have_a_decimal_only_when_small() {
        assert_eq!(percent(0.), "0 %");
        assert_eq!(percent(0.25), "0.2 %");
        assert_eq!(percent(9.99), "10 %");
        assert_eq!(percent(250.4), "250 %");
    }
}
