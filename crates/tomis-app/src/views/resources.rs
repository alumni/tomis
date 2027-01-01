//! Images, volumes and networks: their lists, and the details of the
//! selected one.

use std::cell::Cell;
use std::cmp::Ordering;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, Render, SharedString, Subscription, Task,
    Window, div, px,
};
use tomis_engine::model::Container;
use tomis_engine::resources::{Image, Network, Volume, split_registry};
use tomis_engine::{Details, Target};

use super::contents::{Contents, Owner};
use super::files::FilesView;
use super::layers::LayersView;
use super::list::{Group, List, Name, Row, Selected, compare_text, tool};
use super::{create, facts, pulls};
use crate::state::ImageGrouping;
use crate::stores::{EngineStore, Notice, Place, key};
use crate::{format, runtime};

/// Something on the engine, and the names of the containers that use it.
#[derive(Clone, PartialEq)]
pub struct Used<T> {
    item: T,
    by: Vec<String>,
}

impl<T: Clone> Used<T> {
    fn list(items: &[T], store: &EngineStore, uses: impl Fn(&Container, &T) -> bool) -> Vec<Self> {
        items
            .iter()
            .map(|item| Self {
                item: item.clone(),
                by: store
                    .containers()
                    .iter()
                    .filter(|container| uses(container, item))
                    .map(|container| container.name.clone())
                    .collect(),
            })
            .collect()
    }

    fn by_text(&self) -> SharedString {
        self.by.join(", ").into()
    }
}

pub fn uses_image(container: &Container, image: &Image) -> bool {
    let plain = |id: &str| id.trim_start_matches("sha256:").to_owned();
    plain(&container.image_id) == plain(&image.id)
}

pub fn uses_volume(container: &Container, volume: &Volume) -> bool {
    container.volumes.contains(&volume.name)
}

pub fn uses_network(container: &Container, network: &Network) -> bool {
    container.networks.iter().any(|name| {
        // Podman lists its default network under Docker's name.
        *name == network.name || (name == "podman" && network.name == "bridge")
    })
}

/// What the sections for images, volumes and networks differ in.
pub trait Resource: Row {
    /// What removing one means.
    const WARNING: &'static str;
    /// Offers to include what's `Unused::Named` when clearing up.
    const INCLUDE_NAMED: &'static str = "";
    /// The fact in its details that can be copied, and what the button says.
    const COPIED_FACT: Option<(&'static str, &'static str)> = None;
    /// The list of names in its details that can be copied.
    const COPIED_SECTION: Option<&'static str> = None;

    fn target(&self) -> Target;
    fn users(&self) -> &[String];
    /// Whether removing it can work.
    fn is_removable(&self) -> bool;
    /// Whether someone named it, so it may be wanted though nothing uses it.
    fn is_named(&self) -> bool {
        false
    }

    fn name(&self) -> SharedString {
        self.text(0)
    }

    /// A name in one of the lists of its details.
    fn detail_name(_section: &str, name: &str) -> Name {
        Name::plain(name)
    }

    fn add_tools(tools: gpui_kit::Div, _store: &Entity<EngineStore>) -> gpui_kit::Div {
        tools
    }

    fn banner(_store: &Entity<EngineStore>, _cx: &App) -> Option<AnyElement> {
        None
    }

    /// What else can be done with one.
    fn button(&self, _store: &Entity<EngineStore>, _cx: &App) -> Option<Button> {
        None
    }

    /// Which of the groupings was kept, if they can be grouped.
    fn grouping(_store: &EngineStore) -> Option<usize> {
        None
    }

    fn keep_grouping(_store: &EngineStore, _grouping: Option<usize>) {}
}

/// In the order of the menu.
const IMAGE_GROUPINGS: [ImageGrouping; 3] = [
    ImageGrouping::Repository,
    ImageGrouping::Registry,
    ImageGrouping::RegistryAndRepository,
];

impl Used<Image> {
    /// What its mark means.
    fn used_text(&self) -> &'static str {
        if self.by.is_empty() {
            "Not used"
        } else {
            "In use"
        }
    }
}

