//! The files a step of an image's build changed, in their folders.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use gpui_kit::SharedString;
use tomis_engine::{FileChange, FileChangeKind};

pub struct Node {
    name: String,
    /// `None` for a folder that's only here because of what's in it.
    pub kind: Option<FileChangeKind>,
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
}

impl FileTree {
    pub fn new(changes: Vec<FileChange>) -> Self {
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
        // Folders always come before what's in them.
        for index in (0..tree.nodes.len()).rev() {
            if let Some(parent) = tree.nodes[index].parent {
                tree.nodes[parent].size += tree.nodes[index].size;
            }
        }
        for index in 0..tree.nodes.len() {
            let mut children = std::mem::take(&mut tree.nodes[index].children);
            tree.sort(&mut children);
            tree.nodes[index].children = children;
        }
        let mut top = std::mem::take(&mut tree.top);
        tree.sort(&mut top);
        tree.top = top;
        tree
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
        FileTree::new(changes.collect())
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
}
