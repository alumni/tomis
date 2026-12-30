//! A table of things on the engine, which can be sorted and filtered.

use std::cmp::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::table::{
    Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, SelectionKey, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, Render, SharedString, Subscription, Window,
    div, px,
};

use crate::stores::EngineStore;

/// Something with a row of its own.
pub trait Row: Clone + PartialEq + 'static {
    /// What several are called, such as "Containers".
    const TITLE: &'static str;
    /// Names and widths. The first names the thing.
    const COLUMNS: &'static [(&'static str, f32)];
    /// The column that takes up the space that's left.
    const WIDEST: usize;

    fn all(store: &EngineStore) -> Vec<Self>;
    /// Whether the list has arrived, so an empty one means there are none.
    fn is_loaded(store: &EngineStore) -> bool {
        store.is_loaded()
    }

    /// The same for as long as the thing exists.
    fn key(&self) -> String;
    fn text(&self, column: usize) -> SharedString;
    /// How two compare in a column.
    fn compare(&self, other: &Self, column: usize) -> Ordering;
    /// The order until the user picks one.
    fn default_order(&self, other: &Self) -> Ordering;
    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu;

    /// Text the filter covers beyond what the columns show.
    fn hidden_text(&self) -> Vec<&str> {
        Vec::new()
    }

    /// Shown before a cell's text.
    fn mark(&self, _column: usize, _store: &EngineStore, _cx: &App) -> Option<AnyElement> {
        None
    }
}

fn arrange<R: Row>(rows: Vec<R>, filter: &str, (column, sort): (usize, ColumnSort)) -> Vec<R> {
    let mut rows: Vec<_> = rows
        .into_iter()
        .filter(|row| matches(row, filter))
        .collect();
    rows.sort_by(|a, b| {
        let order = match sort {
            ColumnSort::Default => a.default_order(b),
            _ => a.compare(b, column),
        };
        // Settles ties, so rows don't jump around.
        let order = order
            .then_with(|| compare_text(&a.text(0), &b.text(0)))
            .then_with(|| a.key().cmp(&b.key()));
        if sort == ColumnSort::Descending {
            order.reverse()
        } else {
            order
        }
    });
    rows
}

pub fn compare_text(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

fn matches<R: Row>(row: &R, filter: &str) -> bool {
    let contains = |text: &str| text.to_lowercase().contains(filter);
    filter.is_empty()
        || (0..R::COLUMNS.len()).any(|column| contains(&row.text(column)))
        || row.hidden_text().into_iter().any(contains)
}

struct Table<R> {
    store: Entity<EngineStore>,
    /// What's shown: only what matches the filter, in the chosen order.
    rows: Vec<R>,
    filter: String,
    sort: (usize, ColumnSort),
}

impl<R: Row> Table<R> {
    fn reload(&mut self, cx: &App) {
        self.rows = arrange(R::all(self.store.read(cx)), &self.filter, self.sort);
    }
}

impl<R: Row> TableDelegate for Table<R> {
    fn columns_count(&self, _: &App) -> usize {
        R::COLUMNS.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, column: usize, _: &App) -> Column {
        let (name, width) = R::COLUMNS[column];
        Column::new(name, name).width(px(width)).sortable()
    }

    fn fill_column(&self, column: usize, _: &App) -> bool {
        column == R::WIDEST
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        Some(self.rows.get(row)?.text(column))
    }

    /// Keeps the selection on its row when others come and go.
    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        Some(SharedString::from(self.rows.get(row)?.key()).into())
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
            Some(row) => row.menu(menu, &self.store, cx),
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
        let row = &self.rows[row];
        h_flex()
            .gap_2()
            .children(row.mark(column, self.store.read(cx), cx))
            .child(div().truncate().child(row.text(column)))
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let what = R::TITLE.to_lowercase();
        let text = if !R::is_loaded(self.store.read(cx)) {
            "Loading…".to_owned()
        } else if self.filter.is_empty() {
            format!("No {what} yet")
        } else {
            format!("No {what} match the filter")
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }
}

/// The user picked a row, by its key.
pub struct Selected(pub String);

type Part = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// The table with its title and filter.
pub struct List<R: Row> {
    table: Entity<TableState<Table<R>>>,
    filter: Entity<InputState>,
    tools: Option<Part>,
    /// Between the title and the table.
    banner: Option<Part>,
    _subscriptions: Vec<Subscription>,
}

impl<R: Row> EventEmitter<Selected> for List<R> {}

impl<R: Row> List<R> {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut delegate = Table::<R> {
            store: store.clone(),
            rows: Vec::new(),
            filter: String::new(),
            sort: (0, ColumnSort::Default),
        };
        delegate.reload(cx);
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .col_movable(false)
                .col_selectable(false)
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![
            cx.observe(&store, |this, _, cx| this.reload(cx)),
            cx.subscribe(&table, |_, table, event, cx| {
                if let TableEvent::SelectRow(row) = event {
                    let row = table.read(cx).delegate().rows.get(*row);
                    if let Some(key) = row.map(Row::key) {
                        cx.emit(Selected(key));
                    }
                }
            }),
            cx.subscribe(&filter, |this, filter, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = filter.read(cx).value().trim().to_lowercase();
                    this.table.update(cx, |table, _| {
                        table.delegate_mut().filter = text;
                    });
                    this.reload(cx);
                }
            }),
        ];
        Self {
            table,
            filter,
            tools: None,
            banner: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn with_tools(
        mut self,
        tools: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.tools = Some(Box::new(tools));
        self
    }

    pub fn with_banner(
        mut self,
        banner: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.banner = Some(Box::new(banner));
        self
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().reload(cx);
            table.refresh(cx);
        });
        cx.notify();
    }

    /// Highlights a row by its key, if the filter lets it show.
    pub fn select(&mut self, key: &str, cx: &mut Context<Self>) {
        // The store may have told others about the row first.
        self.reload(cx);
        self.table.update(cx, |table, cx| {
            let rows = &table.delegate().rows;
            if let Some(row) = rows.iter().position(|row| row.key() == key) {
                table.set_selected_row(row, cx);
            }
        });
    }

    pub fn clear_selection(&self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| table.clear_selection(cx));
    }
}

