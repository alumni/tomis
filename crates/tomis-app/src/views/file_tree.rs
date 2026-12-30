//! Files of an image, a container or a volume in their folders, such as those a step of its build
//! changed.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Hsla, Role, SharedString, TestSupportExt as _, div, px};
use tomis_engine::{FileChange, FileChangeKind, StoredFile};

use crate::format;

pub struct Node {
    name: String,
    /// `None` for what didn't change, and for a folder that's only here because
    /// of what's in it.
    pub kind: Option<FileChangeKind>,
    /// The step of an image that wrote a file last.
    pub step: Option<usize>,
    pub is_folder: bool,
    /// With everything in it.
    pub size: u64,
    parent: Option<usize>,
    /// The largest ones first.
    children: Vec<usize>,
}

/// A line of the tree as it's shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub node: usize,
    pub depth: usize,
    /// Folders with nothing but another folder share its line.
    pub name: SharedString,
}

#[derive(Default)]
pub struct FileTree {
    nodes: Vec<Node>,
    top: Vec<usize>,
    /// How many were added, changed and deleted.
    pub counts: [usize; 3],
    /// Whether anything changed, which takes a column to show.
    has_marks: bool,
}

impl FileTree {
    pub fn of_changes(changes: Vec<FileChange>) -> Self {
        let mut tree = Self::default();
        let mut known = HashMap::new();
        for change in changes {
            tree.counts[change.kind as usize] += 1;
            let index = tree.find_or_add(&change.path, &mut known);
            let node = &mut tree.nodes[index];
            node.kind = Some(change.kind);
            node.is_folder = change.is_folder;
            node.size = change.size;
        }
        tree.finish()
    }

    /// Everything that's there in the end.
    pub fn of_files(files: Vec<StoredFile>) -> Self {
        let mut tree = Self::default();
        let mut known = HashMap::new();
        for file in files {
            let index = tree.find_or_add(&file.path, &mut known);
            let node = &mut tree.nodes[index];
            node.is_folder = file.is_folder;
            node.size = file.size;
            // What's in a folder can come from many steps.
            node.step = file.step.filter(|_| !file.is_folder);
            node.kind = file.change;
            // A folder can count as changed only because of what's in it.
            let is_own =
                |kind: &FileChangeKind| !file.is_folder || *kind != FileChangeKind::Changed;
            if let Some(kind) = file.change.filter(is_own) {
                tree.counts[kind as usize] += 1;
            }
        }
        tree.finish()
    }

    /// Adds up the folders, and sorts what's in them.
    fn finish(mut self) -> Self {
        self.has_marks = self.nodes.iter().any(|node| node.kind.is_some());
        // Folders always come before what's in them.
        for index in (0..self.nodes.len()).rev() {
            if let Some(parent) = self.nodes[index].parent {
                self.nodes[parent].size += self.nodes[index].size;
            }
        }
        for index in 0..self.nodes.len() {
            let mut children = std::mem::take(&mut self.nodes[index].children);
            self.sort(&mut children);
            self.nodes[index].children = children;
        }
        let mut top = std::mem::take(&mut self.top);
        self.sort(&mut top);
        self.top = top;
        self
    }

    fn sort(&self, nodes: &mut [usize]) {
        nodes.sort_by_key(|&index| {
            let node = &self.nodes[index];
            (Reverse(node.size), &node.name)
        });
    }

    fn find_or_add(&mut self, path: &str, known: &mut HashMap<String, usize>) -> usize {
        if let Some(&index) = known.get(path) {
            return index;
        }
        let (parent, name) = match path.rsplit_once('/') {
            Some((folder, name)) => (Some(self.find_or_add(folder, known)), name),
            None => (None, path),
        };
        let index = self.nodes.len();
        self.nodes.push(Node {
            name: name.to_owned(),
            kind: None,
            step: None,
            is_folder: true,
            size: 0,
            parent,
            children: Vec::new(),
        });
        match parent {
            Some(parent) => self.nodes[parent].children.push(index),
            None => self.top.push(index),
        }
        known.insert(path.to_owned(), index);
        index
    }

    pub fn node(&self, index: usize) -> &Node {
        &self.nodes[index]
    }

