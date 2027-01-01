//! The list in the sidebar: things on the engine, which can be sorted,
//! filtered and grouped.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::{List as Rows, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IndexPath, Selectable as _, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, ElementId, Entity, EventEmitter, HighlightStyle, MouseButton,
    MouseDownEvent, Render, ScrollStrategy, SharedString, StyledText, Subscription,
    TestSupportExt as _, WeakEntity, Window, div, px,
};

use tomis_engine::resources::name_parts;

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

    /// The whole name, and what the mark means if that takes words.
    fn tooltip(&self) -> SharedString {
        self.text(0)
    }

    /// What the rows can be grouped by, in the words of a menu.
    const GROUPINGS: &'static [&'static str] = &[];

    /// What it's listed under with one of the groupings, from the outside in.
    fn groups(&self, _store: &EngineStore, _grouping: usize) -> Vec<Group> {
        Vec::new()
    }

    /// What to call it, which below the groups of a grouping may leave out
    /// what they say.
    fn shown_name(&self, _grouping: Option<usize>) -> Name {
        Name::plain(self.text(0))
    }
}

/// A name whose start and end may say less than the rest, such as the
/// registry and the tag of an image. Those are fainter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Name {
    pub start: String,
    pub main: String,
    pub end: String,
}

impl Name {
    pub fn plain(name: impl Into<String>) -> Self {
        Self {
            main: name.into(),
            ..Default::default()
        }
    }

    /// The name of an image, as it's written.
    pub fn image(name: &str) -> Self {
        name_parts(name).into()
    }

    pub fn text(&self) -> String {
        [&*self.start, &self.main, &self.end].concat()
    }

    /// One text, so that it's cut as one where there's no room.
    pub fn render(&self, cx: &App) -> AnyElement {
        StyledText::new(self.text())
            .with_highlights(self.faint(cx))
            .into_any_element()
    }

    /// As `render`, and the text can be selected.
    pub fn selectable(&self, id: impl Into<ElementId>, cx: &App) -> AnyElement {
        SelectableText::new(id, self.text())
            .in_paint_order()
            .highlights(self.faint(cx))
            .into_any_element()
    }

    fn faint(&self, cx: &App) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> + use<> {
        let style = HighlightStyle {
            color: Some(cx.theme().muted_foreground),
            ..Default::default()
        };
        let main = self.start.len()..self.start.len() + self.main.len();
        let faint = [0..main.start, main.end..self.text().len()];
        let faint = faint.into_iter().filter(|part| !part.is_empty());
        faint.map(move |part| (part, style))
    }
}

impl<T: Into<String>> From<[T; 3]> for Name {
    fn from([start, main, end]: [T; 3]) -> Self {
        Self {
            start: start.into(),
            main: main.into(),
            end: end.into(),
        }
    }
}

/// What has rows of its own, such as a pod.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Group {
    pub name: Name,
    /// What it is, such as "pod", where the name doesn't tell.
    pub kind: Option<&'static str>,
}

impl Group {
    fn label(&self) -> String {
        self.shown_name().text()
    }

    /// The name and what it is.
    fn shown_name(&self) -> Name {
        let mut name = self.name.clone();
        if let Some(kind) = self.kind {
            name.main = format!("{}{} ({kind})", name.main, name.end);
            name.end.clear();
        }
        name
    }
}

/// A line of the list.
#[derive(Debug, PartialEq)]
enum Entry<R> {
    /// Above what's in it, or in place of that.
    Group {
        /// The group after those it's in, from the outside in.
        path: Vec<Group>,
        /// How many rows it has, shown or not.
        size: usize,
        is_collapsed: bool,
    },
    Row {
        row: R,
        /// How many groups it's in.
        depth: usize,
    },
}

/// A row and the groups it's in, from the outside in.
type Grouped<R> = (R, Vec<Group>);

/// Puts the rows of a group together, where the first of them is.
fn grouped<R>(rows: Vec<Grouped<R>>, collapsed: &HashSet<Vec<Group>>) -> Vec<Entry<R>> {
    let mut entries = Vec::new();
    nest(rows, &mut Vec::new(), collapsed, &mut entries);
    entries
}

