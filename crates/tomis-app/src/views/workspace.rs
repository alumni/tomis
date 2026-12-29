use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, Render, SharedString, Subscription, Window, div, px};
use tomis_engine::{Advice, Endpoint, Engine};

use super::container_panel::{Closed, ContainerPanel};
use super::container_table::ContainerTable;
use crate::stores::{Connection, EngineStore, Failure};

pub struct Workspace {
    store: Entity<EngineStore>,
    table: Entity<TableState<ContainerTable>>,
    filter: Entity<InputState>,
    /// The engine the panels belong to.
    endpoint: Option<Endpoint>,
    /// By id, so the selection survives a refresh that moves rows.
    selected: Option<String>,
    /// The selected container's, and those with a shell that's still open.
    panels: HashMap<String, (Entity<ContainerPanel>, Subscription)>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(ContainerTable::new(store.clone()), window, cx)
                .col_movable(false)
                .col_selectable(false)
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![
            cx.observe(&store, |this, _, cx| this.reload(cx)),
            cx.subscribe_in(&store, window, |_, _, failure: &Failure, window, cx| {
                window.push_notification(
                    Notification::error(failure.message.clone()).title(failure.title.clone()),
                    cx,
                );
            }),
            cx.subscribe_in(&table, window, |this, table, event, window, cx| {
                if let TableEvent::SelectRow(row) = event {
                    let rows = table.read(cx).delegate().rows();
                    let id = rows.get(*row).map(|container| container.id.clone());
                    this.select(id, window, cx);
                }
            }),
            cx.subscribe(&filter, |this, filter, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = filter.read(cx).value();
                    this.table.update(cx, |table, cx| {
                        table.delegate_mut().set_filter(&text);
                        table.delegate_mut().reload(cx);
                        table.refresh(cx);
                    });
                }
            }),
        ];
        Self {
            store,
            table,
            filter,
            endpoint: None,
            selected: None,
            panels: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let endpoint = store.current().map(Engine::endpoint).cloned();
        if endpoint != self.endpoint {
            self.endpoint = endpoint;
            self.panels.clear();
        } else if store.is_loaded() {
            self.panels.retain(|id, _| store.container(id).is_some());
        }
        if let Some(id) = &self.selected
            && !self.panels.contains_key(id)
        {
            self.selected = None;
        }
        let selected = self.selected.is_some();
        self.table.update(cx, |table, cx| {
            table.delegate_mut().reload(cx);
            table.refresh(cx);
            if !selected {
                table.clear_selection(cx);
            }
        });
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
                this.table.update(cx, |table, cx| table.clear_selection(cx));
                this.select(None, window, cx);
            });
            self.panels.insert(id.clone(), (panel, closed));
        }
        self.selected = Some(id);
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
        Sidebar::new("sidebar")
            .collapsible(false)
            .w(px(200.))
            .header(self.engine_switcher(cx))
            .child(
                SidebarMenu::new().child(
                    SidebarMenuItem::new("Containers")
                        .icon(IconName::Container)
                        .active(true),
                ),
            )
    }

    fn containers(&self) -> AnyElement {
        let list = v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(48.))
                    .px_4()
                    .justify_between()
                    .child(div().font_semibold().child("Containers"))
                    .child(
                        div().w(px(240.)).child(
                            Input::new(&self.filter)
                                .id("filter-containers")
                                .aria_label("Filter containers")
                                .prefix(Icon::new(IconName::Search).small())
                                .cleanable(true)
                                .small(),
                        ),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    DataTable::new(&self.table)
                        .accessibility_label("Containers")
                        .bordered(false),
                ),
            );
        let panel = self.selected.as_ref().and_then(|id| self.panels.get(id));
        v_resizable("containers")
            .child(
                resizable_panel()
                    .size_range(px(140.)..px(4000.))
                    .child(list),
            )
            .child(
                resizable_panel()
                    .size(px(380.))
                    .size_range(px(180.)..px(4000.))
                    .visible(panel.is_some())
                    .children(panel.map(|(panel, _)| panel.clone())),
            )
            .into_any_element()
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let connection = self.store.read(cx).connection();
        let lost = match connection {
            Connection::Lost(engine) => Some(format!(
                "{} stopped answering. Trying to reconnect…",
                engine.info().kind.label()
            )),
            _ => None,
        };
        let content = match connection {
            Connection::Unavailable(advice) => unavailable(advice, cx),
            _ => self.containers(),
        };
        h_flex()
            .size_full()
            .items_stretch()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .children(lost.map(|lost| {
                        div()
                            .flex_none()
                            .px_4()
                            .py_2()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(lost)
                    }))
                    .child(div().flex_1().min_h_0().child(content)),
            )
    }
}