impl Row for Used<Image> {
    const ONE: &'static str = "image";
    const TITLE: &'static str = "Images";
    const COLUMNS: &'static [&'static str] = &["Name", "Size", "Created", "Used by"];
    // It's the version, and the start is often the same registry.
    const ENDS_MATTER: bool = true;

    fn all(store: &EngineStore) -> Vec<Self> {
        Self::list(store.images(), store, uses_image)
    }

    fn key(&self) -> String {
        key(&self.item.target())
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.item.name().into(),
            1 => format::size(self.item.size).into(),
            2 => format::ago(self.item.created, format::now()).into(),
            _ => self.by_text(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        vec![self.text(1), self.text(2)]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 => self.item.size.cmp(&other.item.size),
            2 => other.item.created.cmp(&self.item.created),
            _ => self.by.len().cmp(&other.by.len()),
        }
    }

    /// Those without a name come last.
    fn default_order(&self, other: &Self) -> Ordering {
        self.item.tag.is_none().cmp(&other.item.tag.is_none())
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        let ready = store.read(cx).is_ready(&self.key());
        let (image, creator) = (self.item.clone(), store.clone());
        let menu = menu
            .item(
                PopupMenuItem::new("Run…")
                    .icon(IconName::Play)
                    .disabled(!ready)
                    .on_click(move |_, window, cx| run(&image, &creator, window, cx)),
            )
            .separator();
        remove_item(self, menu, store, cx)
    }

    fn hidden_text(&self) -> Vec<&str> {
        vec![&self.item.id]
    }

    /// A dot if a container uses it, and a ring if none does.
    fn mark(&self, _: &EngineStore, cx: &App) -> Option<AnyElement> {
        let dot = div().size_2().rounded_full().map(|dot| {
            if self.by.is_empty() {
                dot.border_1().border_color(cx.theme().muted_foreground)
            } else {
                dot.bg(cx.theme().success)
            }
        });
        let mark = h_flex()
            .id("used")
            .flex_none()
            .size_3()
            .justify_center()
            .aria_label(self.used_text());
        Some(mark.child(dot).into_any_element())
    }

    fn tooltip(&self) -> SharedString {
        format!("{} · {}", self.text(0), self.used_text()).into()
    }

    const GROUPINGS: &'static [&'static str] =
        &["By repository", "By registry", "By registry and repository"];

    /// One whose repository isn't known stays by itself.
    fn groups(&self, _: &EngineStore, grouping: usize) -> Vec<Group> {
        let Some(repository) = self.item.repository() else {
            return Vec::new();
        };
        let group = |name: Name| Group { name, kind: None };
        let [registry, path, _] = self.item.name_parts();
        // Docker leaves out its own registry.
        let (whole, _) = split_registry(repository);
        match IMAGE_GROUPINGS.get(grouping) {
            Some(ImageGrouping::Registry) => vec![group(Name::plain(whole))],
            Some(ImageGrouping::RegistryAndRepository) => {
                vec![group(Name::plain(whole)), group(Name::plain(path))]
            }
            _ => vec![group([registry.as_str(), &path, ""].into())],
        }
    }

    /// Without what's right above.
    fn shown_name(&self, grouping: Option<usize>) -> Name {
        let [registry, path, version] = self.item.name_parts();
        match grouping.and_then(|grouping| IMAGE_GROUPINGS.get(grouping)) {
            None => [registry, path, version].into(),
            Some(ImageGrouping::Registry) => [String::new(), path, version].into(),
            Some(_) => Name::plain(self.item.version()),
        }
    }
}

impl Resource for Used<Image> {
    const WARNING: &'static str = "To use it again, you'll have to pull or build it again. Another name for the same \
         image keeps working.";
    const INCLUDE_NAMED: &'static str = "Also remove images that have a name";
    const COPIED_FACT: Option<(&'static str, &'static str)> = Some(("ID", "Copy the ID"));
    const COPIED_SECTION: Option<&'static str> = Some("Names");

    fn target(&self) -> Target {
        self.item.target()
    }

    fn users(&self) -> &[String] {
        &self.by
    }

    /// One of several names can go even while a container uses the image, so
    /// the engine decides.
    fn is_removable(&self) -> bool {
        true
    }

    fn is_named(&self) -> bool {
        self.item.tag.is_some()
    }

    fn detail_name(section: &str, name: &str) -> Name {
        match section {
            "Names" => Name::image(name),
            _ => Name::plain(name),
        }
    }

