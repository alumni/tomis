//! The steps an image was built in, and how much each of them added.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, ListAlignment, ListState, Render, Role, SharedString,
    Subscription, Task, TestSupportExt as _, Window, div, list, px,
};
use tomis_engine::{Engine, FileChangeKind, Layer};

use super::contents::{self, Contents};
use super::facts;
use super::file_tree::{self, FileTree, Line, chevron, color, describe, difference, number, size};
use crate::{format, runtime};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Summary,
    Step(usize),
    /// The whole instruction of a step.
    Instruction(usize),
    /// What's known about the files of a step.
    Files(usize),
    File(usize, Line),
}

pub struct LayersView {
    contents: Entity<Contents>,
    /// In the order they were built.
    layers: Option<Result<Vec<Layer>, SharedString>>,
    /// Which steps are open.
    open: HashSet<usize>,
    /// Which folders are open in each step.
    open_folders: HashMap<usize, HashSet<usize>>,
    rows: Vec<Row>,
    list: ListState,
    _loading: Task<()>,
    _changes: Subscription,
}

impl LayersView {
    pub fn new(
        engine: Option<Engine>,
        image: String,
        contents: Entity<Contents>,
        cx: &mut Context<Self>,
    ) -> Self {
        let changes = cx.observe(&contents, |this, _, cx| this.arrange(cx));
        let loading = engine.map(|engine| {
            let loading = runtime::spawn(cx, async move { engine.layers(&image).await });
            cx.spawn(async move |this, cx| {
                let loaded = loading.await;
                this.update(cx, |this, cx| {
                    this.layers = Some(loaded.map_err(|error| error.to_string().into()));
                    this.arrange(cx);
                })
                .ok();
            })
        });
        Self {
            contents,
            layers: None,
            open: HashSet::new(),
            open_folders: HashMap::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            _loading: loading.unwrap_or_else(|| Task::ready(())),
            _changes: changes,
        }
    }

    fn layers(&self) -> &[Layer] {
        match &self.layers {
            Some(Ok(layers)) => layers,
            _ => &[],
        }
    }