/// Adds the rows of the group at the end of the path, or all if it's empty.
fn nest<R>(
    rows: Vec<Grouped<R>>,
    path: &mut Vec<Group>,
    collapsed: &HashSet<Vec<Group>>,
    entries: &mut Vec<Entry<R>>,
) {
    let depth = path.len();
    let mut places: Vec<(Option<Group>, Vec<Grouped<R>>)> = Vec::new();
    for row in rows {
        let group = row.1.get(depth).cloned();
        let place = group.as_ref().and_then(|group| {
            let mut places = places.iter_mut();
            places.find(|(other, _)| other.as_ref() == Some(group))
        });
        match place {
            Some((_, rows)) => rows.push(row),
            None => places.push((group, vec![row])),
        }
    }
    for (group, rows) in places {
        let Some(group) = group else {
            let rows = rows.into_iter();
            entries.extend(rows.map(|(row, _)| Entry::Row { row, depth }));
            continue;
        };
        path.push(group);
        let is_collapsed = collapsed.contains(path.as_slice());
        entries.push(Entry::Group {
            path: path.clone(),
            size: rows.len(),
            is_collapsed,
        });
        if !is_collapsed {
            nest(rows, path, collapsed, entries);
        }
        path.pop();
    }
}

/// How far from the left something in that many groups starts: below the name
/// of the group, past its arrow.
fn indent(depth: usize) -> gpui_kit::Pixels {
    px(12. + 20. * depth as f32)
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

struct Delegate<R: Row> {
    store: Entity<EngineStore>,
    /// The groups are collapsed through it.
    list: WeakEntity<List<R>>,
    /// What's shown: only what matches the filter, in the chosen order.
    entries: Vec<Entry<R>>,
    filter: String,
    sort: Option<Sort>,
    /// Which of the groupings the rows are grouped by, if any.
    grouping: Option<usize>,
    /// The groups whose rows are hidden, each after those it's in.
    collapsed: HashSet<Vec<Group>>,
    /// The same for what the filter found, which starts out in full view.
    collapsed_found: HashSet<Vec<Group>>,
    /// The key of the row that the context menu is for.
    menu_for: Option<String>,
}

impl<R: Row> Delegate<R> {
    fn reload(&mut self, cx: &App) {
        let store = self.store.read(cx);
        let rows = arrange(R::all(store), &self.filter, self.sort);
        let rows = rows.into_iter().map(|row| {
            let groups = self.grouping.map(|grouping| row.groups(store, grouping));
            (row, groups.unwrap_or_default())
        });
        self.entries = grouped(rows.collect(), self.collapsed());
    }

    fn collapsed(&self) -> &HashSet<Vec<Group>> {
        if self.filter.is_empty() {
            &self.collapsed
        } else {
            &self.collapsed_found
        }
    }

    fn collapsed_mut(&mut self) -> &mut HashSet<Vec<Group>> {
        if self.filter.is_empty() {
            &mut self.collapsed
        } else {
            &mut self.collapsed_found
        }
    }

    fn rows(&self) -> impl Iterator<Item = &R> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Row { row, .. } => Some(row),
            Entry::Group { .. } => None,
        })
    }

    fn row_at(&self, index: IndexPath) -> Option<&R> {
        match self.entries.get(index.row)? {
            Entry::Row { row, .. } => Some(row),
            Entry::Group { .. } => None,
        }
    }

    fn position(&self, key: &str) -> Option<IndexPath> {
        let is_it = |entry: &Entry<R>| matches!(entry, Entry::Row { row, .. } if row.key() == key);
        Some(IndexPath::new(self.entries.iter().position(is_it)?))
    }

    fn key_at(&self, index: Option<IndexPath>) -> Option<String> {
        Some(self.row_at(index?)?.key())
    }

    /// The name of a group and how many rows it has, in one line. A click
    /// hides or shows them.
    fn render_group(
        &self,
        index: IndexPath,
        path: &[Group],
        size: usize,
        is_collapsed: bool,
        cx: &App,
    ) -> ListItem {
        let name = path.last().map(Group::shown_name).unwrap_or_default();
        let label = name.text();
        let icon = if is_collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        let mark = h_flex().flex_none().size_3().justify_center();
        let what = if size == 1 {
            R::ONE.to_owned()
        } else {
            R::TITLE.to_lowercase()
        };
        let full_name = SharedString::from(format!("{label}: {size} {what}"));
        let size = div()
            .flex_none()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(format!("({size})"));
        // The number stays right after the name, however long that is, and on
        // the same line though it's smaller.
        let named = div()
            .flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .items_baseline()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(R::ENDS_MATTER, |name| name.text_ellipsis_start())
                    .child(name.render(cx)),
            )
            .child(size);
        let (list, depth, path) = (self.list.clone(), path.len() - 1, path.to_vec());
        let toggle = h_flex()
            .id("group")
            .w_full()
            .gap_2()
            .pl(indent(depth))
            .pr_3()
            .py_1p5()
            .cursor_pointer()
            .text_color(cx.theme().foreground)
            .hover(|row| row.bg(cx.theme().tokens.list_hover))
            .on_click(move |_, _, cx| {
                list.update(cx, |list, cx| list.toggle(&path, cx)).ok();
            })
            .child(mark.child(Icon::new(icon).xsmall()))
            .child(named);
        // The row itself can't be selected, so the click is all its own.
        ListItem::new(index)
            .tooltip(move |window, cx| Tooltip::new(full_name.clone()).build(window, cx))
            .disabled(true)
            .p_0()
            .text_sm()
            .child(toggle)
    }
}