    fn add_tools(tools: gpui_kit::Div, store: &Entity<EngineStore>) -> gpui_kit::Div {
        tools.child(pulls::button(store))
    }

    fn grouping(store: &EngineStore) -> Option<usize> {
        let kept = store.image_grouping()?;
        IMAGE_GROUPINGS
            .iter()
            .position(|grouping| *grouping == kept)
    }

    fn keep_grouping(store: &EngineStore, grouping: Option<usize>) {
        let grouping = grouping.and_then(|grouping| IMAGE_GROUPINGS.get(grouping));
        store.set_image_grouping(grouping.copied());
    }

    fn banner(store: &Entity<EngineStore>, cx: &App) -> Option<AnyElement> {
        pulls::list(store, cx)
    }

    fn button(&self, store: &Entity<EngineStore>, cx: &App) -> Option<Button> {
        let ready = store.read(cx).is_ready(&self.key());
        let (image, store) = (self.item.clone(), store.clone());
        Some(
            Button::new("run-image")
                .icon(IconName::Play)
                .tooltip("Run…")
                .accessibility_label("Run")
                .ghost()
                .small()
                .disabled(!ready)
                .on_click(move |_, window, cx| run(&image, &store, window, cx)),
        )
    }
}

/// Opens the form for a container of this image.
fn run(image: &Image, store: &Entity<EngineStore>, window: &mut Window, cx: &mut App) {
    let Target::Image(name) = image.target() else {
        return;
    };
    create::open(store, Some(&name), window, cx);
}

impl Row for Used<Volume> {
    const ONE: &'static str = "volume";
    const TITLE: &'static str = "Volumes";
    const COLUMNS: &'static [&'static str] = &["Name", "Project", "Created", "Used by"];

    fn all(store: &EngineStore) -> Vec<Self> {
        Self::list(store.volumes(), store, uses_volume)
    }

    fn key(&self) -> String {
        key(&self.item.target())
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.item.name.clone().into(),
            1 => self.item.compose_project.clone().unwrap_or_default().into(),
            2 => format::local(&self.item.created).into(),
            _ => self.by_text(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        let used = if self.by.is_empty() {
            "Unused".into()
        } else {
            self.by_text()
        };
        vec![self.text(1), used]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 | 2 => compare_text(&self.text(column), &other.text(column)),
            _ => self.by.len().cmp(&other.by.len()),
        }
    }

    /// Those the engine named come last.
    fn default_order(&self, other: &Self) -> Ordering {
        self.item.is_unnamed().cmp(&other.item.is_unnamed())
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        remove_item(self, menu, store, cx)
    }
}

impl Resource for Used<Volume> {
    const WARNING: &'static str = "Everything stored in it is deleted for good.";
    const INCLUDE_NAMED: &'static str = "Also remove volumes that have a name, with their data";

    fn target(&self) -> Target {
        self.item.target()
    }

    fn users(&self) -> &[String] {
        &self.by
    }

    fn is_removable(&self) -> bool {
        self.by.is_empty()
    }

    fn is_named(&self) -> bool {
        !self.item.is_unnamed()
    }
}

impl Row for Used<Network> {
    const ONE: &'static str = "network";
    const TITLE: &'static str = "Networks";
    const COLUMNS: &'static [&'static str] = &["Name", "Driver", "Subnet", "Used by"];

    fn all(store: &EngineStore) -> Vec<Self> {
        Self::list(store.networks(), store, uses_network)
    }

    fn key(&self) -> String {
        key(&self.item.target())
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.item.name.clone().into(),
            1 => self.item.driver.clone().into(),
            2 => self.item.subnets.join(", ").into(),
            _ => self.by_text(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        vec![self.text(1), self.text(2)]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 | 2 => compare_text(&self.text(column), &other.text(column)),
            _ => self.by.len().cmp(&other.by.len()),
        }
    }

    fn default_order(&self, _: &Self) -> Ordering {
        Ordering::Equal
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        remove_item(self, menu, store, cx)
    }

    fn hidden_text(&self) -> Vec<&str> {
        vec![self.item.compose_project.as_deref().unwrap_or_default()]
    }
}

impl Resource for Used<Network> {
    const WARNING: &'static str = "No container uses it.";

    fn target(&self) -> Target {
        self.item.target()
    }

    fn users(&self) -> &[String] {
        &self.by
    }