    pub fn has_children(&self, index: usize) -> bool {
        !self.nodes[index].children.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// How many are there, without the folders.
    pub fn files(&self) -> usize {
        let is_there = |node: &&Node| !node.is_folder && node.kind != Some(FileChangeKind::Deleted);
        self.nodes.iter().filter(is_there).count()
    }

    pub fn size(&self) -> u64 {
        self.top.iter().map(|&index| self.nodes[index].size).sum()
    }

    /// What's shown when these folders are open.
    pub fn lines(&self, open: &HashSet<usize>) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut waiting: Vec<_> = self.top.iter().rev().map(|&node| (node, 0)).collect();
        while let Some((mut node, depth)) = waiting.pop() {
            let mut name = self.nodes[node].name.clone();
            while let [child] = self.nodes[node].children[..]
                && self.nodes[child].is_folder
                && self.nodes[child].kind == self.nodes[node].kind
            {
                node = child;
                name = format!("{name}/{}", self.nodes[node].name);
            }
            lines.push(Line {
                node,
                depth,
                name: name.into(),
            });
            if open.contains(&node) {
                let children = self.nodes[node].children.iter().rev();
                waiting.extend(children.map(|&child| (child, depth + 1)));
            }
        }
        lines
    }
}

/// A line of a tree. What a click does is left to the caller.
pub fn row(
    id: String,
    tree: &FileTree,
    line: &Line,
    is_open: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + ParentElement + Styled + FluentBuilder + IntoElement + use<>
{
    let node = tree.node(line.node);
    let can_open = tree.has_children(line.node);
    let label = match node.kind {
        Some(kind) => format!("{}, {}", line.name, describe(kind).1),
        None => line.name.to_string(),
    };
    h_flex()
        .id(SharedString::from(id))
        .test_support()
        .aria_label(label)
        .px_4()
        .py_0p5()
        .gap_3()
        .hover(|row| row.bg(cx.theme().muted))
        .when(can_open, |row| {
            row.role(Role::Button)
                .aria_expanded(is_open)
                .cursor_pointer()
        })
        .child(size(node.size, cx))
        .when(tree.has_marks, |row| {
            row.child(
                div()
                    .flex_none()
                    .w(px(10.))
                    .when_some(node.kind, |mark, kind| {
                        mark.text_color(color(kind, cx)).child(describe(kind).0)
                    }),
            )
        })
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .pl(px(16. * line.depth as f32))
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .child(
                    div()
                        .flex_none()
                        .w(px(16.))
                        .text_color(cx.theme().muted_foreground)
                        .when(can_open, |cell| cell.child(chevron(is_open))),
                )
                .child(div().truncate().child(if node.is_folder {
                    format!("{}/", line.name).into()
                } else {
                    line.name.clone()
                })),
        )
}

/// How many files were added, changed and deleted, without those that are 0.
pub fn counts(tree: &FileTree, cx: &App) -> Vec<Div> {
    let counts = KINDS.into_iter().zip(tree.counts);
    counts
        .filter(|(_, count)| *count > 0)
        .map(|(kind, count)| {
            let (mark, word) = describe(kind);
            h_flex()
                .gap_1()
                .child(div().text_color(color(kind, cx)).child(mark))
                .child(format!("{count} {word}"))
        })
        .collect()
}

const KINDS: [FileChangeKind; 3] = [
    FileChangeKind::Added,
    FileChangeKind::Changed,
    FileChangeKind::Deleted,
];

fn describe(kind: FileChangeKind) -> (&'static str, &'static str) {
    match kind {
        FileChangeKind::Added => ("+", "added"),
        FileChangeKind::Changed => ("~", "changed"),
        FileChangeKind::Deleted => ("−", "deleted"),
    }
}

fn color(kind: FileChangeKind, cx: &App) -> Hsla {
    match kind {
        FileChangeKind::Added => cx.theme().success,
        FileChangeKind::Changed => cx.theme().warning,
        FileChangeKind::Deleted => cx.theme().danger,
    }
}

pub fn chevron(is_open: bool) -> Icon {
    let icon = if is_open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    Icon::new(icon).small()
}

pub fn number(width: f32) -> Div {
    div().flex_none().w(px(width)).text_right()
}

