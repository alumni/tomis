//! The steps an image was built in, and how much each of them added.

use std::collections::HashSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Render, Role, SharedString, Task, TestSupportExt as _, Window, div, px,
};
use tomis_engine::{Engine, Layer};

use super::facts;
use crate::{format, runtime};

pub struct LayersView {
    /// In the order they were built.
    layers: Option<Result<Vec<Layer>, SharedString>>,
    /// Those that show the whole instruction.
    open: HashSet<usize>,
    _loading: Task<()>,
}

impl LayersView {
    pub fn new(engine: Option<Engine>, image: String, cx: &mut Context<Self>) -> Self {
        let loading = engine.map(|engine| {
            let loading = runtime::spawn(cx, async move { engine.layers(&image).await });
            cx.spawn(async move |this, cx| {
                let loaded = loading.await;
                this.update(cx, |this, cx| {
                    this.layers = Some(loaded.map_err(|error| error.to_string().into()));
                    cx.notify();
                })
                .ok();
            })
        });
        Self {
            layers: None,
            open: HashSet::new(),
            _loading: loading.unwrap_or_else(|| Task::ready(())),
        }
    }

    fn row(&self, index: usize, layer: &Layer, cx: &Context<Self>) -> AnyElement {
        let is_open = self.open.contains(&index);
        let muted = cx.theme().muted_foreground;
        let line = one_line(&layer.instruction);
        let chevron = if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let number = |width: f32| div().flex_none().w(px(width)).text_right();
        let summary = h_flex()
            .id(("layer", index))
            .test_support()
            .role(Role::Button)
            .aria_label(line.clone())
            .aria_expanded(is_open)
            .px_4()
            .py_1()
            .gap_3()
            .cursor_pointer()
            .hover(|row| row.bg(cx.theme().muted))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.open.remove(&index) {
                    this.open.insert(index);
                }
                cx.notify();
            }))
            .child(Icon::new(chevron).small().text_color(muted))
            .child(number(24.).text_color(muted).child((index + 1).to_string()))
            .child(number(64.).map(|cell| {
                if layer.size == 0 {
                    cell.text_color(muted).child("–")
                } else {
                    cell.child(format::size(layer.size))
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .when(layer.size == 0, |line| line.text_color(muted))
                    .child(line),
            )
            .child(
                number(110.)
                    .truncate()
                    .text_color(muted)
                    .when(layer.created > 0, |cell| {
                        cell.child(format::ago(layer.created, format::now()))
                    }),
            );
        v_flex()
            .flex_none()
            .child(summary)
            .when(is_open, |row| row.child(whole(index, layer, cx)))
            .into_any_element()
    }
}

/// The whole instruction, on as many lines as it needs.
fn whole(index: usize, layer: &Layer, cx: &Context<LayersView>) -> impl IntoElement {
    h_flex()
        .items_start()
        .mx_4()
        .my_1()
        .p_2()
        .gap_2()
        .rounded(cx.theme().radius)
        .bg(cx.theme().muted)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .when(!layer.arguments.is_empty(), |text| {
                    text.child(
                        div()
                            .pb_1()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Build arguments: {}", layer.arguments)),
                    )
                })
                .children(lines(&layer.instruction)),
        )
        .child(
            Clipboard::new(("copy-layer", index))
                .accessibility_label("Copy the instruction")
                .value(layer.instruction.clone()),
        )
}

fn one_line(instruction: &str) -> SharedString {
    let words: Vec<_> = instruction.split_whitespace().collect();
    words.join(" ").into()
}

/// Builders join the lines of a command but leave their indentation, so that
/// shows where they were.
fn lines(instruction: &str) -> Vec<SharedString> {
    if instruction.contains('\n') {
        return instruction
            .lines()
            .map(|line| line.to_owned().into())
            .collect();
    }
    let mut lines = vec![String::new()];
    let mut rest = instruction;
    while let Some(start) = rest.find(char::is_whitespace) {
        let (word, after) = rest.split_at(start);
        rest = after.trim_start();
        let gap = &after[..after.len() - rest.len()];
        let line = lines.last_mut().expect("there's always one");
        line.push_str(word);
        if gap.len() > 1 {
            // The first one was in front of the backslash.
            let indentation: String = gap.chars().skip(1).collect();
            lines.push(indentation.replace('\t', "    "));
        } else {
            line.push(' ');
        }
    }
    lines.last_mut().expect("there's always one").push_str(rest);
    lines.into_iter().map(SharedString::from).collect()
}

fn summary(layers: &[Layer]) -> String {
    let with_files = layers.iter().filter(|layer| layer.size > 0).count();
    let size = layers.iter().map(|layer| layer.size).sum();
    let steps = if layers.len() == 1 { "step" } else { "steps" };
    format!(
        "{with_files} of {} {steps} added files, {} in total",
        layers.len(),
        format::size(size)
    )
}

impl Render for LayersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layers = match &self.layers {
            None => return facts::notice("Loading…", cx),
            Some(Err(error)) => return facts::error(error.clone(), cx),
            Some(Ok(layers)) => layers,
        };
        let rows: Vec<_> = layers
            .iter()
            .enumerate()
            .map(|(index, layer)| self.row(index, layer, cx))
            .collect();
        v_flex()
            .id("layers")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .py_2()
                    .text_sm()
                    .child(
                        div()
                            .px_4()
                            .pb_2()
                            .text_color(cx.theme().muted_foreground)
                            .child(summary(layers)),
                    )
                    .children(rows),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_lines_are_taken_apart_again() {
        assert_eq!(
            lines("RUN set -eu;     echo a b         && echo c; \techo d"),
            [
                "RUN set -eu;",
                "    echo a b",
                "        && echo c;",
                "    echo d"
            ]
        );
        assert_eq!(lines("CMD [\"sh\"]"), ["CMD [\"sh\"]"]);
        assert_eq!(
            lines("RUN <<EOF\n  a  b\nEOF"),
            ["RUN <<EOF", "  a  b", "EOF"]
        );
        assert_eq!(lines(""), [""]);
    }

    #[test]
    fn a_summary_counts_only_steps_with_files() {
        let layer = |size| Layer {
            instruction: String::new(),
            arguments: String::new(),
            size,
            created: 0,
        };
        assert_eq!(
            summary(&[layer(1_000), layer(0), layer(500)]),
            "2 of 3 steps added files, 1.50 kB in total"
        );
    }
}
