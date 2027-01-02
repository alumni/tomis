//! The list of containers, and the details of the selected one.

use std::cmp::Ordering;
use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Hsla, Render, SharedString, Subscription, Window, div,
};
use tomis_engine::model::{Container, ContainerState};
use tomis_engine::{ContainerAction, Endpoint, Engine};

use super::container_panel::{Closed, ContainerPanel};
use super::list::{Group, List, Name, Row, Selected, compare_text, tool};
use super::{container_actions, create};
use crate::format;
use crate::stores::{ContainerTab, EngineStore, Notice, Place};

const MENU: &[ContainerAction] = &[
    ContainerAction::Start,
    ContainerAction::Resume,
    ContainerAction::Stop,
    ContainerAction::Restart,
    ContainerAction::Pause,
    ContainerAction::Kill,
];

impl Row for Container {
    const ONE: &'static str = "container";
    const TITLE: &'static str = "Containers";
    const COLUMNS: &'static [&'static str] = &["Name", "State", "Image", "Ports", "Created"];

    fn all(store: &EngineStore) -> Vec<Self> {
        store.containers().to_vec()
    }

    fn key(&self) -> String {
        self.id.clone()
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.name.clone().into(),
            1 => state_text(self),
            2 => self.image.clone().into(),
            3 => self.ports_label().into(),
            _ => format::ago(self.created, format::now()).into(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        // There's no room for where the image is from.
        let image = self.image.rsplit('/').next().unwrap_or_default();
        vec![self.text(1), image.to_owned().into()]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 => self.state.cmp(&other.state),
            2 => compare_text(&self.image, &other.image),
            3 => self.ports.cmp(&other.ports),
            _ => self.default_order(other),
        }
    }

    /// The newest first.
    fn default_order(&self, other: &Self) -> Ordering {
        other.created.cmp(&self.created)
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        container_actions::add_to_menu(menu, MENU, self, store, cx)
    }

    fn hidden_text(&self) -> Vec<&str> {
        vec![
            &self.id,
            self.state.label(),
            self.compose.as_ref().map_or("", |compose| &compose.project),
        ]
    }

    fn mark(&self, store: &EngineStore, cx: &App) -> Option<AnyElement> {
        Some(state_mark(self, store, cx).into_any_element())
    }

    const GROUPINGS: &'static [&'static str] = &["By project and pod"];

    /// Its Compose project, or else its pod.
    fn groups(&self, store: &EngineStore, _: usize) -> Vec<Group> {
        let group = |name: &str, kind| Group {
            name: Name::plain(name),
            kind: Some(kind),
        };
        if let Some(compose) = &self.compose {
            return vec![group(&compose.project, "compose")];
        }
        let Some(pod) = store.pods().iter().find(|pod| pod.has(&self.id)) else {
            return Vec::new();
        };
        // The one that holds a project's pod together goes with the rest of it,
        // though nothing on it says which project that is.
        let members = pod.containers.iter();
        let mut projects =
            members.filter_map(|member| store.container(&member.id)?.compose.as_ref());
        match projects.next() {
            Some(compose) if pod.infra_id == self.id => vec![group(&compose.project, "compose")],
            _ => vec![group(&pod.name, "pod")],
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
pub fn state_mark(
    container: &Container,
    store: &EngineStore,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .flex()
        .size_3()
        .items_center()
        .justify_center()
        .map(|mark| {
            if store.is_busy(&container.id) {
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

pub struct ContainersView {
    store: Entity<EngineStore>,
    list: Entity<List<Container>>,
    /// The engine the panels belong to.
    endpoint: Option<Endpoint>,
    selected: Option<String>,
    /// To be selected once it's in the list, and what to show of it.
    awaited: Option<(String, Option<ContainerTab>)>,
    /// The selected container's, and those with a shell that's still open.
    panels: HashMap<String, (Entity<ContainerPanel>, Subscription)>,
    _subscriptions: [Subscription; 3],
}

impl ContainersView {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tools, state) = (store.clone(), store.clone());
        let list = cx.new(|cx| {
            let list = List::new(store.clone(), window, cx).with_tools(move |_, cx| {
                let store = tools.clone();
                tool("new-container", IconName::Plus, "New container…")
                    .disabled(tools.read(cx).engine().is_none())
                    .on_click(move |_, window, cx| create::open(&store, None, window, cx))
                    .into_any_element()
            });
            let grouping = store.read(cx).groups_containers().then_some(0);
            let save = move |grouping: Option<usize>, cx: &mut App| {
                let is_grouped = grouping.is_some();
                state.read(cx).set_groups_containers(is_grouped);
            };
            list.with_groups(grouping, save, cx)
        });
        let subscriptions = [
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.reload(window, cx)
            }),
            cx.subscribe(&store, |this, _, notice, _| {
                if let Notice::Show(Place::Container { id, tab }) = notice {
                    this.awaited = Some((id.clone(), *tab));
                }
            }),
            cx.subscribe_in(&list, window, |this, _, Selected(id), window, cx| {
                this.select(Some(id.clone()), window, cx);
            }),
        ];
        // The store can have been connected long before this window.
        let endpoint = store.read(cx).current().map(Engine::endpoint).cloned();
        Self {
            store,
            list,
            endpoint,
            selected: None,
            awaited: None,
            panels: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    /// What's to choose from, for the sidebar.
    pub fn list(&self) -> Entity<List<Container>> {
        self.list.clone()
    }

    /// Lets go of the panels whose containers are gone.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let endpoint = store.current().map(Engine::endpoint).cloned();
        if endpoint != self.endpoint {
            self.endpoint = endpoint;
            self.panels.clear();
            self.awaited = None;
        } else if store.is_loaded() {
            self.panels.retain(|id, _| store.container(id).is_some());
        }
        if let Some(id) = &self.selected
            && !self.panels.contains_key(id)
        {
            self.selected = None;
            self.list.update(cx, |list, cx| list.clear_selection(cx));
        }
        if let Some((id, tab)) = self
            .awaited
            .take_if(|(id, _)| self.store.read(cx).container(id).is_some())
        {
            self.list.update(cx, |list, cx| list.select(&id, cx));
            self.select(Some(id.clone()), window, cx);
            if let Some(tab) = tab
                && let Some((panel, _)) = self.panels.get(&id)
            {
                panel.update(cx, |panel, cx| panel.show(tab, window, cx));
            }
        }
        cx.notify();
    }

    fn select(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if id == self.selected {
            return;
        }
        // Shells stay open while the user looks at something else.
        if let Some(previous) = self.selected.take()
            && let Some((panel, _)) = self.panels.get(&previous)
        {
            if panel.read(cx).has_live_shell(cx) {
                panel.update(cx, |panel, _| panel.hide());
            } else {
                self.panels.remove(&previous);
            }
        }
        cx.notify();
        let Some(id) = id else {
            return;
        };
        if !self.panels.contains_key(&id) {
            let store = self.store.read(cx);
            let (Some(engine), Some(container)) = (store.current(), store.container(&id)) else {
                return;
            };
            let (engine, container) = (engine.clone(), container.clone());
            let store = self.store.clone();
            let panel = cx.new(|cx| ContainerPanel::new(store, engine, container, window, cx));
            let closed = cx.subscribe_in(&panel, window, |this, _, _: &Closed, window, cx| {
                this.list.update(cx, |list, cx| list.clear_selection(cx));
                this.select(None, window, cx);
            });
            self.panels.insert(id.clone(), (panel, closed));
        }
        self.selected = Some(id);
    }
}

impl Render for ContainersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.selected.as_ref().and_then(|id| self.panels.get(id));
        match panel {
            Some((panel, _)) => panel.clone().into_any_element(),
            None => self.list.read(cx).hint(cx),
        }
    }
}