    fn is_removable(&self) -> bool {
        self.by.is_empty() && !self.item.is_built_in()
    }
}

fn remove_item<R: Resource>(
    row: &R,
    menu: PopupMenu,
    store: &Entity<EngineStore>,
    cx: &App,
) -> PopupMenu {
    let ready = row.is_removable() && store.read(cx).is_ready(&row.key());
    let row = row.clone();
    let store = store.clone();
    menu.item(
        PopupMenuItem::new("Remove…")
            .icon(IconName::Trash)
            .danger()
            .disabled(!ready)
            .on_click(move |_, window, cx| confirm_remove(&row, &store, window, cx)),
    )
}

fn confirm_remove<R: Resource>(
    row: &R,
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let row = row.clone();
    let store = store.clone();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let thing = (row.name().to_string(), row.target());
        let store = store.clone();
        dialog
            .confirm()
            .title(format!("Remove the {} {}?", R::ONE, row.name()))
            .description(R::WARNING)
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                store.update(cx, |store, cx| store.remove(vec![thing.clone()], cx));
                true
            })
    });
}

/// What no container uses: first what can go without a second thought, then
/// what someone gave a name.
fn unused<R: Resource>(store: &EngineStore) -> (Vec<R>, Vec<R>) {
    if !store.is_loaded() || store.engine().is_none() {
        return (Vec::new(), Vec::new());
    }
    R::all(store)
        .into_iter()
        .filter(|row| row.users().is_empty() && row.is_removable())
        .partition(|row| !row.is_named())
}

/// Lists exactly what will be removed, and removes just that.
fn confirm_remove_unused<R: Resource>(
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let (unnamed, named) = unused::<R>(store.read(cx));
    let store = store.clone();
    let with_named = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let chosen: Vec<_> = unnamed
            .iter()
            .chain(named.iter().filter(|_| with_named.get()))
            .map(|row| (row.name().to_string(), row.target()))
            .collect();
        let names: Vec<_> = chosen
            .iter()
            .map(|(name, _)| div().truncate().child(SharedString::from(name.clone())))
            .collect();
        let what = R::TITLE.to_lowercase();
        let summary = match names.len() {
            0 => format!("All unused {what} have a name."),
            1 => format!("1 {} will be removed:", R::ONE),
            count => format!("{count} {what} will be removed:"),
        };
        let ticked = with_named.clone();
        let store = store.clone();
        dialog
            .confirm()
            .title(format!("Remove unused {what}?"))
            .description(
                v_flex()
                    .gap_3()
                    .child(summary)
                    .when(!names.is_empty(), |content| {
                        content.child(
                            div()
                                .max_h(px(220.))
                                .p_2()
                                .rounded(cx.theme().radius)
                                .bg(cx.theme().muted)
                                .text_color(cx.theme().foreground)
                                .overflow_y_scrollbar()
                                .children(names),
                        )
                    })
                    .when(!named.is_empty(), |content| {
                        content.child(
                            Checkbox::new("include-named")
                                .label(format!("{} ({})", R::INCLUDE_NAMED, named.len()))
                                .checked(with_named.get())
                                .on_change(move |checked, window, _| {
                                    ticked.set(*checked);
                                    window.refresh();
                                }),
                        )
                    }),
            )
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                if chosen.is_empty() {
                    return false;
                }
                store.update(cx, |store, cx| store.remove(chosen.clone(), cx));
                true
            })
    });
}

pub struct ResourceView<R: Resource> {
    store: Entity<EngineStore>,
    list: Entity<List<R>>,
    panel: Option<(Entity<ResourcePanel<R>>, Subscription)>,
    _subscriptions: [Subscription; 3],
}

