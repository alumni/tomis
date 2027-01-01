//! Everything about the selected Compose project.

use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::tab::{Tab as TabItem, TabBar};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, Entity, EventEmitter, Render, SharedString, Task, Window, div,
};
use tomis_engine::compose::{Configuration, Project, Service};
use tomis_engine::model::Container;

use super::logs::{LogView, Source};
use super::output::OutputView;
use super::project_actions::{member_actions, more_actions, project_actions, service_actions};
use super::project_stats::{Measured, ProjectStats};
use super::projects::{close_button, state};
use super::{actions, facts, group, project_resources};
use crate::stores::{EngineStore, project_key};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Services,
    Logs,
    Stats,
    Resources,
    Configuration,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Services, "Services"),
    (Tab::Logs, "Logs"),
    (Tab::Stats, "Stats"),
    (Tab::Resources, "Resources"),
    (Tab::Configuration, "Configuration"),
];

/// The user is done with the panel.
pub struct Closed;

pub struct ProjectPanel {
    store: Entity<EngineStore>,
    /// As it was last seen.
    project: Project,
    tab: Tab,
    /// What the project's files describe, or why that's unknown. Empty until
    /// they've been read.
    configuration: Result<Configuration, SharedString>,
    /// The key of the project they were read for.
    configuration_of: Option<String>,
    /// Shows the configuration.
    text: Entity<EditorState>,
    _reading: Task<()>,
    /// Whether a tool was working on the project.
    was_working: bool,
    output: Entity<OutputView>,
    logs: Option<Entity<LogView>>,
    /// Only there while they're looked at.
    stats: Option<Entity<ProjectStats>>,
}

impl EventEmitter<Closed> for ProjectPanel {}

fn service_of(container: &Container) -> &str {
    let compose = container.compose.as_ref();
    compose.map_or("", |compose| &compose.service)
}

/// The service, unless that leaves open which container is meant.
fn label(container: &Container, project: &Project) -> SharedString {
    let service = service_of(container);
    let others = project.containers.iter();
    let count = others.filter(|other| service_of(other) == service).count();
    if service.is_empty() || count > 1 {
        container.name.clone().into()
    } else {
        service.to_owned().into()
    }
}

/// The image and the profiles of a service, or that it's gone.
fn details(container: Option<&Container>, service: Option<&Service>, is_gone: bool) -> String {
    let image = container.map(|container| container.image.clone());
    let image = image.or_else(|| service?.image.clone());
    let profiles = service.map_or(&[][..], |service| &service.profiles);
    let profiles = match profiles {
        [] => None,
        [one] => Some(format!("Profile {one}")),
        several => Some(format!("Profiles {}", several.join(", "))),
    };
    let gone = is_gone.then(|| "Not in the files any more".to_owned());
    let parts = [image, profiles, gone].into_iter().flatten();
    let parts: Vec<_> = parts.filter(|part| !part.is_empty()).collect();
    parts.join(" · ")
}