pub fn size(size: u64, cx: &App) -> Div {
    let cell = number(64.);
    if size == 0 {
        cell.text_color(cx.theme().muted_foreground).child("–")
    } else {
        cell.child(format::size(size))
    }
}

/// Which of the old rows have to be replaced, and by how many.
pub fn difference<T: PartialEq>(old: &[T], new: &[T]) -> (std::ops::Range<usize>, usize) {
    let same = |(old, new): &(&T, &T)| old == new;
    let start = old.iter().zip(new).take_while(same).count();
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let end = old_rest.iter().rev().zip(new_rest.iter().rev());
    let end = end.take_while(same).count();
    (start..old.len() - end, new_rest.len() - end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(changes: &[(&str, FileChangeKind, bool, u64)]) -> FileTree {
        let changes = changes
            .iter()
            .map(|&(path, kind, is_folder, size)| FileChange {
                path: path.to_owned(),
                kind,
                is_folder,
                size,
            });
        FileTree::of_changes(changes.collect())
    }

    fn shown(tree: &FileTree, open: &HashSet<usize>) -> Vec<(String, usize, u64)> {
        tree.lines(open)
            .into_iter()
            .map(|line| (line.name.to_string(), line.depth, tree.node(line.node).size))
            .collect()
    }

    #[test]
    fn folders_add_up_and_the_largest_come_first() {
        use FileChangeKind::{Added, Changed, Deleted};
        let tree = tree(&[
            ("etc/passwd", Changed, false, 10),
            ("usr/local/bin/small", Added, false, 1),
            ("usr/local/bin/large", Added, false, 100),
            ("tmp/old", Deleted, false, 0),
        ]);
        assert_eq!(tree.counts, [2, 1, 1]);
        let mut open = HashSet::new();
        assert_eq!(
            shown(&tree, &open),
            [
                ("usr/local/bin".into(), 0, 101),
                ("etc".into(), 0, 10),
                ("tmp".into(), 0, 0)
            ]
        );
        open.insert(tree.lines(&open)[0].node);
        assert_eq!(
            shown(&tree, &open)[..3],
            [
                ("usr/local/bin".into(), 0, 101),
                ("large".into(), 1, 100),
                ("small".into(), 1, 1)
            ]
        );
    }

    #[test]
    fn a_new_folder_in_an_old_one_has_its_own_line() {
        let tree = tree(&[("srv/new", FileChangeKind::Added, true, 0)]);
        let lines = tree.lines(&HashSet::from([0]));
        assert_eq!(lines.len(), 2);
        assert!(!tree.has_children(lines[1].node));
    }

    #[test]
    fn a_changed_folder_is_marked_but_only_files_are_counted() {
        use FileChangeKind::{Added, Changed, Deleted};
        let file = |path: &str, is_folder, change| StoredFile {
            path: path.to_owned(),
            is_folder,
            size: 1,
            step: None,
            change,
        };
        let tree = FileTree::of_files(vec![
            file("etc", true, Some(Changed)),
            file("etc/group", false, Some(Deleted)),
            file("etc/hosts", false, None),
            file("etc/passwd", false, Some(Changed)),
            file("new", true, Some(Added)),
        ]);
        assert_eq!(tree.node(0).kind, Some(Changed));
        assert_eq!(tree.counts, [1, 1, 1]);
        assert_eq!(tree.files(), 2);
    }

    #[test]
    fn a_finished_image_tells_the_step_of_its_files_but_not_of_folders() {
        let file = |path: &str, is_folder, size, step| StoredFile {
            path: path.to_owned(),
            is_folder,
            size,
            step: Some(step),
            change: None,
        };
        let tree = FileTree::of_files(vec![
            file("etc", true, 0, 0),
            file("etc/passwd", false, 10, 2),
            file("sh", false, 5, 0),
        ]);
        assert_eq!((tree.files(), tree.size()), (2, 15));
        let steps: Vec<_> = tree
            .lines(&HashSet::from([0]))
            .into_iter()
            .map(|line| (line.name.to_string(), tree.node(line.node).step))
            .collect();
        assert_eq!(
            steps,
            [
                ("etc".into(), None),
                ("passwd".into(), Some(2)),
                ("sh".into(), Some(0))
            ]
        );
    }
}