impl<R: Resource> ResourceView<R> {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tools = store.clone();
        let banner = store.clone();
        let state = store.clone();
        let list = cx.new(|cx| {
            let list = List::new(store.clone(), window, cx)
                .with_tools(move |_, cx| {
                    let (unnamed, named) = unused::<R>(tools.read(cx));
                    let store = tools.clone();
                    let bar = R::add_tools(h_flex().gap_1(), &tools);
                    let label = format!("Remove unused {}…", R::TITLE.to_lowercase());
                    bar.child(
                        tool("remove-unused", IconName::BrushCleaning, label)
                            .disabled(unnamed.is_empty() && named.is_empty())
                            .on_click(move |_, window, cx| {
                                confirm_remove_unused::<R>(&store, window, cx);
                            }),
                    )
                    .into_any_element()
                })
                .with_banner(move |_, cx| {
                    let banner = R::banner(&banner, cx);
                    div().flex_none().children(banner).into_any_element()
                });
            let grouping = R::grouping(store.read(cx));
            let keep = move |grouping, cx: &mut App| R::keep_grouping(state.read(cx), grouping);
            list.with_groups(grouping, keep, cx)
        });
        let subscriptions = [
            cx.observe(&store, Self::reload),
            cx.subscribe_in(&store, window, |this, _, notice, window, cx| {
                if let Notice::Show(Place::Thing(target)) = notice {
                    this.show(&key(target), window, cx);
                }
            }),
            cx.subscribe_in(&list, window, |this, _, Selected(key), window, cx| {
                this.select(key, window, cx);
            }),
        ];
        Self {
            store,
            list,
            panel: None,
            _subscriptions: subscriptions,
        }
    }

    /// What's to choose from, for the sidebar.
    pub fn list(&self) -> Entity<List<R>> {
        self.list.clone()
    }

    /// Selects one that was asked for elsewhere, unless it's of another kind.
    fn show(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = R::all(self.store.read(cx));
        if rows.iter().any(|row| row.key() == key) {
            self.list.update(cx, |list, cx| list.select(key, cx));
            self.select(key, window, cx);
        }
    }

    fn select(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .panel
            .as_ref()
            .is_some_and(|(panel, _)| panel.read(cx).row.key() == key)
        {
            return;
        }
        let row = R::all(self.store.read(cx))
            .into_iter()
            .find(|row| row.key() == key);
        self.panel = row.map(|row| {
            let store = self.store.clone();
            let panel = cx.new(|cx| ResourcePanel::new(store, row, window, cx));
            let closed = cx.subscribe(&panel, |this, _, _: &Closed, cx| this.close(cx));
            (panel, closed)
        });
        cx.notify();
    }

    fn reload(&mut self, store: Entity<EngineStore>, cx: &mut Context<Self>) {
        cx.notify();
        let Some((panel, _)) = &self.panel else {
            return;
        };
        let key = panel.read(cx).row.key();
        let row = R::all(store.read(cx))
            .into_iter()
            .find(|row| row.key() == key);
        match row {
            Some(row) => panel.update(cx, |panel, cx| {
                panel.row = row;
                cx.notify();
            }),
            None => self.close(cx),
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.panel = None;
        self.list.update(cx, |list, cx| list.clear_selection(cx));
        cx.notify();
    }
}

impl<R: Resource> Render for ResourceView<R> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.panel {
            Some((panel, _)) => panel.clone().into_any_element(),
            None => self.list.read(cx).hint(cx),
        }
    }
}

/// The user is done with the panel.
struct Closed;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Layers,
    Files,
    Inspect,
}

struct ResourcePanel<R: Resource> {
    store: Entity<EngineStore>,
    row: R,
    page: Page,
    details: Option<Result<Details, SharedString>>,
    json: Entity<EditorState>,
    /// Only images have them.
    layers: Option<Entity<LayersView>>,
    /// Networks have none.
    files: Option<Entity<FilesView>>,
    _loading: Task<()>,
}

impl<R: Resource> EventEmitter<Closed> for ResourcePanel<R> {}