impl ProjectPanel {
    pub fn new(
        store: Entity<EngineStore>,
        project: Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let key = project_key(&project);
        let output = cx.new(|cx| OutputView::new(store.clone(), cx));
        output.update(cx, |output, cx| output.show(Some(key.clone()), cx));
        let was_working = store.read(cx).is_working(&key);
        let mut panel = Self {
            store,
            project,
            tab: Tab::Services,
            configuration: Ok(Configuration::default()),
            configuration_of: None,
            text: cx.new(|cx| EditorState::new(window, cx).language("yaml")),
            _reading: Task::ready(()),
            was_working,
            output,
            logs: None,
            stats: None,
        };
        panel.read_configuration(window, cx);
        panel
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Takes in what has changed. The project may even have another name now.
    pub fn set_project(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
        // Also redraws when only an action started or ended.
        cx.notify();
        self.project = project;
        let key = project_key(&self.project);
        self.output
            .update(cx, |output, cx| output.show(Some(key.clone()), cx));
        let is_working = self.store.read(cx).is_working(&key);
        let has_finished = self.was_working && !is_working;
        self.was_working = is_working;
        // They can't be read before the Compose tools are found.
        if has_finished || self.configuration_of.as_ref() != Some(&key) {
            self.read_configuration(window, cx);
        }
        self.follow_containers(window, cx);
    }

    /// Reads the project's files again, as they may have changed.
    fn read_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reading = self.store.read(cx).read_configuration(&self.project, cx);
        let Some(reading) = reading else {
            return;
        };
        self.configuration_of = Some(project_key(&self.project));
        self._reading = cx.spawn_in(window, async move |this, cx| {
            let configuration = reading.await;
            this.update_in(cx, |this, window, cx| {
                this.configuration = configuration.map_err(|error| error.to_string().into());
                let text = this.configuration.as_ref().map(|read| read.text.clone());
                let text = text.unwrap_or_default();
                // Setting the text also moves the view back to its top.
                if this.text.read(cx).value() != text {
                    this.text
                        .update(cx, |editor, cx| editor.set_value(text, window, cx));
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn show(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab != Tab::Stats {
            self.stats = None;
        }
        if tab == Tab::Configuration {
            self.read_configuration(window, cx);
        }
        self.follow_containers(window, cx);
        cx.notify();
    }

    /// Lets the logs and stats know which containers there are. Creates them
    /// when they're first shown.
    fn follow_containers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.store.read(cx).current().cloned() else {
            return;
        };
        let containers = self.project.containers.iter();
        let sources: Vec<_> = containers
            .map(|container| Source {
                container: container.id.clone(),
                label: label(container, &self.project),
                running: container.state.is_running(),
            })
            .collect();
        let running = sources.iter().filter(|source| source.running);
        let running: Vec<_> = running
            .map(|source| Measured {
                container: source.container.clone(),
                label: source.label.clone(),
            })
            .collect();
        match &self.stats {
            Some(stats) => stats.update(cx, |stats, cx| stats.set_containers(running, cx)),
            None if self.tab == Tab::Stats => {
                let engine = engine.clone();
                self.stats = Some(cx.new(|cx| ProjectStats::new(engine, running, cx)));
            }
            None => {}
        }
        match &self.logs {
            Some(logs) => logs.update(cx, |logs, cx| logs.set_sources(sources, cx)),
            None if self.tab == Tab::Logs && !sources.is_empty() => {
                self.logs = Some(cx.new(|cx| LogView::new(engine, sources, window, cx)));
            }
            None => {}
        }
    }

    /// The project's containers, and its services that have none.
    fn members(&self, cx: &App) -> Vec<group::Member> {
        let project = &self.project;
        let read = self.configuration.as_ref().ok();
        // Until the files are read, no service can be missed in them.
        let read = read.filter(|read| !read.services.is_empty());
        let services = read.map_or(&[][..], |read| &read.services);
        let mut missing: BTreeSet<_> = services.iter().map(|one| one.name.as_str()).collect();
        let mut members = Vec::new();
        for container in &project.containers {
            let service = service_of(container);
            // A service can have several containers. The first gets the buttons
            // that are for all of it.
            let mut actions = if missing.remove(service) {
                service_actions(project, service, &self.store, cx)
            } else {
                Vec::new()
            };
            actions.extend(member_actions(project, container, &self.store, cx));
            let known = read.and_then(|read| read.service(service));
            let is_gone = read.is_some_and(|read| read.is_leftover(container));
            members.push(group::Member {
                part: service.to_owned().into(),
                container: Some(container.clone()),
                ports: container.ports.clone(),
                details: Some(details(Some(container), known, is_gone).into()),
                actions,
            });
        }
        let missing = services.iter().filter(|one| missing.contains(&*one.name));
        members.extend(missing.map(|service| group::Member {
            part: service.name.clone().into(),
            details: Some(details(None, Some(service), false).into()),
            actions: service_actions(project, &service.name, &self.store, cx),
            ..group::Member::default()
        }));
        members.sort_by(|a, b| a.part.cmp(&b.part));
        members
    }

    fn configuration_page(&self, cx: &App) -> AnyElement {
        let Some(read) = self.configuration.as_ref().ok() else {
            // The reason is above the tabs.
            return facts::notice("The project's files can't be shown.", cx);
        };
        if read.text.is_empty() {
            return facts::notice("The project's files haven't been read.", cx);
        }
        let bar = h_flex()
            .flex_none()
            .px_4()
            .py_1()
            .gap_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child("The project's files as one, with variables filled in"),
            )
            .child(
                Clipboard::new("copy-configuration")
                    .tooltip("Copy the configuration")
                    .accessibility_label("Copy the configuration")
                    .value(read.text.clone()),
            );
        let editor = Editor::new(&self.text)
            .readonly(true)
            .appearance(false)
            .aria_label("The project's configuration")
            .h(gpui_kit::relative(1.));
        v_flex()
            .size_full()
            .child(bar)
            .child(div().flex_1().min_h_0().child(editor))
            .into_any_element()
    }

    fn content(&self, cx: &App) -> AnyElement {
        match self.tab {
            Tab::Services => {
                let members = self.members(cx);
                if members.is_empty() {
                    facts::notice("It has no containers. “Up” creates and starts them.", cx)
                } else {
                    group::members(members, &self.store, cx)
                }
            }
            Tab::Logs => match &self.logs {
                Some(logs) => div().size_full().child(logs.clone()).into_any_element(),
                None => facts::notice("It has no containers that could print anything.", cx),
            },
            Tab::Stats => div()
                .size_full()
                .children(self.stats.clone())
                .into_any_element(),
            Tab::Resources => {
                let nothing = Configuration::default();
                let read = self.configuration.as_ref().unwrap_or(&nothing);
                project_resources::view(&self.project, read, &self.store, cx)
            }
            Tab::Configuration => self.configuration_page(cx),
        }
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = TABS.iter().position(|(tab, _)| *tab == self.tab);
        TabBar::new("project-tabs")
            .underline()
            .small()
            .px_4()
            .selected_index(selected.unwrap_or_default())
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.show(TABS[*index].0, window, cx);
            }))
            .children(TABS.map(|(_, label)| TabItem::new().label(label)))
    }

    fn more(&self) -> AnyElement {
        let (project, store) = (self.project.clone(), self.store.clone());
        Button::new("project-more")
            .icon(IconName::Ellipsis)
            .tooltip("More actions")
            .accessibility_label("More actions")
            .ghost()
            .small()
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, cx| {
                actions::add_to_menu(menu, more_actions(&project, &store, cx))
            })
            .into_any_element()
    }
}

