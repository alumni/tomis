//! The list in the sidebar: things on the engine, which can be sorted and
//! filtered.

use std::cmp::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::{List as Rows, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IndexPath, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, Entity, EventEmitter, MouseButton, MouseDownEvent, Render,
    ScrollStrategy, SharedString, Subscription, TestSupportExt as _, Window, div, px,
};

use crate::stores::{Connection, EngineStore};

/// Something with a row of its own.
pub trait Row: Clone + PartialEq + 'static {
    /// What one is called, such as "container".
    const ONE: &'static str;
    /// What several are called, such as "Containers".
    const TITLE: &'static str;
    /// What the rows can be sorted by. The first is the name of the thing.
    const COLUMNS: &'static [&'static str];
    /// Whether the end of a name tells more than its start, when there isn't
    /// room for all of it.
    const ENDS_MATTER: bool = false;

    fn all(store: &EngineStore) -> Vec<Self>;
    /// Whether the list has arrived, so an empty one means there are none.
    fn is_loaded(store: &EngineStore) -> bool {
        store.is_loaded()
    }

    /// The same for as long as the thing exists.
    fn key(&self) -> String;
    fn text(&self, column: usize) -> SharedString;
    /// What's most worth knowing, for the line below the name.
    fn summary(&self) -> Vec<SharedString>;
    /// How two compare in a column.
    fn compare(&self, other: &Self, column: usize) -> Ordering;
    /// The order until the user picks one.
    fn default_order(&self, other: &Self) -> Ordering;
    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu;

    /// Text the filter covers beyond what the columns say.
    fn hidden_text(&self) -> Vec<&str> {
        Vec::new()
    }

    /// Shown before the name.
    fn mark(&self, _store: &EngineStore, _cx: &App) -> Option<AnyElement> {
        None
    }
}

/// What the user wants the rows sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sort {
    column: usize,
    is_reversed: bool,
}

impl Sort {
    /// What picking a column leads to. The same one again turns it around.
    fn pick(current: Option<Self>, column: usize) -> Self {
        let current = current.filter(|sort| sort.column == column);
        Self {
            column,
            is_reversed: current.is_some_and(|sort| !sort.is_reversed),
        }
    }
}

