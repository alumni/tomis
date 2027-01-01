//! Shows what's known about something.

use gpui_kit::base::SelectableText;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, ElementId, SharedString, div, px};

use super::list::Name;

/// Rows whose names are all of a piece.
pub fn plain(rows: &[(String, String)]) -> Vec<(Name, String)> {
    let rows = rows.iter();
    rows.map(|(name, value)| (Name::plain(name.as_str()), value.clone()))
        .collect()
}

pub fn or_dash(text: &str) -> SharedString {
    if text.is_empty() {
        "–".into()
    } else {
        text.to_owned().into()
    }
}

/// Text that can be selected.
pub fn text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> AnyElement {
    SelectableText::new(id, text)
        .in_paint_order()
        .into_any_element()
}

pub trait Facts {
    /// A fact whose value can be selected.
    fn fact(self, label: &'static str, value: impl Into<SharedString>, span: usize) -> Self;
}

impl Facts for DescriptionList {
    fn fact(self, label: &'static str, value: impl Into<SharedString>, span: usize) -> Self {
        self.item(label, text(label, value), span)
    }
}

/// Something with a button next to it that copies `value`.
pub fn copied(
    id: impl Into<ElementId>,
    shown: impl IntoElement,
    value: impl Into<SharedString>,
    label: &'static str,
) -> AnyElement {
    h_flex()
        .gap_1()
        .child(div().min_w_0().child(shown))
        .child(
            Clipboard::new(id)
                .tooltip(label)
                .accessibility_label(label)
                .value(value),
        )
        .into_any_element()
}

/// A table of facts, then lists with a title each. Empty lists are left out.
/// The names in the list titled `copied` have a button that copies them.
pub fn page(
    facts: DescriptionList,
    sections: Vec<(&'static str, Vec<(Name, String)>)>,
    copied: Option<&'static str>,
    cx: &App,
) -> AnyElement {
    let sections: Vec<_> = sections
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(title, rows)| section(title, rows, copied == Some(title), cx))
        .collect();
    v_flex()
        .id("overview")
        .size_full()
        .overflow_y_scrollbar()
        .child(
            v_flex()
                .p_4()
                .gap_4()
                .text_sm()
                .child(facts.columns(2).small())
                .children(sections),
        )
        .into_any_element()
}

fn section(
    title: &'static str,
    rows: Vec<(Name, String)>,
    copy: bool,
    cx: &App,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(div().font_semibold().child(title))
        .children(rows.into_iter().enumerate().map(|(index, (name, value))| {
            // The name, its value and its button each need an ID.
            let id = |part: usize| (title, index * 3 + part);
            let shown = name.selectable(id(0), cx);
            if copy {
                return copied(id(2), shown, name.text(), "Copy the name");
            }
            // A list of names alone gets the full width.
            if value.is_empty() {
                return div().child(shown).into_any_element();
            }
            h_flex()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .w(px(240.))
                        .text_color(cx.theme().muted_foreground)
                        .child(text(id(0), name.text())),
                )
                .child(div().flex_1().min_w_0().child(text(id(1), value)))
                .into_any_element()
        }))
}

/// A line of text in place of something that isn't there.
pub fn notice(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .p_4()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

pub fn error(text: SharedString, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .px_4()
        .py_1()
        .text_sm()
        .text_color(cx.theme().danger)
        .child(text)
        .into_any_element()
}
