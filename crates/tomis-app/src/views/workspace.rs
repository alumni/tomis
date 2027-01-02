use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ResizeHandleRenderer, ResizeHandleState, Transition, transition};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{
    HandleEdge, ResizableState, resizable_panel, resize_handle, v_resizable,
};
use gpui_kit::component::sidebar::{
    COLLAPSED_WIDTH, Sidebar, SidebarItem as _, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{
    ActiveTheme as _, Collapsible as _, Icon, InteractiveElementExt as _, Selectable as _,
    Sizable as _, StyledExt as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Axis, Context, DragMoveEvent, Empty, Entity, FontWeight, MouseButton,
    MouseMoveEvent, Pixels, Point, Rems, Render, SharedString, Subscription, TestSupportExt as _,
    TextStyle, Window, deferred, div, px, relative, rems, svg,
};
use tomis_engine::resources::{Image, Network, Volume};
use tomis_engine::{Advice, Engine, EngineKind, Target, machine};

use super::bottom_panel::{BottomPanel, Hide, NewTerminal};
use super::containers::ContainersView;
use super::machines::MachinesView;
use super::pods::PodsView;
use super::projects::ProjectsView;
use super::resources::{ResourceView, Used};
use super::settings::{self, LATEST_RELEASE};
use crate::assets::SYMBOL_ICON;
use crate::settings::{IconSize, Settings, SettingsFile};
use crate::state::{PanelState, SidebarState, StateFile};
use crate::stores::{Connection, EngineStore, Notice, Place, Updates};
use crate::{appearance, background};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How wide the sidebar can be with a list in it.
const SIDEBAR_WIDTHS: (Pixels, Pixels) = (px(240.), px(800.));

/// Room for a few lines of a terminal, and more than any window is high.
const PANEL_HEIGHTS: (Pixels, Pixels) = (px(120.), px(4000.));

/// Dragged to less than this, the sidebar shows only its icons. It's halfway
/// between them and the least width.
const LIST_FROM: Pixels = px(144.);

/// How wide the sidebar is with nothing but small icons.
const SMALL_ICONS_WIDTH: Pixels = px(40.);

/// How far the corner between the sidebar and the panel reaches each way.
const CORNER_REACH: Pixels = px(7.);

/// How thick the mark on an edge is, across it.
const MARK_THICKNESS: Pixels = px(3.);

/// How long the mark on an edge is, and how solid. They're the kit's own.
fn mark(state: ResizeHandleState) -> (Pixels, f32) {
    match state {
        ResizeHandleState::Idle => (px(0.), 0.),
        ResizeHandleState::Hovered => (px(20.), 0.35),
        ResizeHandleState::Pressed => (px(28.), 0.6),
        ResizeHandleState::Dragging => (px(44.), 0.9),
    }
}

/// Draws an edge the way the kit does, with the mark that grows under the
/// pointer. The kit tells each edge only about itself, so this also takes what
/// happens to the corner, which is for both.
fn edge_appearance(id: &'static str, corner: ResizeHandleState) -> ResizeHandleRenderer {
    std::rc::Rc::new(move |edge, window, cx| {
        let axis = edge.axis();
        let (own, both) = (mark(edge.state()), mark(corner));
        let (length, opacity) = if own.0 >= both.0 { own } else { both };
        let motion = cx.theme().motion_tokens();
        let policy = Transition::new(motion.duration_fast).easing(motion.easing_move.clone());
        let length = transition("mark-length", length, policy.clone(), window, cx);
        // The curve can go past where it ends.
        let opacity = transition("mark-opacity", opacity, policy, window, cx).clamp(0., 1.);
        // Half of it is on each side of the line.
        let back = (MARK_THICKNESS - px(1.)) * -0.5;
        let line = div().flex_none().flex().bg(cx.theme().border);
        let line = match axis {
            Axis::Horizontal => line.w(px(1.)).h_full().items_center(),
            Axis::Vertical => line.h(px(1.)).w_full().items_start().justify_center(),
        };
        let line = line.when(length > px(0.5), |line| {
            let mark = div()
                .id(id)
                .test_support()
                .flex_none()
                .rounded(cx.theme().radius_full())
                .bg(cx.theme().muted_foreground)
                .opacity(opacity);
            let mark = match axis {
                Axis::Horizontal => mark.w(MARK_THICKNESS).h(length).ml(back),
                Axis::Vertical => mark.h(MARK_THICKNESS).w(length).mt(back),
            };
            // The sidebar would cut off the half that's past its edge.
            line.child(match edge.edge() {
                Some(_) => deferred(mark).into_any_element(),
                None => mark.into_any_element(),
            })
        });
        Some(line.into_any_element())
    })
}

/// What's dragged to resize the sidebar. There's nothing to see.
#[derive(Clone, Copy)]
struct SidebarEdge {
    was_collapsed: bool,
    state_before: SidebarState,
    /// Whether it's the corner, which resizes the panel as well.
    with_panel: bool,
}

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// How far below its top a line of text in the app's font has its baseline, in
/// whole pixels of the screen. `items_baseline` only lines up the bottoms.
fn baseline(
    text: &'static str,
    size: Rems,
    weight: FontWeight,
    window: &Window,
    cx: &App,
) -> Pixels {
    let style = TextStyle {
        font_family: cx.theme().font_family.clone(),
        font_size: size.into(),
        font_weight: weight,
        ..window.text_style()
    };
    let size = size.to_pixels(window.rem_size());
    let height = style.line_height.to_pixels(size.into(), window.rem_size());
    let run = style.to_run(text.len());
    let line = window
        .text_system()
        .shape_line(text.into(), size, &[run], None);
    window.pixel_snap((window.pixel_snap(height) + line.ascent - line.descent) / 2.)
}

/// How wide the sidebar can be in this window, where the details need room too.
fn sidebar_widths(window: &Window) -> (Pixels, Pixels) {
    let (least, most) = SIDEBAR_WIDTHS;
    (
        least,
        most.min(window.viewport_size().width / 2.).max(least),
    )
}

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

/// The message about it, if it's for reading.
fn notification(notice: &Notice) -> Option<Notification> {
    Some(match notice {
        Notice::Done(message) => Notification::success(message.clone()),
        Notice::Warning { title, message } => {
            Notification::warning(message.clone()).title(title.clone())
        }
        Notice::Failed { title, message } => {
            Notification::error(message.clone()).title(title.clone())
        }
        Notice::Show(_) | Notice::Terminal(_) => return None,
    })
}

pub struct Workspace {
    store: Entity<EngineStore>,
    updates: Entity<Updates>,
    section: Section,
    settings: Settings,
    settings_file: SettingsFile,
    /// Saying it once is enough if they can't be saved.
    has_failed_to_save: bool,
    sidebar_state: SidebarState,
    panel_state: PanelState,
    state_file: StateFile,
    containers: Entity<ContainersView>,
    images: Entity<ResourceView<Used<Image>>>,
    volumes: Entity<ResourceView<Used<Volume>>>,
    networks: Entity<ResourceView<Used<Network>>>,
    projects: Entity<ProjectsView>,
    pods: Entity<PodsView>,
    machines: Entity<MachinesView>,
    /// At the bottom, with the terminals.
    panel: Entity<BottomPanel>,
    /// How the height is shared between the details and the panel.
    heights: Entity<ResizableState>,
    /// How far the pointer has gone with the corner.
    corner: ResizeHandleState,
    _subscriptions: [Subscription; 7],
}

impl Workspace {
    pub fn new(
        store: Entity<EngineStore>,
        updates: Entity<Updates>,
        panel: Entity<BottomPanel>,
        settings_file: SettingsFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = settings_file.load().unwrap_or_else(|problem| {
            // The window can't show anything yet.
            cx.defer_in(window, move |_, window, cx| {
                let notification = Notification::warning(problem)
                    .title("Couldn't read the settings, so the usual ones are used");
                window.push_notification(notification, cx);
            });
            Settings::default()
        });
        appearance::sync(&settings, window, cx);
        updates.update(cx, |updates, cx| {
            updates.set_automatic(settings.check_for_updates, cx);
        });
        background::set_close_to_tray(settings.close_to_tray, cx);
        let state_file = settings_file.state_file();
        let state = state_file.load();
        // It may have been in a window before.
        panel.update(cx, |panel, cx| panel.attach(window, cx));
        let heights = cx.new(|_| ResizableState::default());
        let subscriptions = [
            cx.observe(&heights, |_, _, cx| cx.notify()),
            cx.subscribe(&panel, |this, _, _: &Hide, cx| {
                // The corner goes with it, wherever the pointer is.
                this.corner = ResizeHandleState::Idle;
                cx.notify();
            }),
            cx.subscribe_in(&panel, window, |this, _, _: &NewTerminal, window, cx| {
                let folder = this.terminal_folder(cx);
                this.open_terminal(folder, window, cx);
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                appearance::sync(&this.settings, window, cx);
            }),
            cx.observe(&store, |this, store, cx| {
                if !this.section.is_offered(store.read(cx)) {
                    this.section = Section::Containers;
                }
                cx.notify();
            }),
            cx.observe(&updates, |_, _, cx| cx.notify()),
            cx.subscribe_in(&store, window, |this, _, notice, window, cx| {
                match notice {
                    Notice::Show(place) => {
                        // The list selects it as soon as it's there.
                        this.section = match place {
                            Place::Container { .. } => Section::Containers,
                            Place::Thing(Target::Image(_)) => Section::Images,
                            Place::Thing(Target::Volume(_)) => Section::Volumes,
                            Place::Thing(Target::Network(_)) => Section::Networks,
                        };
                        cx.notify();
                    }
                    Notice::Terminal(folder) => {
                        this.open_terminal(Some(folder.clone()), window, cx);
                    }
                    _ => {}
                }
                if let Some(notification) = notification(notice) {
                    window.push_notification(notification, cx);
                }
            }),
        ];
        Self {
            section: Section::Containers,
            settings,
            settings_file,
            has_failed_to_save: false,
            sidebar_state: state.sidebar,
            panel_state: state.panel,
            state_file,
            containers: cx.new(|cx| ContainersView::new(store.clone(), window, cx)),
            images: cx.new(|cx| ResourceView::new(store.clone(), window, cx)),
            volumes: cx.new(|cx| ResourceView::new(store.clone(), window, cx)),
            networks: cx.new(|cx| ResourceView::new(store.clone(), window, cx)),
            projects: cx.new(|cx| ProjectsView::new(store.clone(), window, cx)),
            pods: cx.new(|cx| PodsView::new(store.clone(), window, cx)),
            machines: cx.new(|cx| MachinesView::new(store.clone(), window, cx)),
            panel,
            heights,
            corner: ResizeHandleState::Idle,
            store,
            updates,
            _subscriptions: subscriptions,
        }
    }

    /// Shows what nobody could see before. It stays until the user closes it,
    /// because the window may still be behind others.
    pub fn tell_missed(&self, missed: Vec<Notice>, window: &mut Window, cx: &mut Context<Self>) {
        // The window can't show anything yet.
        cx.defer_in(window, move |_, window, cx| {
            for notification in missed.iter().filter_map(notification) {
                window.push_notification(notification.autohide(false), cx);
            }
        });
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn updates(&self) -> &Entity<Updates> {
        &self.updates
    }

    /// Makes a change that shows at once, and saves it.
    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut Settings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        change(&mut self.settings);
        appearance::sync(&self.settings, window, cx);
        self.updates.update(cx, |updates, cx| {
            updates.set_automatic(self.settings.check_for_updates, cx);
        });
        background::set_close_to_tray(self.settings.close_to_tray, cx);
        self.save_settings(window, cx);
        cx.notify();
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Err(problem) = self.settings_file.save(&self.settings) else {
            return;
        };
        if !std::mem::replace(&mut self.has_failed_to_save, true) {
            let notification = Notification::warning(problem).title("Couldn't save the settings");
            window.push_notification(notification, cx);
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
        div().min_w_0().child(
            Button::new("switch-engine")
                .small()
                .ghost()
                .accessibility_label(format!("Engine: {label}{status}"))
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(div().flex_none().size_2().rounded_full().bg(color))
                        // Buttons have lines so low that they cut off a "g".
                        .child(div().truncate().line_height(relative(1.5)).child(label))
                        .child(Icon::new(IconName::ChevronsUpDown).small()),
                )
                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, cx| {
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

    fn title_bar(&self, window: &Window, cx: &App) -> impl IntoElement {
        let (name_size, version_size) = (rems(0.875), rems(0.75));
        let name_baseline = baseline(crate::APP_NAME, name_size, FontWeight::MEDIUM, window, cx);
        let version_baseline = baseline(VERSION, version_size, FontWeight::NORMAL, window, cx);
        let version = div()
            .mt(name_baseline - version_baseline)
            .text_size(version_size)
            .font_normal()
            .text_color(cx.theme().muted_foreground)
            .child(VERSION);
        let name = h_flex()
            .id("title")
            .test_support()
            .aria_label(format!("{} {VERSION}", crate::APP_NAME))
            .items_start()
            .gap_1p5()
            .child(crate::APP_NAME)
            .child(version);
        // Inside the bar it would be centred next to the window's buttons.
        let title = h_flex()
            .absolute()
            .inset_0()
            .justify_center()
            .gap_1p5()
            .text_size(name_size)
            .font_medium()
            .child(
                svg()
                    .path(SYMBOL_ICON)
                    .flex_none()
                    .size_4()
                    .text_color(cx.theme().foreground),
            )
            .child(name);
        div()
            .flex_none()
            .relative()
            .child(TitleBar::new())
            .child(title)
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sidebar = &mut self.settings.sidebar;
        sidebar.collapsed = !sidebar.collapsed;
        self.save_settings(window, cx);
        cx.notify();
    }

    fn set_icon_size(&mut self, size: IconSize, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sidebar.icon_size != size {
            self.settings.sidebar.icon_size = size;
            self.save_settings(window, cx);
            cx.notify();
        }
    }

    /// Goes to a section and shows its list, or hides the list if it's there
    /// already.
    fn pick_section(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        let is_same = std::mem::replace(&mut self.section, section) == section;
        if is_same || self.settings.sidebar.collapsed {
            self.toggle_sidebar(window, cx);
        }
        cx.notify();
    }

    /// The folder of what the user is looking at, for a terminal to start in.
    fn terminal_folder(&self, cx: &App) -> Option<PathBuf> {
        match self.section {
            Section::Projects => self.projects.read(cx).folder(cx),
            _ => None,
        }
    }

    /// Shows the panel with a new terminal, in the user's own folder if none is
    /// given.
    fn open_terminal(
        &mut self,
        folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panel.update(cx, |panel, cx| {
            panel.open_terminal(folder, window, cx);
            // It stays empty if there's no shell to start.
            panel.is_open = !panel.is_empty();
        });
        cx.notify();
    }

    fn is_panel_open(&self, cx: &App) -> bool {
        self.panel.read(cx).is_open
    }

    /// Shows or hides the panel. What runs in it goes on.
    pub fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_panel_open(cx) {
            self.panel.update(cx, |panel, _| panel.is_open = false);
            // The corner goes with it.
            self.corner = ResizeHandleState::Idle;
            cx.notify();
        } else if self.panel.read(cx).is_empty() {
            let folder = self.terminal_folder(cx);
            self.open_terminal(folder, window, cx);
        } else {
            self.panel.update(cx, |panel, cx| {
                panel.is_open = true;
                panel.focus(window, cx);
            });
            cx.notify();
        }
    }

    /// Keeps the height that the panel was dragged to.
    fn panel_resized(&mut self, height: Pixels, cx: &App) {
        let (least, most) = PANEL_HEIGHTS;
        let panel = PanelState {
            height: f32::from(height.round().clamp(least, most)) as u16,
        };
        if self.is_panel_open(cx) && panel != self.panel_state {
            self.panel_state = panel;
            // At worst it has the earlier height at the next start.
            let _ = self.state_file.change(|state| state.panel = panel);
        }
    }

    fn panel_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_open = self.is_panel_open(cx);
        let label = if is_open {
            "Hide the terminals"
        } else {
            "Show the terminals"
        };
        Button::new("toggle-panel")
            .small()
            .ghost()
            .icon(IconName::SquareTerminal)
            .tooltip(label)
            .accessibility_label(label)
            .aria_expanded(is_open)
            .selected(is_open)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_panel(window, cx)))
    }

    /// How high the panel really is, which depends on the window too.
    fn panel_height(&self, cx: &App) -> Option<Pixels> {
        let height = self.heights.read(cx).sizes().get(1).copied();
        height.filter(|_| self.is_panel_open(cx))
    }

    /// Starts dragging the sidebar's edge, or the corner.
    fn start_resizing(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(&SidebarEdge, &Point<Pixels>, &mut Window, &mut App) -> Entity<SidebarEdge> + use<>
    {
        let workspace = cx.weak_entity();
        move |edge, _, window, cx| {
            let edge = cx.new(|_| *edge);
            let workspace = workspace.clone();
            if edge.read(cx).with_panel {
                let _ = workspace.update(cx, |this, cx| {
                    this.set_corner(ResizeHandleState::Dragging, cx);
                });
            }
            // It's let go of when the drag ends, wherever that is.
            cx.observe_release_in(&edge, window, move |edge, window, cx| {
                let edge = *edge;
                let _ = workspace.update(cx, |this, cx| this.finish_resizing(edge, window, cx));
            })
            .detach();
            edge
        }
    }

    fn set_corner(&mut self, corner: ResizeHandleState, cx: &mut Context<Self>) {
        if self.corner != corner {
            self.corner = corner;
            cx.notify();
        }
    }

    /// Ends what the pointer was doing with the corner, if it was that.
    fn leave_corner(&mut self, from: ResizeHandleState, cx: &mut Context<Self>) {
        if self.corner == from {
            self.set_corner(ResizeHandleState::Idle, cx);
        }
    }

    /// The corner where the sidebar's edge meets the panel's, which resizes
    /// both. There's nothing to see but the marks on the two edges.
    fn corner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let height = self.panel_height(cx)?;
        let edge = SidebarEdge {
            with_panel: true,
            ..self.sidebar_edge()
        };
        let start = self.start_resizing(cx);
        Some(
            div()
                .id("resize-both")
                .test_support()
                .absolute()
                // The sidebar's edge is on its side of the border.
                .left(-CORNER_REACH - px(2.))
                .bottom(height - CORNER_REACH)
                .size(CORNER_REACH * 2.)
                .cursor_nesw_resize()
                // Where the pointer is only counts while no button is down.
                .on_mouse_move(cx.listener(|this, moved: &MouseMoveEvent, _, cx| {
                    if this.corner == ResizeHandleState::Idle && moved.pressed_button.is_none() {
                        this.set_corner(ResizeHandleState::Hovered, cx);
                    }
                }))
                .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                    if !is_over {
                        this.leave_corner(ResizeHandleState::Hovered, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.set_corner(ResizeHandleState::Pressed, cx)),
                )
                // The pointer says so when it moves, if it's still over it.
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.leave_corner(ResizeHandleState::Pressed, cx);
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.leave_corner(ResizeHandleState::Pressed, cx);
                    }),
                )
                .on_drag(edge, move |edge, at, window, cx| {
                    start(edge, &at, window, cx)
                }),
        )
    }

    fn sidebar_edge(&self) -> SidebarEdge {
        SidebarEdge {
            was_collapsed: self.settings.sidebar.collapsed,
            state_before: self.sidebar_state,
            with_panel: false,
        }
    }

    /// Saves what dragging the edge has changed.
    fn finish_resizing(&mut self, edge: SidebarEdge, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_corner(ResizeHandleState::Dragging, cx);
        if edge.with_panel
            && let Some(height) = self.panel_height(cx)
        {
            self.panel_resized(height, cx);
        }
        if self.settings.sidebar.collapsed != edge.was_collapsed {
            self.save_settings(window, cx);
        }
        let sidebar = self.sidebar_state;
        if sidebar != edge.state_before {
            // At worst it has the earlier width at the next start.
            let _ = self.state_file.change(|state| state.sidebar = sidebar);
        }
    }

    /// Only there if there's a newer version.
    fn update_button(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let version = self.updates.read(cx).available()?;
        Some(
            Button::new("open-update")
                .small()
                .ghost()
                .icon(Icon::new(IconName::CircleArrowUp).text_color(cx.theme().success))
                .label(format!("Tomis {version} is available"))
                .tooltip("Open its page on GitHub")
                .on_click(|_, _, cx| cx.open_url(LATEST_RELEASE)),
        )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        StatusBar::new()
            .flex_none()
            .left(self.engine_switcher(cx))
            .right(
                h_flex()
                    .children(self.update_button(cx))
                    .child(self.panel_toggle(cx)),
            )
    }

    fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let sections = Section::ALL.into_iter();
        let sections: Vec<_> = sections
            .filter(|(section, ..)| section.is_offered(store))
            .collect();
        let settings = self.settings.sidebar;
        let is_small = settings.icon_size == IconSize::Small;
        let (least, most) = sidebar_widths(window);
        // The file can say anything.
        let width = px(self.sidebar_state.width.into()).clamp(least, most);
        let icon_size = if is_small { px(16.) } else { px(20.) };
        let icons_width = if is_small {
            SMALL_ICONS_WIDTH
        } else {
            COLLAPSED_WIDTH
        };
        // More would squeeze the icon.
        let padding = if is_small { px(3.) } else { px(4.) };
        // The names are in the tooltips.
        let item = |label: &'static str, icon: IconName| {
            SidebarMenuItem::new(label)
                .icon(Icon::new(icon).size(icon_size))
                .text_xs()
                .px(padding)
                .py(if is_small { px(4.) } else { px(6.) })
        };
        let workspace = cx.entity();
        let footer = SidebarMenu::new()
            .child(
                item("Settings", IconName::Settings)
                    .on_click(move |_, window, cx| settings::open(&workspace, window, cx)),
            )
            .collapsed(true)
            .render("sidebar-footer-menu", window, cx)
            .into_any_element();
        let footer = div()
            .w_full()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().sidebar_border)
            .child(footer);
        let icons = Sidebar::new("sidebar")
            .collapsed(true)
            .when(is_small, |this| this.max_w(SMALL_ICONS_WIDTH))
            .child(SidebarMenu::new().children(sections.into_iter().map(
                |(section, label, icon)| {
                    item(label, icon)
                        .active(self.section == section)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_section(section, window, cx);
                        }))
                },
            )))
            .footer(footer);
        let edge = self.sidebar_edge();
        let menu_workspace = cx.weak_entity();
        div()
            .flex()
            .flex_none()
            .relative()
            .child(
                div()
                    .id("sidebar-icons")
                    .test_support()
                    .flex_none()
                    // The library keeps room for icons of the normal size.
                    .w(icons_width)
                    .child(icons)
                    .context_menu(move |menu, _, _| {
                        let item = |label: &'static str, size| {
                            let workspace = menu_workspace.clone();
                            PopupMenuItem::new(label)
                                .checked(settings.icon_size == size)
                                .on_click(move |_, window, cx| {
                                    let _ = workspace.update(cx, |this, cx| {
                                        this.set_icon_size(size, window, cx);
                                    });
                                })
                        };
                        menu.item(item("Normal icons", IconSize::Normal))
                            .item(item("Small icons", IconSize::Small))
                    }),
            )
            .when(!settings.collapsed, |this| {
                this.child(
                    div()
                        .id("sidebar-list")
                        .test_support()
                        .flex_none()
                        .w(width - icons_width)
                        .h_full()
                        .bg(cx.theme().sidebar)
                        .text_color(cx.theme().sidebar_foreground)
                        .border_r_1()
                        .border_color(cx.theme().sidebar_border)
                        .child(self.list(cx)),
                )
            })
            .child(
                resize_handle("resize-sidebar", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .with_appearance(edge_appearance("sidebar-edge-mark", self.corner))
                    .on_double_click(
                        cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)),
                    )
                    .on_drag(edge, self.start_resizing(cx)),
            )
            .on_drag_move(cx.listener(
                move |this, drag: &DragMoveEvent<SidebarEdge>, window, cx| {
                    let width = drag.event.position.x - drag.bounds.left();
                    // The sidebar ends where the panel does.
                    let height = drag.bounds.bottom() - drag.event.position.y;
                    // An icon brings back what there was before, not what the
                    // drag only passed on its way.
                    let before = *drag.drag(cx);
                    let is_collapsed = width < LIST_FROM;
                    this.settings.sidebar.collapsed = is_collapsed;
                    this.sidebar_state = if is_collapsed {
                        before.state_before
                    } else {
                        SidebarState {
                            width: f32::from(width.round().clamp(least, most)) as u16,
                        }
                    };
                    if before.with_panel {
                        this.heights.update(cx, |heights, cx| {
                            heights.resize_panel(1, height, window, cx);
                        });
                    }
                    cx.notify();
                },
            ))
    }

    /// What there is in the current section.
    fn list(&self, cx: &App) -> AnyElement {
        match self.section {
            Section::Containers => self.containers.read(cx).list().into_any_element(),
            Section::Images => self.images.read(cx).list().into_any_element(),
            Section::Volumes => self.volumes.read(cx).list().into_any_element(),
            Section::Networks => self.networks.read(cx).list().into_any_element(),
            Section::Projects => self.projects.read(cx).list().into_any_element(),
            Section::Pods => self.pods.read(cx).list().into_any_element(),
            Section::Machines => self.machines.read(cx).list().into_any_element(),
        }
    }

    /// The details of what's selected there.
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
        let (least_height, most_height) = PANEL_HEIGHTS;
        // The file can say anything.
        let panel_height = px(self.panel_state.height.into()).clamp(least_height, most_height);
        let workspace = cx.weak_entity();
        let corner = self.corner(cx);
        let body = h_flex()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(self.sidebar(window, cx))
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
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .child(
                                v_resizable("workspace")
                                    .with_state(&self.heights)
                                    .with_handle_appearance(edge_appearance(
                                        "panel-edge-mark",
                                        self.corner,
                                    ))
                                    .on_resize(move |state, _, cx| {
                                        let height = state.read(cx).sizes().get(1).copied();
                                        let (Some(height), Some(workspace)) =
                                            (height, workspace.upgrade())
                                        else {
                                            return;
                                        };
                                        workspace
                                            .update(cx, |this, cx| this.panel_resized(height, cx));
                                    })
                                    .child(
                                        resizable_panel()
                                            .size_range(px(160.)..px(4000.))
                                            .child(content),
                                    )
                                    .child(
                                        resizable_panel()
                                            .size(panel_height)
                                            .size_range(least_height..most_height)
                                            .visible(self.is_panel_open(cx))
                                            .child(self.panel.clone()),
                                    ),
                            )
                            // Above both edges, where they meet.
                            .children(corner),
                    ),
            );
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.title_bar(window, cx))
            .child(body)
            .child(self.status_bar(cx))
    }
}
