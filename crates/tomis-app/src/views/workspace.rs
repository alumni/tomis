use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Decorations, Entity, Render, SharedString, Subscription, Window, div, px,
};
use tomis_engine::resources::{Image, Network, Volume};
use tomis_engine::{Advice, Engine, EngineKind, machine};

use super::containers::ContainersView;
use super::machines::MachinesView;
use super::pods::PodsView;
use super::projects::ProjectsView;
use super::resources::{ResourceView, Used};
use crate::stores::{Connection, EngineStore, Notice};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Containers,
    Projects,
    Pods,
    Images,
    Volumes,
    Networks,
    Machines,
}

impl Section {
    const ALL: [(Self, &'static str, IconName); 7] = [
        (Self::Containers, "Containers", IconName::Container),
        (Self::Projects, "Projects", IconName::Layers),
        (Self::Pods, "Pods", IconName::Boxes),
        (Self::Images, "Images", IconName::Box),
        (Self::Volumes, "Volumes", IconName::HardDrive),
        (Self::Networks, "Networks", IconName::Network),
        (Self::Machines, "Machines", IconName::Server),
    ];

    /// Whether there can be anything in it.
    fn is_offered(self, store: &EngineStore) -> bool {
        match self {
            Self::Pods => store
                .current()
                .is_some_and(|engine| engine.info().kind == EngineKind::Podman),
            Self::Machines => store
                .machines()
                .is_some_and(|machines| machine::NEEDED || !machines.is_empty()),
            _ => true,
        }
    }
}

pub struct Workspace {
    store: Entity<EngineStore>,
    section: Section,
    containers: Entity<ContainersView>,
    images: Entity<ResourceView<Used<Image>>>,
    volumes: Entity<ResourceView<Used<Volume>>>,
    networks: Entity<ResourceView<Used<Network>>>,
    projects: Entity<ProjectsView>,
    pods: Entity<PodsView>,
    machines: Entity<MachinesView>,
    _subscriptions: [Subscription; 2],
}

impl Workspace {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&store, |this, store, cx| {
                if !this.section.is_offered(store.read(cx)) {
                    this.section = Section::Containers;
                }
                cx.notify();
            }),
            cx.subscribe_in(&store, window, |this, _, notice, window, cx| {
                let notification = match notice {
                    Notice::Show(_) => {
                        // The list selects it as soon as it's there.
                        this.section = Section::Containers;
                        cx.notify();
                        return;
                    }
                    Notice::Warning { title, message } => {
                        Notification::warning(message.clone()).title(title.clone())
                    }
                    Notice::Done(message) => Notification::success(message.clone()),
                    Notice::Failed { title, message } => {
                        Notification::error(message.clone()).title(title.clone())
                    }
                };
                window.push_notification(notification, cx);
            }),
        ];
        Self {
            section: Section::Containers,
            containers: cx.new(|cx| ContainersView::new(store.clone(), window, cx)),
            images: cx.new(|cx| ResourceView::new(store.clone(), window, cx)),
            volumes: cx.new(|cx| ResourceView::new(store.clone(), window, cx)),
            networks: cx.new(|cx| ResourceView::new(store.clone(), window, cx)),
            projects: cx.new(|cx| ProjectsView::new(store.clone(), window, cx)),
            pods: cx.new(|cx| PodsView::new(store.clone(), window, cx)),
            machines: cx.new(|cx| MachinesView::new(store.clone(), window, cx)),
            store,
            _subscriptions: subscriptions,
        }
    }

    fn engine_switcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let label: SharedString = match store.connection() {
            Connection::Searching => "Looking…".into(),
            Connection::Connected(engine) | Connection::Lost(engine) => name(engine).into(),
            Connection::Unavailable(_) => "No engine".into(),
        };
        let color = match store.connection() {
            Connection::Connected(_) => cx.theme().success,
            Connection::Lost(_) => cx.theme().danger,
            _ => cx.theme().muted_foreground,
        };
        let status = match store.connection() {
            Connection::Lost(_) => ", not answering",
            _ => "",
        };
        let store = self.store.clone();
        div().w_full().p_2().child(
            Button::new("switch-engine")
                .w_full()
                .ghost()
                .accessibility_label(format!("Engine: {label}{status}"))
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(div().flex_none().size_2().rounded_full().bg(color))
                        .child(div().flex_1().truncate().child(label))
                        .child(Icon::new(IconName::ChevronsUpDown).small()),
                )
                .dropdown_menu(move |mut menu, _, cx| {
                    let (current, engines, searching) = {
                        let store = store.read(cx);
                        let engines: Vec<_> = store
                            .probes()
                            .iter()
                            .map(|probe| (probe.endpoint.clone(), probe.result.clone()))
                            .collect();
                        let current = store.current().map(Engine::endpoint).cloned();
                        (current, engines, store.is_searching())
                    };
                    menu = menu.max_w(px(480.));
                    for (endpoint, result) in engines {
                        let address = endpoint.to_string();
                        let address = address.trim_start_matches("unix://");
                        let item = match result {
                            Ok(engine) => {
                                let store = store.clone();
                                PopupMenuItem::new(format!("{} – {address}", name(&engine)))
                                    .checked(current.as_ref() == Some(&endpoint))
                                    .on_click(move |_, _, cx| {
                                        store.update(cx, |store, cx| {
                                            // Picking the one in use changes nothing.
                                            if store.engine().map(Engine::endpoint)
                                                != Some(engine.endpoint())
                                            {
                                                store.connect(engine.clone(), cx);
                                            }
                                        });
                                    })
                            }
                            Err(failure) => {
                                PopupMenuItem::new(format!("{address}: {}", failure.label()))
                                    .disabled(true)
                            }
                        };
                        menu = menu.item(item);
                    }
                    let store = store.clone();
                    menu.separator().item(
                        PopupMenuItem::new("Look again")
                            .icon(IconName::RefreshCw)
                            .disabled(searching)
                            .on_click(move |_, _, cx| {
                                store.update(cx, |store, cx| store.search(cx));
                            }),
                    )
                }),
        )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let sections = Section::ALL.into_iter();
        let sections: Vec<_> = sections
            .filter(|(section, ..)| section.is_offered(store))
            .collect();
        Sidebar::new("sidebar")
            .collapsible(false)
            .w(px(200.))
            .header(self.engine_switcher(cx))
            .child(SidebarMenu::new().children(sections.into_iter().map(
                |(section, label, icon)| {
                    SidebarMenuItem::new(label)
                        .icon(icon)
                        .active(self.section == section)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.section = section;
                            cx.notify();
                        }))
                },
            )))
    }

    fn content(&self) -> AnyElement {
        match self.section {
            Section::Containers => self.containers.clone().into_any_element(),
            Section::Images => self.images.clone().into_any_element(),
            Section::Volumes => self.volumes.clone().into_any_element(),
            Section::Networks => self.networks.clone().into_any_element(),
            Section::Projects => self.projects.clone().into_any_element(),
            Section::Pods => self.pods.clone().into_any_element(),
            Section::Machines => self.machines.clone().into_any_element(),
        }
    }
}

