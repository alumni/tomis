use std::cmp::Ordering;

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_kit::component::{
    ActiveTheme as _, SelectionKey, Sizable as _, h_flex, menu::PopupMenu, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Hsla, SharedString, Window, div, px};
use tomis_engine::ContainerAction;
use tomis_engine::model::{Container, ContainerState};

use super::container_actions;
use crate::stores::EngineStore;
use crate::time;

const NAME: usize = 0;
const STATE: usize = 1;
const IMAGE: usize = 2;
const PORTS: usize = 3;
const CREATED: usize = 4;

const MENU: &[ContainerAction] = &[
    ContainerAction::Start,
    ContainerAction::Resume,
    ContainerAction::Stop,
    ContainerAction::Restart,
    ContainerAction::Pause,
    ContainerAction::Kill,
];

pub struct ContainerTable {
    store: Entity<EngineStore>,
    /// What's shown: only what matches the filter, in the chosen order.
    rows: Vec<Container>,
    filter: String,
    sort: (usize, ColumnSort),
}

impl ContainerTable {
    pub fn new(store: Entity<EngineStore>) -> Self {
        Self {
            store,
            rows: Vec::new(),
            filter: String::new(),
            sort: (NAME, ColumnSort::Default),
        }
    }

    pub fn rows(&self) -> &[Container] {
        &self.rows
    }

    pub fn set_filter(&mut self, filter: &str) {
        self.filter = filter.trim().to_lowercase();
    }

    /// Takes the rows from the store again.
    pub fn reload(&mut self, cx: &App) {
        self.rows = arrange(self.store.read(cx).containers(), &self.filter, self.sort);
    }

    fn text(&self, row: usize, column: usize) -> SharedString {
        let container = &self.rows[row];
        match column {
            NAME => container.name.clone().into(),
            STATE => state_text(container),
            IMAGE => container.image.clone().into(),
            PORTS => container.ports_label().into(),
            _ => time::ago(container.created, time::now()).into(),
        }
    }
}

/// The engine's wording says more than the state, but Podman leaves it empty
/// for containers that never ran.
pub fn state_text(container: &Container) -> SharedString {
    if container.status.is_empty() {
        container.state.label().into()
    } else {
        container.status.clone().into()
    }
}

fn arrange(
    containers: &[Container],
    filter: &str,
    (column, sort): (usize, ColumnSort),
) -> Vec<Container> {
    let mut rows: Vec<_> = containers
        .iter()
        .filter(|container| matches(container, filter))
        .cloned()
        .collect();
    // The newest comes first until the user picks an order. Names settle ties,
    // so rows don't jump around.
    let newest = |a: &Container, b: &Container| b.created.cmp(&a.created);
    let by_column = |a: &Container, b: &Container| match column {
        NAME => Ordering::Equal,
        STATE => a.state.cmp(&b.state),
        IMAGE => a.image.cmp(&b.image),
        PORTS => a.ports.cmp(&b.ports),
        _ => newest(a, b),
    };
    let by_name = |a: &Container, b: &Container| {
        (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id))
    };
    rows.sort_by(|a, b| {
        let order = match sort {
            ColumnSort::Default => newest(a, b),
            _ => by_column(a, b),
        };
        let order = order.then_with(|| by_name(a, b));
        if sort == ColumnSort::Descending {
            order.reverse()
        } else {
            order
        }
    });
    rows
}

fn matches(container: &Container, filter: &str) -> bool {
    filter.is_empty()
        || container.id.starts_with(filter)
        || [
            container.name.as_str(),
            &container.image,
            container.state.label(),
            &container.status,
            &container.ports_label(),
            container.compose_project.as_deref().unwrap_or_default(),
        ]
        .into_iter()
        .any(|text| text.to_lowercase().contains(filter))
}

fn state_color(state: ContainerState, cx: &App) -> Hsla {
    match state {
        ContainerState::Running => cx.theme().success,
        ContainerState::Paused | ContainerState::Restarting | ContainerState::Stopping => {
            cx.theme().warning
        }
        ContainerState::Dead => cx.theme().danger,
        ContainerState::Created | ContainerState::Exited | ContainerState::Unknown => {
            cx.theme().muted_foreground
        }
    }
}

