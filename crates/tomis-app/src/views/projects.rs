//! The list of Compose projects, and how one is added to it.

use std::cmp::Ordering;
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Render, SharedString, Subscription, Window};
use rfd::AsyncFileDialog;
use tomis_engine::compose::{Project, Source};
use tomis_engine::{Endpoint, Engine};

use super::actions;
use super::list::{List, Row, Selected, compare_text, tool};
use super::project_actions::{more_actions, project_actions};
use super::project_panel::{Closed, ProjectPanel};
use crate::stores::{EngineStore, has_same_files, project_key};

impl Row for Project {
    const ONE: &'static str = "project";
    const TITLE: &'static str = "Projects";
    const COLUMNS: &'static [&'static str] = &["Name", "State", "Files"];

    fn all(store: &EngineStore) -> Vec<Self> {
        store.projects()
    }

    fn key(&self) -> String {
        project_key(self)
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.name.clone().into(),
            1 => state(self).into(),
            _ => files(self).into(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        let source = self.source.as_ref();
        let folder = source.map(|source| source.folder.display().to_string());
        vec![self.text(1), folder.unwrap_or_default().into()]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 => running(other).cmp(&running(self)),
            _ => compare_text(&self.text(column), &other.text(column)),
        }
    }

    fn default_order(&self, _: &Self) -> Ordering {
        Ordering::Equal
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        let mut actions = project_actions(self, store, cx);
        actions.extend(more_actions(self, store, cx));
        actions::add_to_menu(menu, actions)
    }

    fn hidden_text(&self) -> Vec<&str> {
        let names = self.containers.iter();
        names.map(|container| container.name.as_str()).collect()
    }
}

fn running(project: &Project) -> usize {
    let containers = project.containers.iter();
    containers
        .filter(|container| container.state.is_running())
        .count()
}

pub fn state(project: &Project) -> String {
    match (running(project), project.containers.len()) {
        (_, 0) => "Not created".to_owned(),
        (0, _) => "Stopped".to_owned(),
        (running, all) if running == all => format!("Running ({all})"),
        (running, all) => format!("{running} of {all} running"),
    }
}

fn files(project: &Project) -> String {
    let files = project.source.iter().flat_map(|source| &source.files);
    let files: Vec<_> = files.map(|file| file.display().to_string()).collect();
    files.join(", ")
}

pub struct ProjectsView {
    store: Entity<EngineStore>,
    list: Entity<List<Project>>,
    /// The engine the panel belongs to.
    endpoint: Option<Endpoint>,
    /// The selected project's.
    panel: Option<(Entity<ProjectPanel>, Subscription)>,
    _subscriptions: [Subscription; 2],
}

impl ProjectsView {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let tools = store.clone();
        let list = cx.new(|cx| {
            List::new(store.clone(), window, cx).with_tools(move |_, cx| {
                let this = this.clone();
                tool("open-project", IconName::FolderOpen, "Open a project…")
                    .disabled(tools.read(cx).engine().is_none())
                    .on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| this.browse(window, cx)).ok();
                    })
                    .into_any_element()
            })
        });
        let subscriptions = [
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.reload(window, cx);
            }),
            cx.subscribe_in(&list, window, |this, _, Selected(key), window, cx| {
                this.select(key, window, cx);
            }),
        ];
        // The store can have been connected long before this window.
        let endpoint = store.read(cx).current().map(Engine::endpoint).cloned();
        Self {
            store,
            list,
            endpoint,
            panel: None,
            _subscriptions: subscriptions,
        }
    }

    /// What's to choose from, for the sidebar.
    pub fn list(&self) -> Entity<List<Project>> {
        self.list.clone()
    }

    /// Where the selected project is, if that's known.
    pub fn folder(&self, cx: &App) -> Option<PathBuf> {
        let (panel, _) = self.panel.as_ref()?;
        let source = panel.read(cx).project().source.as_ref()?;
        Some(source.folder.clone())
    }

    fn find(&self, matches: impl Fn(&Project) -> bool, cx: &App) -> Option<Project> {
        self.store.read(cx).projects().into_iter().find(matches)
    }

    fn select(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.panel.as_ref();
        if panel.is_some_and(|(panel, _)| panel.read(cx).project().key() == key) {
            return;
        }
        let project = self.find(|project| project.key() == key, cx);
        self.panel = project.map(|project| {
            let store = self.store.clone();
            let panel = cx.new(|cx| ProjectPanel::new(store, project, window, cx));
            let closed = cx.subscribe(&panel, |this, _, _: &Closed, cx| this.close(cx));
            (panel, closed)
        });
        cx.notify();
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let endpoint = self.store.read(cx).current().map(Engine::endpoint).cloned();
        if endpoint != self.endpoint {
            // Another engine can have the same project.
            self.endpoint = endpoint;
            self.close(cx);
            return;
        }
        let Some((panel, _)) = &self.panel else {
            return;
        };
        let panel = panel.clone();
        let old = panel.read(cx).project().clone();
        let key = old.key();
        // Its real name shows once its containers do.
        let project = self
            .find(|project| project.key() == key, cx)
            .or_else(|| self.find(|project| has_same_files(project, &old), cx));
        let Some(project) = project else {
            self.close(cx);
            return;
        };
        if project.key() != key {
            let key = project.key();
            self.list.update(cx, |list, cx| list.select(&key, cx));
        }
        panel.update(cx, |panel, cx| panel.set_project(project, window, cx));
    }

    /// Lets the user pick a project's file in the system's own dialog. It isn't
    /// GPUI's prompt because that one can't filter files.
    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut dialog = AsyncFileDialog::new()
            .set_title("Open a Compose project")
            .set_parent(&*window)
            .add_filter("YAML files", &["yml", "yaml"]);
        // macOS can't switch between filters. It would apply both at once.
        if cfg!(not(target_os = "macos")) {
            dialog = dialog.add_filter("All files", &["*"]);
        }
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = dialog.pick_file().await else {
                return;
            };
            this.update_in(cx, |this, window, cx| match Source::open(file.path()) {
                Ok(source) => this.open(source, window, cx),
                Err(error) => {
                    let notification =
                        Notification::error(error.to_string()).title("Couldn't open the project");
                    window.push_notification(notification, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn open(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .store
            .update(cx, |store, cx| store.open_project(source, cx));
        self.list.update(cx, |list, cx| list.select(&key, cx));
        self.select(&key, window, cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.panel = None;
        self.list.update(cx, |list, cx| list.clear_selection(cx));
        cx.notify();
    }
}

pub fn close_button() -> Button {
    Button::new("close-panel")
        .icon(IconName::X)
        .tooltip("Close")
        .accessibility_label("Close")
        .ghost()
        .small()
}

impl Render for ProjectsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.panel {
            Some((panel, _)) => panel.clone().into_any_element(),
            None => self.list.read(cx).hint(cx),
        }
    }
}
