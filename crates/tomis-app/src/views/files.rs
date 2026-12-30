//! The files in a container or a volume, or those a container of an image
//! starts with.

use std::collections::HashSet;

use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, ListAlignment, ListState, Render, Subscription, Window, div,
    list, px,
};

use super::contents::{self, Contents, Owner};
use super::file_tree::{self, FileTree, Line};
use crate::format;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// Offers to read the files.
    Offer,
    Summary,
    File(Line),
}

pub struct FilesView {
    contents: Entity<Contents>,
    open_folders: HashSet<usize>,
    rows: Vec<Row>,
    list: ListState,
    _changes: Subscription,
}

impl FilesView {
    pub fn new(contents: Entity<Contents>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(&contents, |this, _, cx| this.arrange(cx));
        let mut this = Self {
            contents,
            open_folders: HashSet::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            _changes: changes,
        };
        this.arrange(cx);
        this
    }

    /// Works out the rows again, and tells the list which ones are different.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let rows = match self.contents.read(cx).files() {
            Some(files) => {
                let lines = files.all.lines(&self.open_folders).into_iter();
                [Row::Summary]
                    .into_iter()
                    .chain(lines.map(Row::File))
                    .collect()
            }
            None => {
                // The next ones can be others.
                self.open_folders.clear();
                vec![Row::Offer]
            }
        };
        let (changed, count) = file_tree::difference(&self.rows, &rows);
        self.list.splice(changed, count);
        self.rows = rows;
        cx.notify();
    }

    fn toggle_folder(&mut self, folder: usize, cx: &mut Context<Self>) {
        if !self.open_folders.remove(&folder) {
            self.open_folders.insert(folder);
        }
        self.arrange(cx);
    }

    fn row(&self, row: usize, cx: &Context<Self>) -> AnyElement {
        let files = self.contents.read(cx).files();
        match (self.rows.get(row), files) {
            (Some(Row::Offer), _) => contents::offer(&self.contents, "read-files", cx)
                .py_2()
                .into_any_element(),
            (Some(Row::Summary), Some(files)) => h_flex()
                .px_4()
                .py_2()
                .gap_3()
                .text_color(cx.theme().muted_foreground)
                .child(summary(&files.all))
                .children(file_tree::counts(&files.all, cx))
                .when(self.is_like_its_image(&files.all, cx), |row| {
                    row.child("The same as its image.")
                })
                .child(div().flex_1())
                .child(match self.contents.read(cx).owner() {
                    Owner::Image(_) => "Written in".into_any_element(),
                    // They can be different the next time.
                    Owner::Container(_) | Owner::Volume(_) => {
                        let contents = self.contents.clone();
                        Button::new("read-again")
                            .label("Read again")
                            .small()
                            .on_click(move |_, _, cx| contents.update(cx, Contents::read))
                            .into_any_element()
                    }
                })
                .into_any_element(),
            (Some(Row::File(line)), Some(files)) => self.file(&files.all, line, cx),
            _ => div().into_any_element(),
        }
    }

    fn is_like_its_image(&self, tree: &FileTree, cx: &App) -> bool {
        matches!(self.contents.read(cx).owner(), Owner::Container(_)) && tree.counts == [0; 3]
    }

    fn file(&self, tree: &FileTree, line: &Line, cx: &Context<Self>) -> AnyElement {
        let folder = line.node;
        let step = tree.node(folder).step;
        let is_open = self.open_folders.contains(&folder);
        file_tree::row(format!("file-{folder}"), tree, line, is_open, cx)
            .when(tree.has_children(folder), |row| {
                row.on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(folder, cx)))
            })
            .when_some(step, |row, step| {
                row.child(
                    file_tree::number(60.)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("Step {}", step + 1)),
                )
            })
            .into_any_element()
    }
}

fn summary(tree: &FileTree) -> String {
    if tree.is_empty() {
        return "There's nothing in it.".to_owned();
    }
    let files = tree.files();
    let word = if files == 1 { "file" } else { "files" };
    format!("{files} {word}, {} in total", format::size(tree.size()))
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
    }
}