/// A dot in the state's colour, or a spinner while something is being done.
pub fn state_mark(container: &Container, store: &EngineStore, cx: &App) -> impl IntoElement {
    let busy = store.engine().is_some() && !store.is_ready(&container.id);
    div()
        .flex_none()
        .flex()
        .size_3()
        .items_center()
        .justify_center()
        .map(|mark| {
            if busy {
                mark.child(Spinner::new().xsmall())
            } else {
                mark.child(
                    div()
                        .size_2()
                        .rounded_full()
                        .bg(state_color(container.state, cx)),
                )
            }
        })
}

impl TableDelegate for ContainerTable {
    fn columns_count(&self, _: &App) -> usize {
        CREATED + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, column: usize, _: &App) -> Column {
        let column = match column {
            NAME => Column::new("name", "Name").width(px(210.)),
            STATE => Column::new("state", "State").width(px(190.)),
            IMAGE => Column::new("image", "Image").width(px(240.)),
            PORTS => Column::new("ports", "Ports").width(px(130.)),
            _ => Column::new("created", "Created").width(px(120.)),
        };
        column.sortable()
    }

    fn fill_column(&self, column: usize, _: &App) -> bool {
        column == IMAGE
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, column))
    }

    /// Keeps the selection on its container when rows move.
    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        let container = self.rows.get(row)?;
        Some(SharedString::from(container.id.clone()).into())
    }

    fn perform_sort(
        &mut self,
        column: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.sort = (column, sort);
        self.reload(cx);
    }

    fn context_menu(
        &mut self,
        row: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        match self.rows.get(row) {
            Some(container) => {
                container_actions::add_to_menu(menu, MENU, container, &self.store, cx)
            }
            None => menu,
        }
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = div().truncate().child(self.text(row, column));
        if column != STATE {
            return text.into_any_element();
        }
        h_flex()
            .gap_2()
            .child(state_mark(&self.rows[row], self.store.read(cx), cx))
            .child(text)
            .into_any_element()
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let text = if !store.is_loaded() {
            "Loading…"
        } else if store.containers().is_empty() {
            "No containers yet"
        } else {
            "No containers match the filter"
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(name: &str, state: ContainerState, created: i64) -> Container {
        Container {
            id: format!("id-{name}"),
            name: name.to_owned(),
            image: format!("registry/{name}:1"),
            state,
            status: String::new(),
            ports: Vec::new(),
            created,
            compose_project: (name == "Db").then(|| "Shop".to_owned()),
        }
    }

    fn names(filter: &str, column: usize, sort: ColumnSort) -> Vec<String> {
        let containers = [
            container("web", ContainerState::Exited, 1),
            container("Db", ContainerState::Running, 2),
            container("cache", ContainerState::Running, 3),
        ];
        let rows = arrange(&containers, filter, (column, sort));
        rows.into_iter().map(|container| container.name).collect()
    }

    #[test]
    fn the_newest_comes_first_until_sorted() {
        assert_eq!(names("", NAME, ColumnSort::Default), ["cache", "Db", "web"]);
        assert_eq!(
            names("", CREATED, ColumnSort::Descending),
            ["web", "Db", "cache"]
        );
    }

    #[test]
    fn sorting_ignores_case_and_settles_ties_by_name() {
        assert_eq!(
            names("", NAME, ColumnSort::Descending),
            ["web", "Db", "cache"]
        );
        assert_eq!(
            names("", STATE, ColumnSort::Ascending),
            ["cache", "Db", "web"]
        );
    }

    #[test]
    fn the_filter_covers_names_states_images_and_projects() {
        let filtered = |filter| names(filter, NAME, ColumnSort::Default);
        assert_eq!(filtered("running"), ["cache", "Db"]);
        assert_eq!(filtered("web:1"), ["web"]);
        assert_eq!(filtered("shop"), ["Db"]);
        assert_eq!(filtered("id-we"), ["web"]);
        assert!(filtered("nothing").is_empty());
    }
}
