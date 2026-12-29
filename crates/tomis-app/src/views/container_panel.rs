//! Everything about the selected container.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab as TabItem, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, Entity, EventEmitter, Focusable as _, Render, SharedString,
    Subscription, Task, Window, div, px,
};
use tomis_engine::model::{Container, short_id};
use tomis_engine::{ContainerAction, ContainerDetails, Engine};

use super::container_actions;
use super::container_table::{state_mark, state_text};
use super::logs::LogView;
use super::shell::Shell;
use crate::stores::EngineStore;
use crate::{runtime, time};

/// Offered as buttons. The rest is in the menu next to them.
const BUTTONS: &[ContainerAction] = &[
    ContainerAction::Start,
    ContainerAction::Resume,
    ContainerAction::Stop,
    ContainerAction::Restart,
];
const MENU: &[ContainerAction] = &[ContainerAction::Pause, ContainerAction::Kill];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Logs,
    Terminal,
    Inspect,
}

impl Tab {
    const ALL: [Self; 4] = [Self::Overview, Self::Logs, Self::Terminal, Self::Inspect];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Logs => "Logs",
            Self::Terminal => "Terminal",
            Self::Inspect => "Inspect",
        }
    }
}

/// The user is done with the panel.
pub struct Closed;

pub struct ContainerPanel {
    store: Entity<EngineStore>,
    engine: Engine,
    container: Container,
    tab: Tab,
    details: Option<ContainerDetails>,
    error: Option<SharedString>,
    json: Entity<EditorState>,
    logs: Option<Entity<LogView>>,
    shell: Option<Entity<Shell>>,
    _loading: Task<()>,
    _store: Subscription,
}

impl EventEmitter<Closed> for ContainerPanel {}

impl ContainerPanel {
    pub fn new(
        store: Entity<EngineStore>,
        engine: Engine,
        container: Container,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let json = cx.new(|cx| EditorState::new(window, cx).language("json"));
        let mut panel = Self {
            _store: cx.observe_in(&store, window, Self::store_changed),
            store,
            engine,
            container,
            tab: Tab::Overview,
            details: None,
            error: None,
            json,
            logs: None,
            shell: None,
            _loading: Task::ready(()),
        };
        panel.load(window, cx);
        panel
    }