fn arrange<R: Row>(rows: Vec<R>, filter: &str, sort: Option<Sort>) -> Vec<R> {
    let mut rows: Vec<_> = rows
        .into_iter()
        .filter(|row| matches(row, filter))
        .collect();
    rows.sort_by(|a, b| {
        let order = match sort {
            None => a.default_order(b),
            Some(sort) => a.compare(b, sort.column),
        };
        // Settles ties, so rows don't jump around.
        let order = order
            .then_with(|| compare_text(&a.text(0), &b.text(0)))
            .then_with(|| a.key().cmp(&b.key()));
        if sort.is_some_and(|sort| sort.is_reversed) {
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

/// Puts the parts that aren't empty in one line.
fn join(parts: Vec<SharedString>) -> String {
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join(" · ")
}

/// Why there are no rows.
fn nothing<R: Row>(store: &EngineStore) -> String {
    if R::is_loaded(store) {
        format!("No {} yet", R::TITLE.to_lowercase())
    } else if matches!(store.connection(), Connection::Unavailable(_)) {
        "Not connected".to_owned()
    } else {
        "Loading…".to_owned()
    }
}

/// A line of text in the middle of what's empty.
fn centred(text: String, cx: &App) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .p_4()
        .text_sm()
        .text_center()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// A button next to the title of a list.
pub fn tool(id: &'static str, icon: IconName, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    Button::new(id)
        .icon(icon)
        .tooltip(label.clone())
        .accessibility_label(label)
        .ghost()
        .small()
}

struct Delegate<R> {
    store: Entity<EngineStore>,
    /// What's shown: only what matches the filter, in the chosen order.
    rows: Vec<R>,
    filter: String,
    sort: Option<Sort>,
    /// The key of the row that the context menu is for.
    menu_for: Option<String>,
}

impl<R: Row> Delegate<R> {
    fn reload(&mut self, cx: &App) {
        self.rows = arrange(R::all(self.store.read(cx)), &self.filter, self.sort);
    }

    fn position(&self, key: &str) -> Option<IndexPath> {
        let row = self.rows.iter().position(|row| row.key() == key)?;
        Some(IndexPath::new(row))
    }

    fn key_at(&self, index: Option<IndexPath>) -> Option<String> {
        Some(self.rows.get(index?.row)?.key())
    }
}

impl<R: Row> ListDelegate for Delegate<R> {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.rows.len()
    }

    fn item_accessibility_label(&self, index: IndexPath, _: &App) -> Option<SharedString> {
        Some(self.rows.get(index.row)?.text(0))
    }

    fn render_item(
        &mut self,
        index: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let row = self.rows.get(index.row)?;
        let mark = row.mark(self.store.read(cx), cx);
        let has_mark = mark.is_some();
        let name = h_flex().w_full().gap_2().children(mark).child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(R::ENDS_MATTER, |name| name.text_ellipsis_start())
                .child(row.text(0)),
        );
        let summary = div()
            .w_full()
            // Below the name, past the mark.
            .when(has_mark, |summary| summary.pl_5())
            .truncate()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(join(row.summary()));
        let full_name = row.text(0);
        Some(
            ListItem::new(index)
                .tooltip(move |window, cx| Tooltip::new(full_name.clone()).build(window, cx))
                .px_3()
                .py_1p5()
                .text_sm()
                .child(name)
                .child(summary),
        )
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let text = if self.filter.is_empty() || !R::is_loaded(store) {
            nothing::<R>(store)
        } else {
            format!("No {} match the filter", R::TITLE.to_lowercase())
        };
        centred(text, cx)
    }

    fn set_selected_index(
        &mut self,
        index: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.menu_for = self.key_at(index);
    }

    fn set_right_clicked_index(
        &mut self,
        index: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.menu_for = self.key_at(index);
    }
}

/// The user picked a row, by its key.
pub struct Selected(pub String);

type Part = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// The rows with their title and filter.
pub struct List<R: Row> {
    store: Entity<EngineStore>,
    rows: Entity<ListState<Delegate<R>>>,
    /// The key of the selected row. The rows themselves only know where it is,
    /// which changes as others come and go.
    selected: Option<String>,
    /// Whether the selected row may be out of sight.
    is_to_be_revealed: bool,
    filter: Entity<InputState>,
    tools: Option<Part>,
    /// Between the filter and the rows.
    banner: Option<Part>,
    _subscriptions: Vec<Subscription>,
}

impl<R: Row> EventEmitter<Selected> for List<R> {}

impl<R: Row> List<R> {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut delegate = Delegate::<R> {
            store: store.clone(),
            rows: Vec::new(),
            filter: String::new(),
            sort: None,
            menu_for: None,
        };
        delegate.reload(cx);
        let rows = cx.new(|cx| ListState::new(delegate, window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![
            cx.observe(&store, |this, _, cx| this.reload(cx)),
            // Whatever has changed, the highlight may be in the wrong place.
            cx.observe_in(&cx.entity(), window, |this, _, window, cx| {
                this.follow_selection(window, cx);
            }),
            cx.subscribe(&rows, |this, rows, event, cx| {
                // Escape has deselected the row, which isn't for it to decide.
                cx.notify();
                if let ListEvent::Select(index) | ListEvent::Confirm(index) = event
                    && let Some(key) = rows.read(cx).delegate().key_at(Some(*index))
                {
                    this.selected = Some(key.clone());
                    cx.emit(Selected(key));
                }
            }),
            cx.subscribe(&filter, |this, filter, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = filter.read(cx).value().trim().to_lowercase();
                    this.rows.update(cx, |rows, _| {
                        rows.delegate_mut().filter = text;
                    });
                    this.reload(cx);
                }
            }),
        ];
        Self {
            store,
            rows,
            selected: None,
            is_to_be_revealed: false,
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
        self.rows.update(cx, |rows, cx| {
            rows.delegate_mut().reload(cx);
            cx.notify();
        });
        cx.notify();
    }

    /// Highlights a row by its key, as soon as it's there and the filter lets
    /// it show.
    pub fn select(&mut self, key: &str, cx: &mut Context<Self>) {
        self.selected = Some(key.to_owned());
        self.is_to_be_revealed = true;
        // The store may have told others about the row first.
        self.reload(cx);
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        cx.notify();
    }

    /// What to show in place of the details while nothing is selected.
    pub fn hint(&self, cx: &App) -> AnyElement {
        let store = self.store.read(cx);
        let text = if R::all(store).is_empty() {
            nothing::<R>(store)
        } else {
            let article = if R::ONE.starts_with(['a', 'e', 'i', 'o', 'u']) {
                "an"
            } else {
                "a"
            };
            format!("Select {article} {} to see its details", R::ONE)
        };
        div()
            .id("hint")
            .test_support()
            .aria_label(text.clone())
            .size_full()
            .child(centred(text, cx))
            .into_any_element()
    }

    fn sort(&mut self, sort: Option<Sort>, cx: &mut Context<Self>) {
        self.rows
            .update(cx, |rows, _| rows.delegate_mut().sort = sort);
        self.is_to_be_revealed = true;
        self.reload(cx);
    }

    fn sort_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<R> {
        let list = cx.weak_entity();
        tool("sort", IconName::ArrowUpDown, "Sort").dropdown_menu_with_anchor(
            Anchor::TopLeft,
            move |menu, _, cx| {
                let Some(current) = list.upgrade() else {
                    return menu;
                };
                let current = current.read(cx).rows.read(cx).delegate().sort;
                let item = |label: SharedString, is_current, sort| {
                    let list = list.clone();
                    PopupMenuItem::new(label)
                        .checked(is_current)
                        .on_click(move |_, _, cx| {
                            list.update(cx, |list, cx| list.sort(sort, cx)).ok();
                        })
                };
                let menu = menu
                    .item(item("Usual order".into(), current.is_none(), None))
                    .separator();
                let columns = R::COLUMNS.iter().enumerate();
                columns.fold(menu, |menu, (column, name)| {
                    let current = current.filter(|sort| sort.column == column);
                    let label = match current {
                        Some(sort) if sort.is_reversed => format!("{name} (reversed)").into(),
                        _ => (*name).into(),
                    };
                    let sort = Sort::pick(current, column);
                    menu.item(item(label, current.is_some(), Some(sort)))
                })
            },
        )
    }

    /// Puts the highlight where the selected row is now.
    fn follow_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reveal = std::mem::take(&mut self.is_to_be_revealed);
        self.rows.update(cx, |rows, cx| {
            let key = self.selected.as_ref();
            let index = key.and_then(|key| rows.delegate().position(key));
            if rows.selected_index() != index {
                rows.set_selected_index(index, window, cx);
                cx.notify();
            }
            if reveal && let Some(index) = index {
                rows.scroll_to_item(index, ScrollStrategy::Nearest, window, cx);
            }
        });
    }
}

impl<R: Row> Render for List<R> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = R::TITLE.to_lowercase();
        let tools = self.tools.as_ref().map(|tools| tools(window, cx));
        let banner = self.banner.as_ref().map(|banner| banner(window, cx));
        let (clicked, menu_rows) = (self.rows.clone(), self.rows.clone());
        let rows = div()
            .id("rows")
            .flex_1()
            .min_h_0()
            // A row says so itself right after, if it was one.
            .capture_any_mouse_down(move |event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Right {
                    clicked.update(cx, |rows, cx| {
                        rows.set_right_clicked_index(None, window, cx);
                    });
                }
            })
            .child(Rows::new(&self.rows))
            .context_menu(move |menu, _, cx| {
                let delegate = menu_rows.read(cx).delegate();
                let key = delegate.menu_for.as_ref();
                let row = key.and_then(|key| delegate.rows.iter().find(|row| row.key() == *key));
                match row {
                    Some(row) => row.menu(menu, &delegate.store, cx),
                    None => menu,
                }
            });
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(40.))
                    .pl_3()
                    .pr_2()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .child(R::TITLE),
                    )
                    .children(tools)
                    .child(self.sort_menu(cx)),
            )
            .child(
                div().flex_none().px_2().pb_2().child(
                    Input::new(&self.filter)
                        .id(SharedString::from(format!("filter-{name}")))
                        .aria_label(format!("Filter {name}"))
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true)
                        .small(),
                ),
            )
            .children(banner)
            .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, PartialEq)]
    struct Thing(&'static str, u32);

    impl Row for Thing {
        const ONE: &'static str = "thing";
        const TITLE: &'static str = "Things";
        const COLUMNS: &'static [&'static str] = &["Name", "Size"];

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

        fn summary(&self) -> Vec<SharedString> {
            vec![self.text(1)]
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

    fn names(filter: &str, sort: Option<Sort>) -> Vec<&'static str> {
        let things = vec![Thing("web", 5), Thing("Db", 10), Thing("cache", 10)];
        let rows = arrange(things, filter, sort);
        rows.into_iter().map(|thing| thing.0).collect()
    }

    #[test]
    fn rows_have_their_own_order_until_sorted() {
        assert_eq!(names("", None), ["cache", "Db", "web"]);
        let by_size = Sort::pick(None, 1);
        assert_eq!(names("", Some(by_size)), ["web", "cache", "Db"]);
    }

    #[test]
    fn names_are_sorted_without_regard_to_case() {
        let by_name = Sort::pick(None, 0);
        assert_eq!(names("", Some(by_name)), ["cache", "Db", "web"]);
        let reversed = Sort::pick(Some(by_name), 0);
        assert_eq!(names("", Some(reversed)), ["web", "Db", "cache"]);
    }

    #[test]
    fn picking_a_column_again_turns_it_around() {
        let once = Sort::pick(None, 1);
        let twice = Sort::pick(Some(once), 1);
        assert!(!once.is_reversed && twice.is_reversed);
        assert_eq!(Sort::pick(Some(twice), 1), once);
        assert!(!Sort::pick(Some(twice), 0).is_reversed);
    }

    #[test]
    fn the_filter_covers_every_column_and_hidden_text() {
        let filtered = |filter| names(filter, None);
        assert_eq!(filtered("we"), ["web"]);
        assert_eq!(filtered("10 items"), ["cache", "Db"]);
        assert_eq!(filtered("shop"), ["Db"]);
        assert!(filtered("nothing").is_empty());
    }

    #[test]
    fn a_summary_skips_what_is_empty() {
        let parts =
            |parts: &[&'static str]| join(parts.iter().map(|part| (*part).into()).collect());
        assert_eq!(parts(&["Running", "", "nginx"]), "Running · nginx");
        assert_eq!(parts(&[""]), "");
    }
}