impl<R: Row> ListDelegate for Delegate<R> {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.entries.len()
    }

    fn item_accessibility_label(&self, index: IndexPath, _: &App) -> Option<SharedString> {
        Some(match self.entries.get(index.row)? {
            Entry::Row { row, .. } => row.text(0),
            Entry::Group { path, .. } => path.last()?.label().into(),
        })
    }

    /// A group has one line, and the rows have two.
    fn variable_item_height(&self, _: &App) -> bool {
        self.grouping.is_some()
    }

    /// The arrow keys pass over the groups.
    fn is_item_disabled(&self, index: IndexPath, _: &App) -> bool {
        matches!(self.entries.get(index.row), Some(Entry::Group { .. }))
    }

    fn render_item(
        &mut self,
        index: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let (row, depth) = match self.entries.get(index.row)? {
            Entry::Row { row, depth } => (row, *depth),
            Entry::Group {
                path,
                size,
                is_collapsed,
            } => return Some(self.render_group(index, path, *size, *is_collapsed, cx)),
        };
        let short_name = row
            .shown_name(self.grouping.filter(|_| depth > 0))
            .render(cx);
        let mark = row.mark(self.store.read(cx), cx);
        let has_mark = mark.is_some();
        let name = h_flex().w_full().gap_2().children(mark).child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(R::ENDS_MATTER, |name| name.text_ellipsis_start())
                .child(short_name),
        );
        let summary = div()
            .w_full()
            // Below the name, past the mark.
            .when(has_mark, |summary| summary.pl_5())
            .truncate()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(join(row.summary()));
        let full_name = row.tooltip();
        Some(
            ListItem::new(index)
                .tooltip(move |window, cx| Tooltip::new(full_name.clone()).build(window, cx))
                .px_3()
                .pl(indent(depth))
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
/// Keeps which of the groupings the rows are grouped by.
type Save = Box<dyn Fn(Option<usize>, &mut App)>;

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
    /// There if the user can group the rows.
    save_grouping: Option<Save>,
    /// Between the filter and the rows.
    banner: Option<Part>,
    _subscriptions: Vec<Subscription>,
}

impl<R: Row> EventEmitter<Selected> for List<R> {}

impl<R: Row> List<R> {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut delegate = Delegate::<R> {
            store: store.clone(),
            list: cx.weak_entity(),
            entries: Vec::new(),
            filter: String::new(),
            sort: None,
            grouping: None,
            collapsed: HashSet::new(),
            collapsed_found: HashSet::new(),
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
                        let delegate = rows.delegate_mut();
                        delegate.filter = text;
                        // What it finds now is shown wherever it is.
                        delegate.collapsed_found.clear();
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
            save_grouping: None,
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

