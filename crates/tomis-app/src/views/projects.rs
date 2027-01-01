//! The list of Compose projects, and how one is added to it.

use std::cell::Cell;
use std::cmp::Ordering;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, Focusable as _, Render, SharedString, Subscription, WeakEntity, Window,
    div,
};
use rfd::AsyncFileDialog;
use tomis_engine::compose::{Project, Source};
use tomis_engine::{Endpoint, Engine};

use super::actions;
use super::containers::split;
use super::list::{List, Row, Selected, compare_text};
use super::project_actions::{more_actions, project_actions};
use super::project_panel::{Closed, ProjectPanel};
use crate::stores::{EngineStore, has_same_files, project_key};

impl Row for Project {
    const TITLE: &'static str = "Projects";
    const COLUMNS: &'static [(&'static str, f32)] =
        &[("Name", 220.), ("State", 170.), ("Files", 420.)];
    const WIDEST: usize = 2;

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
                let (this, store) = (this.clone(), tools.clone());
                Button::new("open-project")
                    .label("Open…")
                    .icon(IconName::FolderOpen)
                    .small()
                    .disabled(tools.read(cx).engine().is_none())
                    .on_click(move |_, window, cx| ask_for_file(&this, &store, window, cx))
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
        Self {
            store,
            list,
            endpoint: None,
            panel: None,
            _subscriptions: subscriptions,
        }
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
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel.as_ref();
        split(
            "projects",
            self.list.clone().into_any_element(),
            panel.map(|(panel, _)| panel.clone().into_any_element()),
        )
    }
}

fn ask_for_file(
    view: &WeakEntity<ProjectsView>,
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    if store.read(cx).engine().is_none() {
        return;
    }
    let view = view.clone();
    let path = cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/compose.yaml"));
    let input = path.clone();
    let problem = Rc::new(Cell::new(None::<SharedString>));
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let (view, chosen) = (view.clone(), path.clone());
        let browsed = path.clone();
        let shown = problem.take();
        problem.set(shown.clone());
        let problem = problem.clone();
        dialog
            .confirm()
            .title("Open a Compose project")
            .description(
                v_flex()
                    .gap_3()
                    .child("Nothing starts until you ask for it.")
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&path)
                                        .id("compose-file")
                                        .aria_label("Compose file")
                                        .small(),
                                ),
                            )
                            .child(
                                Button::new("browse")
                                    .label("Browse…")
                                    .small()
                                    .on_click(move |_, window, cx| browse(&browsed, window, cx)),
                            ),
                    )
                    .children(
                        shown.map(|problem| div().text_color(cx.theme().danger).child(problem)),
                    ),
            )
            .ok_text("Open")
            .on_ok(move |_, window, cx| {
                let path = chosen.read(cx).value().trim().to_owned();
                match Source::open(&PathBuf::from(path)) {
                    Ok(source) => {
                        view.update(cx, |view, cx| view.open(source, window, cx))
                            .ok();
                        true
                    }
                    Err(error) => {
                        problem.set(Some(error.to_string().into()));
                        window.refresh();
                        false
                    }
                }
            })
    });
    // The dialog takes the focus when it opens; typing should work at once.
    window.defer(cx, move |window, cx| {
        input.focus_handle(cx).focus(window, cx);
    });
}

/// Lets the user pick a file in the system's own dialog. It isn't GPUI's
/// prompt because that one can't filter files.
fn browse(path: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let mut dialog = AsyncFileDialog::new()
        .set_title("Open a Compose project")
        .set_parent(&*window)
        .add_filter("YAML files", &["yml", "yaml"]);
    // macOS can't switch between filters. It would apply both at once.
    if cfg!(not(target_os = "macos")) {
        dialog = dialog.add_filter("All files", &["*"]);
    }
    let path = path.downgrade();
    window
        .spawn(cx, async move |cx| {
            let Some(file) = dialog.pick_file().await else {
                return;
            };
            let file = file.path().display().to_string();
            path.update_in(cx, |path, window, cx| path.set_value(file, window, cx))
                .ok();
        })
        .detach();
}
