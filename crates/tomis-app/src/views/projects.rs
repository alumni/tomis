//! Compose projects: the list, and a panel for the selected one.

use std::cell::Cell;
use std::cmp::Ordering;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Focusable as _, PathPromptOptions, Render, SharedString,
    Subscription, Task, WeakEntity, Window, div,
};
use tomis_engine::ContainerAction;
use tomis_engine::compose::{ComposeAction, Project, Source};

use super::actions::{self, Action};
use super::containers::split;
use super::list::{List, Row, Selected, compare_text};
use super::output::OutputView;
use super::{container_actions, facts, group};
use crate::stores::{EngineStore, project_key};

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
        actions::add_to_menu(menu, project_actions(self, store, cx))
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

fn state(project: &Project) -> String {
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

fn project_actions(project: &Project, store: &Entity<EngineStore>, cx: &App) -> Vec<Action> {
    let state = store.read(cx);
    let ready = state.engine().is_some() && !state.is_working(&project_key(project));
    let has_tool = ready && state.project_problem(project).is_none();
    let compose = |id, label, icon, action: ComposeAction| {
        let (project, store) = (project.clone(), store.clone());
        Action::new(id, label, icon, has_tool, move |_, cx| {
            store.update(cx, |store, cx| {
                store.run_compose(&project, action.clone(), cx);
            });
        })
    };
    let mut actions = vec![
        compose(
            "project-up",
            "Up: create and start",
            IconName::ArrowUp,
            ComposeAction::Up,
        )
        .with_text("Up"),
        compose(
            "project-pull",
            "Pull its images",
            IconName::Download,
            ComposeAction::Pull,
        ),
    ];
    for (id, action) in [
        ("project-start", ContainerAction::Start),
        ("project-stop", ContainerAction::Stop),
        ("project-restart", ContainerAction::Restart),
    ] {
        let mut containers = project.containers.iter();
        if containers.any(|container| action.applies_to(container.state)) {
            let (project, store) = (project.clone(), store.clone());
            let icon = container_actions::icon(action);
            actions.push(Action::new(
                id,
                action.label(),
                icon,
                ready,
                move |_, cx| {
                    store.update(cx, |store, cx| {
                        store.run_on_all(&project.containers, action, cx);
                    });
                },
            ));
        }
    }
    let (down, downer) = (project.clone(), store.clone());
    actions.push(
        Action::new(
            "project-down",
            "Down…",
            IconName::ArrowDown,
            has_tool,
            move |window, cx| confirm_down(&down, &downer, window, cx),
        )
        .danger()
        .with_text("Down…"),
    );
    if project.containers.is_empty() {
        let (project, store) = (project.clone(), store.clone());
        let forget = Action::new(
            "project-forget",
            "Take it off this list",
            IconName::ListX,
            ready,
            move |_, cx| store.update(cx, |store, cx| store.forget_project(&project, cx)),
        );
        actions.push(forget);
    }
    actions
}

/// What can be done with one service from the project's files.
fn service_actions(
    project: &Project,
    service: &str,
    store: &Entity<EngineStore>,
    cx: &App,
) -> Vec<Action> {
    let state = store.read(cx);
    let enabled = state.engine().is_some()
        && !state.is_working(&project_key(project))
        && state.project_problem(project).is_none();
    let compose = |id, label, icon, action: ComposeAction| {
        let (project, store) = (project.clone(), store.clone());
        Action::new(id, label, icon, enabled, move |_, cx| {
            store.update(cx, |store, cx| {
                store.run_compose(&project, action.clone(), cx);
            });
        })
    };
    vec![
        compose(
            "service-up",
            "Up: create and start it, and what it depends on",
            IconName::ArrowUp,
            ComposeAction::UpService(service.to_owned()),
        )
        .with_text("Up"),
        compose(
            "service-pull",
            "Pull its image",
            IconName::Download,
            ComposeAction::PullService(service.to_owned()),
        ),
    ]
}

/// Names everything that goes, and leaves the volumes unless told otherwise.
fn confirm_down(project: &Project, store: &Entity<EngineStore>, window: &mut Window, cx: &mut App) {
    let ours = |name: &Option<String>| name.as_ref() == Some(&project.name);
    let state = store.read(cx);
    let networks = state.networks().iter();
    let networks = networks.filter(|network| ours(&network.compose_project));
    let removed: Vec<SharedString> = project
        .containers
        .iter()
        .map(|container| format!("Container {}", container.name).into())
        .chain(networks.map(|network| format!("Network {}", network.name).into()))
        .collect();
    let volumes = state.volumes().iter();
    let volumes = volumes.filter(|volume| ours(&volume.compose_project));
    let volumes: Vec<_> = volumes.map(|volume| volume.name.clone()).collect();
    let (project, store) = (project.clone(), store.clone());
    let with_volumes = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (ticked, chosen) = (with_volumes.clone(), with_volumes.clone());
        let (project, store) = (project.clone(), store.clone());
        dialog
            .confirm()
            .title(format!("Take {} down?", project.name))
            .description(
                v_flex()
                    .gap_3()
                    .child(if removed.is_empty() {
                        "It has no containers or networks now."
                    } else {
                        "This removes what it created. Files saved inside the containers are \
                         deleted too."
                    })
                    .child(v_flex().children(removed.clone()))
                    .when(!volumes.is_empty(), |content| {
                        content.child(
                            Checkbox::new("down-with-volumes")
                                .label(format!(
                                    "Also delete its volumes, with their data: {}",
                                    volumes.join(", ")
                                ))
                                .checked(with_volumes.get())
                                .on_change(move |checked, window, _| {
                                    ticked.set(*checked);
                                    window.refresh();
                                }),
                        )
                    }),
            )
            .ok_text("Take down")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                let action = ComposeAction::Down {
                    with_volumes: chosen.get(),
                };
                store.update(cx, |store, cx| store.run_compose(&project, action, cx));
                true
            })
    });
}