    fn store_changed(
        &mut self,
        store: Entity<EngineStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Also redraws when only an action started or ended.
        cx.notify();
        let Some(container) = store.read(cx).container(&self.container.id) else {
            return;
        };
        if *container == self.container {
            return;
        }
        self.container = container.clone();
        let running = self.container.state.is_running();
        if let Some(logs) = &self.logs {
            logs.update(cx, |logs, cx| logs.set_running(running, cx));
        }
        self.load(window, cx);
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let id = self.container.id.clone();
        let loading = runtime::spawn(cx, async move { engine.container_details(&id).await });
        self._loading = cx.spawn_in(window, async move |this, cx| {
            let loaded = loading.await;
            this.update_in(cx, |this, window, cx| {
                match loaded {
                    Ok(details) => {
                        // Setting the text also moves the view back to its top.
                        if this.details.as_ref().map(|old| &old.json) != Some(&details.json) {
                            let json = details.json.clone();
                            this.json
                                .update(cx, |editor, cx| editor.set_value(json, window, cx));
                        }
                        this.details = Some(details);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        });
    }

    pub fn show(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        match tab {
            Tab::Logs if self.logs.is_none() => {
                let engine = self.engine.clone();
                let id = self.container.id.clone();
                let running = self.container.state.is_running();
                self.logs = Some(cx.new(|cx| LogView::new(engine, id, running, window, cx)));
            }
            Tab::Terminal => match &self.shell {
                Some(shell) => shell.read(cx).terminal().focus_handle(cx).focus(window, cx),
                None => self.open_shell(window, cx),
            },
            _ => {}
        }
        cx.notify();
    }

    fn open_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.container.state.is_running() {
            return;
        }
        let engine = self.engine.clone();
        let id = self.container.id.clone();
        let shell = cx.new(|cx| Shell::new(engine, id, cx));
        shell.read(cx).terminal().focus_handle(cx).focus(window, cx);
        self.shell = Some(shell);
        cx.notify();
    }

    /// Whether closing the panel would end a shell the user is in.
    pub fn has_live_shell(&self, cx: &App) -> bool {
        self.shell
            .as_ref()
            .is_some_and(|shell| !shell.read(cx).has_ended())
    }

    /// Stops what only matters while the panel is visible.
    pub fn hide(&mut self) {
        self.logs = None;
        if self.tab == Tab::Logs {
            self.tab = Tab::Overview;
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let ready = store.is_ready(&self.container.id);
        let mark = state_mark(&self.container, store, cx);
        let buttons = BUTTONS
            .iter()
            .copied()
            .filter(|action| action.applies_to(self.container.state))
            .map(|action| {
                Button::new(SharedString::from(format!(
                    "container-{}",
                    action.label().to_lowercase()
                )))
                .icon(container_actions::icon(action))
                .tooltip(action.label())
                .accessibility_label(action.label())
                .ghost()
                .small()
                .disabled(!ready)
                .on_click(cx.listener(move |this, _, window, cx| {
                    container_actions::run(action, &this.container, &this.store, window, cx);
                }))
            })
            .collect::<Vec<_>>();
        let container = self.container.clone();
        let store = self.store.clone();
        h_flex()
            .flex_none()
            .px_4()
            .py_2()
            .gap_2()
            .child(mark)
            .child(
                div()
                    .font_semibold()
                    .truncate()
                    .child(SharedString::from(self.container.name.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(state_text(&self.container)),
            )
            .children(buttons)
            .child(
                Button::new("container-more")
                    .icon(IconName::Ellipsis)
                    .tooltip("More actions")
                    .accessibility_label("More actions")
                    .ghost()
                    .small()
                    .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, cx| {
                        container_actions::add_to_menu(menu, MENU, &container, &store, cx)
                    }),
            )
            .child(
                Button::new("close-panel")
                    .icon(IconName::X)
                    .tooltip("Close")
                    .accessibility_label("Close")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
            )
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = Tab::ALL.iter().position(|tab| *tab == self.tab);
        TabBar::new("container-tabs")
            .underline()
            .small()
            .px_4()
            .selected_index(selected.unwrap_or_default())
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.show(Tab::ALL[*index], window, cx);
            }))
            .children(Tab::ALL.map(|tab| TabItem::new().label(tab.label())))
    }

    fn overview(&self, cx: &App) -> AnyElement {
        let Some(details) = &self.details else {
            return notice("Loading…", cx);
        };
        let or_dash = |text: &str| -> SharedString {
            if text.is_empty() {
                "–".into()
            } else {
                text.to_owned().into()
            }
        };
        let id = h_flex()
            .gap_1()
            .child(short_id(&details.id).to_owned())
            .child(
                Clipboard::new("copy-id")
                    .tooltip("Copy the full ID")
                    .accessibility_label("Copy the full ID")
                    .value(details.id.clone()),
            )
            .into_any_element();
        // Can be a whole script. The Inspect tab has all of it.
        let words: Vec<_> = details.command.split_whitespace().collect();
        let command = div()
            .line_clamp(3)
            .child(or_dash(&words.join(" ")))
            .into_any_element();
        let mut facts = DescriptionList::horizontal()
            .columns(2)
            .small()
            .item("ID", id, 1)
            .item("Image", or_dash(&details.image), 1)
            .item("Command", command, 2)
            .item("Created", time::local(&details.created), 1)
            .item("Started", or_dash(&time::local(&details.started)), 1)
            .item("Ports", or_dash(&self.container.ports_label()), 1);
        if !details.finished.is_empty() {
            facts = facts.item("Finished", time::local(&details.finished), 1);
        }
        if let Some(code) = details.exit_code {
            facts = facts.item("Exit code", code.to_string(), 1);
        }
        for (label, value) in [
            ("Error", &details.error),
            ("Health", &details.health),
            ("Restart", &details.restart_policy),
            ("Folder", &details.working_folder),
            ("User", &details.user),
        ] {
            if !value.is_empty() {
                facts = facts.item(label, value.clone(), 1);
            }
        }
        if let Some(project) = &self.container.compose_project {
            facts = facts.item("Project", project.clone(), 1);
        }
        let mounts = details.mounts.iter().map(|mount| {
            let access = if mount.read_only { " (read-only)" } else { "" };
            (mount.target.clone(), format!("{}{access}", mount.source))
        });
        let networks = details
            .networks
            .iter()
            .map(|network| (network.name.clone(), or_dash(&network.address).to_string()));
        v_flex()
            .id("overview")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .p_4()
                    .gap_4()
                    .text_sm()
                    .child(facts)
                    .children(section("Mounts", mounts.collect(), cx))
                    .children(section("Networks", networks.collect(), cx))
                    .children(section("Environment", details.environment.clone(), cx)),
            )
            .into_any_element()
    }

    fn terminal(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = self.container.state.is_running();
        let ended = !self.has_live_shell(cx);
        let bar = ended.then(|| {
            let text = if running {
                "No shell is open."
            } else {
                "The container must be running to open a shell in it."
            };
            h_flex()
                .flex_none()
                .px_4()
                .py_2()
                .gap_3()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .when(running, |bar| {
                    bar.child(
                        Button::new("open-shell")
                            .label("Open a shell")
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_shell(window, cx)),
                            ),
                    )
                })
        });
        v_flex()
            .size_full()
            .children(bar)
            .children(
                self.shell
                    .clone()
                    .map(|shell| div().flex_1().min_h_0().child(shell)),
            )
            .into_any_element()
    }

    fn content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.tab {
            Tab::Overview => self.overview(cx),
            Tab::Logs => div()
                .size_full()
                .children(self.logs.clone())
                .into_any_element(),
            Tab::Terminal => self.terminal(cx),
            Tab::Inspect => Editor::new(&self.json)
                .readonly(true)
                .appearance(false)
                .aria_label("Everything the engine knows about the container")
                .h(gpui_kit::relative(1.))
                .into_any_element(),
        }
    }
}

fn notice(text: &'static str, cx: &App) -> AnyElement {
    div()
        .p_4()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// A titled list of names and values, or nothing if there are none.
fn section(title: &'static str, rows: Vec<(String, String)>, cx: &App) -> Option<impl IntoElement> {
    (!rows.is_empty()).then(|| {
        v_flex()
            .gap_1()
            .text_sm()
            .child(div().font_semibold().child(title))
            .children(rows.into_iter().map(|(name, value)| {
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .w(px(240.))
                            .text_color(cx.theme().muted_foreground)
                            .child(name),
                    )
                    .child(div().flex_1().min_w_0().child(value))
            }))
    })
}

impl Render for ContainerPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(self.header(cx))
            .child(self.tabs(cx))
            .children(self.error.clone().map(|error| {
                div()
                    .flex_none()
                    .px_4()
                    .py_1()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(div().flex_1().min_h_0().child(self.content(cx)))
    }
}
