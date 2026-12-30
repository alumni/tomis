//! What the panels of projects, pods and machines have in common.

use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, Entity, SharedString, div, px};
use tomis_engine::model::Container;

use super::actions::Action;
use super::containers::{state_mark, state_text};
use crate::stores::EngineStore;

/// The name and state of the selected thing, and what can be done with it.
pub fn header(
    name: impl Into<SharedString>,
    state: impl Into<SharedString>,
    actions: Vec<Action>,
    close: Button,
    cx: &App,
) -> Div {
    h_flex()
        .flex_none()
        .px_4()
        .py_2()
        .gap_2()
        .child(div().font_semibold().truncate().child(name.into()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(state.into()),
        )
        .children(actions.into_iter().map(Action::button))
        .child(close)
}

/// Containers with what they do in the group. A click leads to them.
pub fn members(
    containers: &[(SharedString, Container)],
    store: &Entity<EngineStore>,
    cx: &App,
) -> AnyElement {
    let rows = containers.iter().map(|(part, container)| {
        let id = container.id.clone();
        let opener = store.clone();
        h_flex()
            .id(SharedString::from(format!("member-{}", container.id)))
            .px_4()
            .py_1()
            .gap_3()
            .cursor_pointer()
            .hover(|row| row.bg(cx.theme().muted))
            .on_click(move |_, _, cx| {
                opener.update(cx, |store, cx| store.show_container(&id, cx));
            })
            .child(state_mark(container, store.read(cx), cx))
            .when(!part.is_empty(), |row| {
                row.child(div().flex_none().w(px(160.)).truncate().child(part.clone()))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(container.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(state_text(container)),
            )
    });
    v_flex()
        .id("members")
        .size_full()
        .py_2()
        .text_sm()
        .overflow_y_scrollbar()
        .children(rows)
        .into_any_element()
}

/// The top part, and the output of the tool at work if there is any.
pub fn body(top: AnyElement, output: Option<AnyElement>) -> Div {
    v_flex()
        .flex_1()
        .min_h_0()
        .child(div().flex_1().min_h_0().child(top))
        .children(output.map(|output| div().flex_1().min_h_0().child(output)))
}