pub struct ProjectsView {
    store: Entity<EngineStore>,
    list: Entity<List<Project>>,
    /// As it was last seen.
    selected: Option<Project>,
    /// What the selected project's files describe, or why that's unknown.
    services: Result<Vec<String>, SharedString>,
    /// The key of the project they were read for.
    services_of: Option<String>,
    _reading: Task<()>,
    /// Whether a tool was working on the selected project.
    was_working: bool,
    output: Entity<OutputView>,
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
            cx.observe(&store, |this, _, cx| this.reload(cx)),
            cx.subscribe(&list, |this, _, Selected(key), cx| {
                this.selected = this.find(|project| project.key() == *key, cx);
                this.follow(cx);
            }),
        ];
        Self {
            output: cx.new(|cx| OutputView::new(store.clone(), cx)),
            store,
            list,
            selected: None,
            services: Ok(Vec::new()),
            services_of: None,
            _reading: Task::ready(()),
            was_working: false,
            _subscriptions: subscriptions,
        }
    }

    fn find(&self, matches: impl Fn(&Project) -> bool, cx: &App) -> Option<Project> {
        self.store.read(cx).projects().into_iter().find(matches)
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let key = self.selected.as_ref().map(project_key);
        self.output.update(cx, |output, cx| output.show(key, cx));
        self.read_services(cx);
        cx.notify();
    }

    /// Reads the selected project's files again, as they may have changed.
    fn read_services(&mut self, cx: &mut Context<Self>) {
        let key = self.selected.as_ref().map(project_key);
        if self.services_of != key {
            self.services = Ok(Vec::new());
            self.services_of = None;
            self._reading = Task::ready(());
        }
        let Some(project) = &self.selected else {
            return;
        };
        let Some(reading) = self.store.read(cx).read_services(project, cx) else {
            return;
        };
        self.services_of = key;
        self._reading = cx.spawn(async move |this, cx| {
            let services = reading.await;
            this.update(cx, |this, cx| {
                this.services = services.map_err(|error| error.to_string().into());
                cx.notify();
            })
            .ok();
        });
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(old) = self.selected.take() else {
            return;
        };
        let key = old.key();
        self.selected = self.find(|project| project.key() == key, cx).or_else(|| {
            // Its real name shows once its containers do.
            let same_files = |project: &Project| {
                let files = |project: &Project| project.source.clone().map(|source| source.files);
                project.source.is_some() && files(project) == files(&old)
            };
            self.find(same_files, cx)
        });
        match &self.selected {
            None => self.close(cx),
            Some(project) if project.key() != key => {
                let key = project.key();
                self.list.update(cx, |list, cx| list.select(&key, cx));
            }
            Some(_) => {}
        }
        let key = self.selected.as_ref().map(project_key);
        let store = self.store.read(cx);
        let is_working = key.as_deref().is_some_and(|key| store.is_working(key));
        let has_finished = self.was_working && !is_working;
        self.was_working = is_working;
        // They can't be read before the Compose tools are found.
        if has_finished || self.services_of != key {
            self.read_services(cx);
        }
    }

    fn open(&mut self, source: Source, cx: &mut Context<Self>) {
        let key = self
            .store
            .update(cx, |store, cx| store.open_project(source, cx));
        self.selected = self.find(|project| project.key() == key, cx);
        self.list.update(cx, |list, cx| list.select(&key, cx));
        self.follow(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.list.update(cx, |list, cx| list.clear_selection(cx));
        self.follow(cx);
    }

    /// The project's containers, and its services that have none.
    fn members(&self, project: &Project, cx: &App) -> Vec<group::Member> {
        let services = self.services.as_deref().unwrap_or_default();
        let mut missing: Vec<_> = services.iter().map(String::as_str).collect();
        let mut members = Vec::new();
        for container in &project.containers {
            let compose = container.compose.as_ref();
            let service = compose.map_or("", |compose| &compose.service);
            // A service can have several containers. The first gets the buttons.
            let is_first = missing.contains(&service);
            missing.retain(|name| *name != service);
            members.push(group::Member {
                part: service.to_owned().into(),
                container: Some(container.clone()),
                actions: if is_first {
                    service_actions(project, service, &self.store, cx)
                } else {
                    Vec::new()
                },
            });
        }
        members.extend(missing.into_iter().map(|service| group::Member {
            part: service.to_owned().into(),
            container: None,
            actions: service_actions(project, service, &self.store, cx),
        }));
        members.sort_by(|a, b| a.part.cmp(&b.part));
        members
    }

    fn panel(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let members = self.members(project, cx);
        let problem = store.project_problem(project).map(SharedString::from);
        let problem = problem.or_else(|| {
            let error = self.services.as_ref().err()?;
            Some(format!("Its services can't be listed: {error}").into())
        });
        let output = store
            .job(&project_key(project))
            .filter(|job| job.is_shown)
            .map(|_| self.output.clone());
        let top = if members.is_empty() {
            facts::notice("It has no containers. “Up” creates and starts them.", cx)
        } else {
            group::members(members, &self.store, cx)
        };
        let close = close_button().on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(group::header(
                project.name.clone(),
                state(project),
                project_actions(project, &self.store, cx),
                close,
                cx,
            ))
            .children(problem.map(|problem| {
                div()
                    .flex_none()
                    .px_4()
                    .pb_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(problem)
            }))
            .child(
                group::body(top, output.map(Entity::into_any_element))
                    .border_t_1()
                    .border_color(cx.theme().border),
            )
            .into_any_element()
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
        let panel = self
            .selected
            .clone()
            .map(|project| self.panel(&project, cx));
        split("projects", self.list.clone().into_any_element(), panel)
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
                        view.update(cx, |view, cx| view.open(source, cx)).ok();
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

/// Lets the user pick a file in the system's own dialog.
fn browse(path: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Open".into()),
    });
    let path = path.downgrade();
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(files))) = picked.await else {
                return;
            };
            let Some(file) = files.first() else {
                return;
            };
            let file = file.display().to_string();
            path.update_in(cx, |path, window, cx| path.set_value(file, window, cx))
                .ok();
        })
        .detach();
}