    /// What each step changed, once that was read. It's an error if those
    /// aren't the steps that are shown here.
    fn changes<'a>(&self, cx: &'a App) -> Option<Result<&'a [Option<FileTree>], &'static str>> {
        let steps = &self.contents.read(cx).files()?.steps;
        Some(if steps.len() == self.layers().len() {
            Ok(steps)
        } else {
            Err("The image doesn't say which step its files belong to.")
        })
    }

    /// Works out the rows again, and tells the list which ones are different.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let changes = self.changes(cx);
        let mut rows = vec![Row::Summary];
        for (index, layer) in self.layers().iter().enumerate() {
            rows.push(Row::Step(index));
            if !self.open.contains(&index) {
                continue;
            }
            rows.push(Row::Instruction(index));
            match changes {
                Some(Ok(steps)) => {
                    if let Some(tree) = &steps[index] {
                        rows.push(Row::Files(index));
                        let none = HashSet::new();
                        let open = self.open_folders.get(&index).unwrap_or(&none);
                        let lines = tree.lines(open).into_iter();
                        rows.extend(lines.map(|line| Row::File(index, line)));
                    }
                }
                _ if may_have_files(layer) => rows.push(Row::Files(index)),
                _ => {}
            }
        }
        let (changed, count) = difference(&self.rows, &rows);
        self.list.splice(changed, count);
        self.rows = rows;
        cx.notify();
    }

    fn toggle(&mut self, step: usize, cx: &mut Context<Self>) {
        if !self.open.remove(&step) {
            self.open.insert(step);
        }
        self.arrange(cx);
    }

    fn toggle_folder(&mut self, step: usize, folder: usize, cx: &mut Context<Self>) {
        let open = self.open_folders.entry(step).or_default();
        if !open.remove(&folder) {
            open.insert(folder);
        }
        self.arrange(cx);
    }

    fn row(&self, row: usize, cx: &Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(row) else {
            return div().into_any_element();
        };
        match row {
            Row::Summary => div()
                .px_4()
                .py_2()
                .text_color(cx.theme().muted_foreground)
                .child(summary(self.layers()))
                .into_any_element(),
            Row::Step(index) => self.step(*index, cx),
            Row::Instruction(index) => whole(*index, &self.layers()[*index], cx).into_any_element(),
            Row::Files(index) => self.files(*index, cx).into_any_element(),
            Row::File(index, line) => self.file(*index, line, cx),
        }
    }

    fn step(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let layer = &self.layers()[index];
        let is_open = self.open.contains(&index);
        let muted = cx.theme().muted_foreground;
        let line = one_line(&layer.instruction);
        h_flex()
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
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx)))
            .child(chevron(is_open).text_color(muted))
            .child(number(24.).text_color(muted).child((index + 1).to_string()))
            .child(size(layer.size, cx))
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
            )
            .into_any_element()
    }

    fn files(&self, step: usize, cx: &Context<Self>) -> Div {
        let row = h_flex().px_4().py_1().gap_3();
        let steps = match self.changes(cx) {
            None => return contents::offer(&self.contents, ("read-files", step), cx),
            Some(Err(problem)) => return row.text_color(cx.theme().danger).child(problem),
            Some(Ok(steps)) => steps,
        };
        let counts = steps[step].as_ref().map(|tree| tree.counts);
        let counts = KINDS
            .into_iter()
            .zip(counts.unwrap_or_default())
            .filter(|(_, count)| *count > 0);
        let counts: Vec<_> = counts
            .map(|(kind, count)| {
                let (mark, word) = describe(kind);
                h_flex()
                    .gap_1()
                    .child(div().text_color(color(kind, cx)).child(mark))
                    .child(format!("{count} {word}"))
            })
            .collect();
        if counts.is_empty() {
            row.text_color(cx.theme().muted_foreground)
                .child("It changed no files.")
        } else {
            row.children(counts)
        }
    }

    fn file(&self, step: usize, line: &Line, cx: &Context<Self>) -> AnyElement {
        let Some(Ok(steps)) = self.changes(cx) else {
            return div().into_any_element();
        };
        let Some(tree) = &steps[step] else {
            return div().into_any_element();
        };
        let folder = line.node;
        let is_open = self
            .open_folders
            .get(&step)
            .is_some_and(|open| open.contains(&folder));
        file_tree::row(format!("file-{step}-{folder}"), tree, line, is_open, cx)
            // Puts the sizes below those of the steps.
            .pl(px(78.))
            .when(tree.has_children(folder), |row| {
                row.on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_folder(step, folder, cx)),
                )
            })
            .into_any_element()
    }
}

const KINDS: [FileChangeKind; 3] = [
    FileChangeKind::Added,
    FileChangeKind::Changed,
    FileChangeKind::Deleted,
];

/// Whether it's worth offering to look. A command can also delete files, or
/// add empty ones, and then it has no size.
fn may_have_files(layer: &Layer) -> bool {
    layer.size > 0 || layer.instruction.starts_with("RUN ")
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
        match &self.layers {
            None => return facts::notice("Loading…", cx),
            Some(Err(error)) => return facts::error(error.clone(), cx),
            Some(Ok(_)) => {}
        }
        div()
            .relative()
            .size_full()
            .text_sm()
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, row, _, cx| {
                        // The list gives rows only the width they need.
                        let row = this.row(row, cx);
                        v_flex().w_full().child(row).into_any_element()
                    }),
                )
                .size_full(),
            )
            .vertical_scrollbar(&self.list)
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
    fn only_rows_that_differ_are_replaced() {
        let closed = [Row::Summary, Row::Step(0), Row::Step(1)];
        let open = [
            Row::Summary,
            Row::Step(0),
            Row::Instruction(0),
            Row::Files(0),
            Row::Step(1),
        ];
        assert_eq!(difference(&closed, &open), (2..2, 2));
        assert_eq!(difference(&open, &closed), (2..4, 0));
        assert_eq!(difference(&[], &closed), (0..0, 3));
        assert_eq!(difference(&open, &open), (5..5, 0));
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