impl Render for ProjectPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let problem = store.project_problem(&self.project).map(SharedString::from);
        let problem = problem.or_else(|| {
            let error = self.configuration.as_ref().err()?;
            Some(format!("Its files can't be read: {error}").into())
        });
        let output = store
            .job(&project_key(&self.project))
            .filter(|job| job.is_shown)
            .map(|_| self.output.clone().into_any_element());
        let close = close_button().on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)));
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(group::header(
                self.project.name.clone(),
                state(&self.project),
                project_actions(&self.project, &self.store, cx),
                Some(self.more()),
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
            .child(self.tabs(cx))
            .child(group::body(self.content(cx), output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_leave_out_what_is_unknown() {
        let service = |image: Option<&str>, profiles: &[&str]| Service {
            name: "web".to_owned(),
            image: image.map(str::to_owned),
            profiles: profiles.iter().map(|name| (*name).to_owned()).collect(),
        };
        let text = |service: &Service| details(None, Some(service), false);
        assert_eq!(text(&service(None, &[])), "");
        assert_eq!(text(&service(Some("nginx"), &["a"])), "nginx · Profile a");
        assert_eq!(text(&service(None, &["a", "b"])), "Profiles a, b");
        assert_eq!(details(None, None, true), "Not in the files any more");
    }
}