fn name(engine: &Engine) -> String {
    let info = engine.info();
    format!("{} {}", info.kind.label(), info.version)
}

fn unavailable(advice: &[Advice], cx: &Context<Workspace>) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_4()
        .p_8()
        .child(
            div()
                .text_lg()
                .font_semibold()
                .child("No container engine is running"),
        )
        .children(advice.iter().enumerate().map(|(index, advice)| {
            v_flex()
                .max_w(px(520.))
                .gap_2()
                .items_center()
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child(advice.text)
                .children(advice.command.map(|command| {
                    h_flex()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .text_color(cx.theme().foreground)
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_sm()
                                .child(command),
                        )
                        .child(
                            Clipboard::new(("copy-command", index))
                                .accessibility_label("Copy the command")
                                .value(command),
                        )
                }))
        }))
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("Tomis connects as soon as one is available."),
        )
        .into_any_element()
}

/// Some desktops, such as GNOME on Wayland, leave the title bar and its buttons to
/// the app. Where the system draws them, this is nothing.
fn title_bar(window: &Window) -> Option<TitleBar> {
    matches!(window.window_decorations(), Decorations::Client { .. })
        .then(|| TitleBar::new().child(crate::APP_NAME))
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let connection = store.connection();
        let trouble: Option<SharedString> = match connection {
            Connection::Lost(engine) => Some(
                format!(
                    "{} stopped answering. Trying to reconnect…",
                    engine.info().kind.label()
                )
                .into(),
            ),
            _ => store.problem().cloned(),
        };
        let content = match connection {
            // A machine may be just what's missing.
            Connection::Unavailable(advice) if self.section != Section::Machines => {
                unavailable(advice, cx)
            }
            _ => self.content(),
        };
        let body = h_flex()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .children(trouble.map(|trouble| {
                        div()
                            .flex_none()
                            .px_4()
                            .py_2()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(trouble)
                    }))
                    .child(div().flex_1().min_h_0().child(content)),
            );
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(title_bar(window))
            .child(body)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, Tiling};

    use super::*;

    struct Titled;

    impl Render for Titled {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(title_bar(window))
        }
    }

    #[gpui_kit::test]
    fn window_buttons_are_drawn_only_when_the_desktop_does_not(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, _| Titled).into();
        let mut has_buttons = |decorations| {
            cx.simulate_window_decorations_change(window, decorations);
            cx.update_window(window, |_, window, cx| {
                window.refresh();
                window.render_frame(cx);
                ["minimize", "maximize", "close"].map(|id| window.try_find(id).is_some())
            })
            .expect("the window is open")
        };
        let tiling = Tiling::default();
        assert_eq!(has_buttons(Decorations::Client { tiling }), [true; 3]);
        assert_eq!(has_buttons(Decorations::Server), [false; 3]);
    }
}