impl<R: Resource> ResourcePanel<R> {
    fn new(
        store: Entity<EngineStore>,
        row: R,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let json = cx.new(|cx| EditorState::new(window, cx).language("json"));
        let target = row.target();
        let (layers, files) = match &target {
            Target::Image(name) => {
                let engine = store.read(cx).current().cloned();
                // Shared, so the image is read only once.
                let owner = Owner::Image(name.clone());
                let contents = cx.new(|_| Contents::new(engine.clone(), owner));
                let files = cx.new(|cx| FilesView::new(contents.clone(), cx));
                let layers = cx.new(|cx| LayersView::new(engine, name.clone(), contents, cx));
                (Some(layers), Some(files))
            }
            Target::Volume(name) => {
                let engine = store.read(cx).current().cloned();
                let contents = cx.new(|_| Contents::new(engine, Owner::Volume(name.clone())));
                (None, Some(cx.new(|cx| FilesView::new(contents, cx))))
            }
            Target::Network(_) => (None, None),
        };
        let loading = store.read(cx).current().cloned().map(|engine| {
            let loading = runtime::spawn(cx, async move { engine.details(&target).await });
            cx.spawn_in(window, async move |this, cx| {
                let loaded = loading.await;
                this.update_in(cx, |this, window, cx| {
                    if let Ok(details) = &loaded {
                        let json = details.json.clone();
                        this.json
                            .update(cx, |editor, cx| editor.set_value(json, window, cx));
                    }
                    this.details = Some(loaded.map_err(|error| error.to_string().into()));
                    cx.notify();
                })
                .ok();
            })
        });
        Self {
            store,
            row,
            page: Page::Overview,
            details: None,
            json,
            layers,
            files,
            _loading: loading.unwrap_or_else(|| Task::ready(())),
        }
    }

    fn pages(&self) -> Vec<(Page, &'static str)> {
        let mut pages = vec![(Page::Overview, "Overview")];
        if self.layers.is_some() {
            pages.push((Page::Layers, "Layers"));
        }
        if self.files.is_some() {
            pages.push((Page::Files, "Files"));
        }
        pages.push((Page::Inspect, "Inspect"));
        pages
    }

    fn overview(&self, cx: &App) -> AnyElement {
        let details = match &self.details {
            None => return facts::notice("Loading…", cx),
            Some(Err(error)) => return facts::error(error.clone(), cx),
            Some(Ok(details)) => details,
        };
        let mut list = DescriptionList::horizontal();
        // Long, so it gets a line of its own.
        for (label, value) in &details.facts {
            let span = if value.len() > 40 { 2 } else { 1 };
            let shown = facts::text(*label, value.clone());
            let shown = match R::COPIED_FACT {
                Some((fact, tip)) if fact == *label => {
                    facts::copied("copy-fact", shown, value.clone(), tip)
                }
                _ => shown,
            };
            list = list.item(*label, shown, span);
        }
        let users = self.row.users();
        let mut sections = vec![(
            "Used by",
            users
                .iter()
                .map(|name| (Name::plain(name.as_str()), String::new()))
                .collect(),
        )];
        sections.extend(details.sections.iter().map(|(title, rows)| {
            let rows = rows.iter();
            let rows = rows.map(|(name, value)| (R::detail_name(title, name), value.clone()));
            (*title, rows.collect())
        }));
        facts::page(list, sections, R::COPIED_SECTION, cx)
    }
}

impl<R: Resource> Render for ResourcePanel<R> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.row.is_removable() && self.store.read(cx).is_ready(&self.row.key());
        let content = match self.page {
            Page::Overview => self.overview(cx),
            Page::Layers => div()
                .size_full()
                .children(self.layers.clone())
                .into_any_element(),
            Page::Files => div()
                .size_full()
                .children(self.files.clone())
                .into_any_element(),
            Page::Inspect => Editor::new(&self.json)
                .readonly(true)
                .appearance(false)
                .aria_label("Everything the engine knows about it")
                .h(gpui_kit::relative(1.))
                .into_any_element(),
        };
        let pages = self.pages();
        let selected = pages.iter().position(|(page, _)| *page == self.page);
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_semibold()
                            .truncate()
                            .child(self.row.shown_name(None).render(cx)),
                    )
                    .children(self.row.button(&self.store, cx))
                    .child(
                        Button::new("remove-resource")
                            .icon(IconName::Trash)
                            .tooltip("Remove")
                            .accessibility_label("Remove")
                            .ghost()
                            .small()
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _, window, cx| {
                                confirm_remove(&this.row, &this.store, window, cx);
                            })),
                    )
                    .child(
                        Button::new("close-panel")
                            .icon(IconName::X)
                            .tooltip("Close")
                            .accessibility_label("Close")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            )
            .child(
                TabBar::new("resource-tabs")
                    .underline()
                    .small()
                    .px_4()
                    .selected_index(selected.unwrap_or_default())
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        if let Some((page, _)) = this.pages().get(*index) {
                            this.page = *page;
                            cx.notify();
                        }
                    }))
                    .children(pages.into_iter().map(|(_, label)| Tab::new().label(label))),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
