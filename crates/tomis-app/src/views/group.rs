//! What the panels of projects, pods and machines have in common.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, Entity, SharedString, div, px};
use tomis_engine::model::{Container, Port};

use super::actions::Action;
use super::containers::{state_mark, state_text};
use crate::stores::{EngineStore, Place};

/// The name and state of the selected thing, and what can be done with it.
/// What's done less often can be in a menu.
pub fn header(
    name: impl Into<SharedString>,
    state: impl Into<SharedString>,
    actions: Vec<Action>,
    more: Option<AnyElement>,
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
        .children(more)
        .child(close)
}

/// A row in a group.
#[derive(Default)]
pub struct Member {
    /// What it does in the group. May be empty.
    pub part: SharedString,
    /// `None` if it wasn't created yet.
    pub container: Option<Container>,
    /// They are in the second line, as the first has no room for them in a small
    /// window.
    pub ports: Vec<Port>,
    /// What else there is to say. It gets a second line, with the state.
    pub details: Option<SharedString>,
    pub actions: Vec<Action>,
}

/// More would leave no room for the rest.
const SHOWN_PORTS: usize = 3;

/// The ports that are reachable from outside, as links where that makes sense.
fn ports(ports: Vec<Port>, cx: &App) -> Option<AnyElement> {
    let ports: Vec<_> = ports
        .into_iter()
        .filter(|port| port.host.is_some())
        .collect();
    if ports.is_empty() {
        return None;
    }
    let more = ports.len().saturating_sub(SHOWN_PORTS);
    let shown = ports.into_iter().take(SHOWN_PORTS).enumerate();
    let shown = shown.map(|(index, port)| match port.url() {
        Some(url) => {
            let label = format!("Open {url}");
            Button::new(("port", index))
                .link()
                .xsmall()
                .label(port.to_string())
                .tooltip(label.clone())
                .accessibility_label(label)
                .on_click(move |_, _, cx| cx.open_url(&url))
                .into_any_element()
        }
        None => div().child(port.to_string()).into_any_element(),
    });
    let ports = h_flex()
        .id("ports")
        .flex_none()
        .gap_2()
        // Otherwise the click would lead to the container too.
        .on_click(|_, _, cx| cx.stop_propagation())
        .children(shown)
        .when(more > 0, |ports| {
            let text = div().text_color(cx.theme().muted_foreground);
            ports.child(text.child(format!("+{more}")))
        });
    Some(ports.into_any_element())
}

/// What's in a group. A click on a container leads to it.
pub fn members(members: Vec<Member>, store: &Entity<EngineStore>, cx: &App) -> AnyElement {
    let rows = members.into_iter().map(|member| {
        let Member {
            part,
            container,
            ports: published,
            details,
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
        let mark = match &container {
            Some(container) => state_mark(container, store.read(cx), cx).into_any_element(),
            None => div().flex_none().size_3().into_any_element(),
        };
        let muted = cx.theme().muted_foreground;
        let has_details = details.is_some();
        let first = h_flex()
            .gap_3()
            .child(mark)
            .when(!part.is_empty(), |row| {
                row.child(div().flex_none().w(px(130.)).truncate().child(part))
            })
            .child(div().flex_1().min_w_0().truncate().child(name))
            .when(!has_details, |row| {
                let state = state.clone();
                let text = div().flex_none().w(px(220.)).truncate();
                row.child(text.text_color(muted).child(state))
            })
            .when(!actions.is_empty(), |row| {
                row.child(
                    h_flex()
                        .id("actions")
                        .flex_none()
                        .gap_1()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .children(actions.into_iter().map(Action::button)),
                )
            });
        let second = details.map(|details| {
            let text = if details.is_empty() {
                state
            } else {
                format!("{state} · {details}").into()
            };
            // Below the name of the part, past the mark.
            h_flex()
                .pl_6()
                .gap_3()
                .text_xs()
                .child(div().min_w_0().truncate().text_color(muted).child(text))
                .children(ports(published, cx))
        });
        v_flex()
            .id(SharedString::from(id))
            .px_4()
            .py_1()
            .when_some(container, |row, container| {
                let opener = store.clone();
                row.cursor_pointer()
                    .hover(|row| row.bg(cx.theme().muted))
                    .on_click(move |_, _, cx| {
                        let place = Place::Container {
                            id: container.id.clone(),
                            tab: None,
                        };
                        opener.update(cx, |store, cx| store.show(place, cx));
                    })
            })
            .child(first)
            .children(second)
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