impl<R: Row> Render for List<R> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = R::TITLE.to_lowercase();
        let tools = self.tools.as_ref().map(|tools| tools(window, cx));
        let banner = self.banner.as_ref().map(|banner| banner(window, cx));
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(48.))
                    .px_4()
                    .gap_2()
                    .child(div().flex_1().font_semibold().child(R::TITLE))
                    .children(tools)
                    .child(
                        div().w(px(240.)).child(
                            Input::new(&self.filter)
                                .id(SharedString::from(format!("filter-{name}")))
                                .aria_label(format!("Filter {name}"))
                                .prefix(Icon::new(IconName::Search).small())
                                .cleanable(true)
                                .small(),
                        ),
                    ),
            )
            .children(banner)
            .child(
                div().flex_1().min_h_0().child(
                    DataTable::new(&self.table)
                        .accessibility_label(R::TITLE)
                        .bordered(false),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, PartialEq)]
    struct Thing(&'static str, u32);

    impl Row for Thing {
        const TITLE: &'static str = "Things";
        const COLUMNS: &'static [(&'static str, f32)] = &[("Name", 1.), ("Size", 1.)];
        const WIDEST: usize = 0;

        fn all(_: &EngineStore) -> Vec<Self> {
            Vec::new()
        }

        fn key(&self) -> String {
            self.0.to_owned()
        }

        fn text(&self, column: usize) -> SharedString {
            match column {
                0 => self.0.into(),
                _ => format!("{} items", self.1).into(),
            }
        }

        fn compare(&self, other: &Self, column: usize) -> Ordering {
            match column {
                0 => Ordering::Equal,
                _ => self.1.cmp(&other.1),
            }
        }

        fn default_order(&self, other: &Self) -> Ordering {
            other.1.cmp(&self.1)
        }

        fn menu(&self, menu: PopupMenu, _: &Entity<EngineStore>, _: &App) -> PopupMenu {
            menu
        }

        fn hidden_text(&self) -> Vec<&str> {
            vec![if self.0 == "Db" { "Shop" } else { "" }]
        }
    }

    fn names(filter: &str, column: usize, sort: ColumnSort) -> Vec<&'static str> {
        let things = vec![Thing("web", 5), Thing("Db", 10), Thing("cache", 10)];
        let rows = arrange(things, filter, (column, sort));
        rows.into_iter().map(|thing| thing.0).collect()
    }

    #[test]
    fn rows_have_their_own_order_until_sorted() {
        assert_eq!(names("", 0, ColumnSort::Default), ["cache", "Db", "web"]);
        assert_eq!(names("", 1, ColumnSort::Ascending), ["web", "cache", "Db"]);
    }

    #[test]
    fn names_are_sorted_without_regard_to_case() {
        assert_eq!(names("", 0, ColumnSort::Ascending), ["cache", "Db", "web"]);
        assert_eq!(names("", 0, ColumnSort::Descending), ["web", "Db", "cache"]);
    }

    #[test]
    fn the_filter_covers_every_column_and_hidden_text() {
        let filtered = |filter| names(filter, 0, ColumnSort::Default);
        assert_eq!(filtered("we"), ["web"]);
        assert_eq!(filtered("10 items"), ["cache", "Db"]);
        assert_eq!(filtered("shop"), ["Db"]);
        assert!(filtered("nothing").is_empty());
    }
}