    /// Lets the user group the rows, starting with the grouping that was kept.
    /// It's told whenever the user changes their mind.
    pub fn with_groups(
        mut self,
        grouping: Option<usize>,
        save: impl Fn(Option<usize>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        self.save_grouping = Some(Box::new(save));
        self.rows.update(cx, |rows, cx| {
            // A newer version may have kept one that this doesn't know.
            rows.delegate_mut().grouping = grouping.filter(|kept| *kept < R::GROUPINGS.len());
            rows.delegate_mut().reload(cx);
        });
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
        self.reveal_selected(cx);
    }

    /// Shows the selected row though its groups were collapsed.
    fn reveal_selected(&mut self, cx: &mut Context<Self>) {
        self.is_to_be_revealed = true;
        let store = self.store.read(cx);
        let key = self.selected.as_ref();
        let row = key.and_then(|key| R::all(store).into_iter().find(|row| row.key() == *key));
        let grouping = self.rows.read(cx).delegate().grouping;
        if let (Some(row), Some(grouping)) = (row, grouping) {
            let path = row.groups(store, grouping);
            self.rows.update(cx, |rows, _| {
                let collapsed = rows.delegate_mut().collapsed_mut();
                for depth in 1..=path.len() {
                    collapsed.remove(&path[..depth]);
                }
            });
        }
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

    fn toggle(&mut self, path: &[Group], cx: &mut Context<Self>) {
        self.rows.update(cx, |rows, _| {
            let collapsed = rows.delegate_mut().collapsed_mut();
            if !collapsed.remove(path) {
                collapsed.insert(path.to_vec());
            }
        });
        self.reload(cx);
    }

    fn set_grouping(&mut self, grouping: Option<usize>, cx: &mut Context<Self>) {
        self.rows
            .update(cx, |rows, _| rows.delegate_mut().grouping = grouping);
        if let Some(save) = &self.save_grouping {
            save(grouping, cx);
        }
        self.reveal_selected(cx);
    }

    /// A button if there's one way to group the rows, and a menu if there are
    /// more.
    fn group_tool(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.save_grouping.as_ref()?;
        if R::GROUPINGS.is_empty() {
            return None;
        }
        let current = self.rows.read(cx).delegate().grouping;
        if let [only] = R::GROUPINGS {
            let next = if current.is_some() { None } else { Some(0) };
            let label = format!("Group {}", only.to_lowercase());
            let button = tool("group", IconName::ListTree, label)
                .selected(current.is_some())
                .on_click(cx.listener(move |this, _, _, cx| this.set_grouping(next, cx)));
            return Some(button.into_any_element());
        }
        let list = cx.weak_entity();
        let button = tool("group", IconName::ListTree, "Group").selected(current.is_some());
        let menu = button.dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, cx| {
            let Some(current) = list.upgrade() else {
                return menu;
            };
            let current = current.read(cx).rows.read(cx).delegate().grouping;
            let item = |label: &'static str, grouping| {
                let list = list.clone();
                PopupMenuItem::new(label)
                    .checked(current == grouping)
                    .on_click(move |_, _, cx| {
                        list.update(cx, |list, cx| list.set_grouping(grouping, cx))
                            .ok();
                    })
            };
            let menu = menu.item(item("Not grouped", None)).separator();
            let groupings = R::GROUPINGS.iter().enumerate();
            groupings.fold(menu, |menu, (grouping, label)| {
                menu.item(item(label, Some(grouping)))
            })
        });
        Some(menu.into_any_element())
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
                let row = key.and_then(|key| delegate.rows().find(|row| row.key() == *key));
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
                    .children(self.group_tool(cx))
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

    /// The names of the groups are in brackets, and a dash is before a row for
    /// each group it's in. Slashes are between the groups a thing is in.
    fn lines(things: &[(&'static str, &str)], collapsed: &[&str]) -> Vec<String> {
        let path = |names: &str| {
            let names = names.split('/').filter(|name| !name.is_empty());
            let groups = names.map(|name| Group {
                name: Name::plain(name),
                kind: Some("pod"),
            });
            groups.collect::<Vec<_>>()
        };
        let things = things
            .iter()
            .map(|(name, groups)| (Thing(name, 0), path(groups)));
        let collapsed = collapsed.iter().map(|names| path(names)).collect();
        let entries = grouped(things.collect(), &collapsed);
        let lines = entries.into_iter().map(|entry| match entry {
            Entry::Group { path, size, .. } => {
                let indent = "  ".repeat(path.len() - 1);
                format!("{indent}[{} {size}]", path[path.len() - 1].label())
            }
            Entry::Row { row, depth } => format!("{}{}", "- ".repeat(depth), row.0),
        });
        lines.collect()
    }

    const IN_PODS: &[(&str, &str)] = &[
        ("web", "shop"),
        ("solo", ""),
        ("db", "shop"),
        ("job", "cron"),
    ];

    #[test]
    fn a_group_is_where_its_first_row_is() {
        let all = [
            "[shop (pod) 2]",
            "- web",
            "- db",
            "solo",
            "[cron (pod) 1]",
            "- job",
        ];
        assert_eq!(lines(IN_PODS, &[]), all);
    }

    #[test]
    fn a_collapsed_group_hides_its_rows() {
        let rest = ["[shop (pod) 2]", "solo", "[cron (pod) 1]", "- job"];
        assert_eq!(lines(IN_PODS, &["shop"]), rest);
    }

    #[test]
    fn groups_can_be_in_groups() {
        let things = [
            ("a", "hub/node"),
            ("b", "quay/node"),
            ("c", "hub/node"),
            ("d", "hub"),
        ];
        let all = [
            "[hub (pod) 3]",
            "  [node (pod) 2]",
            "- - a",
            "- - c",
            "- d",
            "[quay (pod) 1]",
            "  [node (pod) 1]",
            "- - b",
        ];
        assert_eq!(lines(&things, &[]), all);
        // Only the one in that group, not its namesake.
        let rest = [
            "[hub (pod) 3]",
            "  [node (pod) 2]",
            "- d",
            "[quay (pod) 1]",
            "  [node (pod) 1]",
            "- - b",
        ];
        assert_eq!(lines(&things, &["hub/node"]), rest);
        assert_eq!(
            lines(&things, &["hub", "quay"]),
            ["[hub (pod) 3]", "[quay (pod) 1]"]
        );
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
