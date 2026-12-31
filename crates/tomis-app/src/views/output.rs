//! What a command line tool prints while it works.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Render, ScrollHandle, Window, div};

use crate::stores::EngineStore;

/// Shows the latest job on one thing, and nothing if there was none.
pub struct OutputView {
    store: Entity<EngineStore>,
    key: Option<String>,
    scroll: ScrollHandle,
    /// How many lines there were last time, to follow new ones.
    shown: usize,
}

impl OutputView {
    pub fn new(store: Entity<EngineStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            key: None,
            scroll: ScrollHandle::new(),
            shown: 0,
        }
    }

    pub fn show(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if self.key != key {
            self.key = key;
            self.shown = 0;
            cx.notify();
        }
    }
}

impl Render for OutputView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let Some(job) = self.key.as_deref().and_then(|key| store.job(key)) else {
            return div().into_any_element();
        };
        if job.lines.len() != self.shown {
            self.shown = job.lines.len();
            self.scroll.scroll_to_bottom();
        }
        let mark = match &job.outcome {
            None => Spinner::new().small().into_any_element(),
            Some(Ok(())) => Icon::new(IconName::Check)
                .small()
                .text_color(cx.theme().success)
                .into_any_element(),
            Some(Err(_)) => Icon::new(IconName::X)
                .small()
                .text_color(cx.theme().danger)
                .into_any_element(),
        };
        let problem = job.outcome.clone().and_then(Result::err);
        v_flex()
            .size_full()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(
                h_flex()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .child(mark)
                    .child(div().font_semibold().child(job.title.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().danger)
                            .children(problem),
                    )
                    .when(job.is_running(), |header| {
                        header.child(
                            Button::new("stop-job")
                                .label("Stop")
                                .ghost()
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let key = this.key.clone().unwrap_or_default();
                                    this.store.update(cx, |store, cx| store.stop_job(&key, cx));
                                })),
                        )
                    })
                    .child(
                        Button::new("close-output")
                            .icon(IconName::X)
                            .tooltip("Close the output")
                            .accessibility_label("Close the output")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let key = this.key.clone().unwrap_or_default();
                                this.store.update(cx, |store, cx| store.hide_job(&key, cx));
                            })),
                    ),
            )
            .child(
                div()
                    .id("output")
                    .flex_1()
                    .min_h_0()
                    .px_4()
                    .pb_2()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .children(job.lines.iter().cloned()),
            )
            .into_any_element()
    }
}
