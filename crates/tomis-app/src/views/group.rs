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

/// A row in a group.
pub struct Member {
    /// What it does in the group. May be empty.
    pub part: SharedString,
    /// `None` if it wasn't created yet.
    pub container: Option<Container>,
    pub actions: Vec<Action>,
}

/// What's in a group. A click on a container leads to it.
pub fn members(members: Vec<Member>, store: &Entity<EngineStore>, cx: &App) -> AnyElement {
    let rows = members.into_iter().map(|member| {
        let Member {
            part,
            container,
            actions,
        } = member;
        let (id, name, state) = match &container {
            Some(container) => (
                format!("member-{}", container.id),
                container.name.clone(),
                state_text(container),
            ),
            None => (format!("part-{part}"), String::new(), "Not created".into()),
        };
        h_flex()
            .id(SharedString::from(id))
            .px_4()
            .py_1()
            .gap_3()
            .map(|row| match container {
                Some(container) => {
                    let mark = state_mark(&container, store.read(cx), cx);
                    let (id, opener) = (container.id.clone(), store.clone());
                    row.cursor_pointer()
                        .hover(|row| row.bg(cx.theme().muted))
                        .on_click(move |_, _, cx| {
                            opener.update(cx, |store, cx| store.show_container(&id, cx));
                        })
                        .child(mark)
                }
                None => row.child(div().flex_none().size_3()),
            })
            .when(!part.is_empty(), |row| {
                row.child(div().flex_none().w(px(160.)).truncate().child(part))
            })
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(state),
            )
            .when(!actions.is_empty(), |row| {
                row.child(
                    h_flex()
                        .id("actions")
                        .flex_none()
                        .gap_1()
                        // Otherwise the click would lead to the container too.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .children(actions.into_iter().map(Action::button)),
                )
            })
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
