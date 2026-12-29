use gpui_kit::component::button::Button;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, Focusable as _, Render, SharedString, Subscription, Window, div,
    px,
};

use super::container_table::ContainerTable;
use super::shell::Shell;
use crate::stores::{Connection, EngineStore};

pub struct Workspace {
    store: Entity<EngineStore>,
    table: Entity<TableState<ContainerTable>>,
    /// By id, so the selection survives a refresh that moves rows.
    selected: Option<String>,
    shell: Option<(SharedString, Entity<Shell>)>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(ContainerTable::new(), window, cx)
                .sortable(false)
                .col_movable(false)
                .col_selectable(false)
        });
        let subscriptions = vec![
            cx.observe(&store, |this, _, cx| this.reload(cx)),
            cx.subscribe_in(&table, window, |this, table, event, window, cx| {
                let (TableEvent::SelectRow(row) | TableEvent::DoubleClickedRow(row)) = event else {
                    return;
                };
                let containers = table.read(cx).delegate().containers();
                this.selected = containers.get(*row).map(|container| container.id.clone());
                if matches!(event, TableEvent::DoubleClickedRow(_)) {
                    this.open_shell(window, cx);
                }
                cx.notify();
            }),
        ];
        Self {
            store,
            table,
            selected: None,
            shell: None,
            _subscriptions: subscriptions,
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let containers = self.store.read(cx).containers().to_vec();
        let row = self
            .selected
            .as_ref()
            .and_then(|id| containers.iter().position(|container| &container.id == id));
        if row.is_none() {
            self.selected = None;
        }
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_containers(containers);
            table.refresh(cx);
            match row {
                Some(row) if table.selected_row() != Some(row) => table.set_selected_row(row, cx),
                Some(_) => {}
                None => table.clear_selection(cx),
            }
        });
        cx.notify();
    }

    /// The selected container, if a shell can be opened in it.
    fn shell_target(&self, cx: &Context<Self>) -> Option<(String, SharedString)> {
        let selected = self.selected.as_ref()?;
        let containers = self.store.read(cx).containers();
        let container = containers.iter().find(|item| &item.id == selected)?;
        container
            .state
            .is_running()
            .then(|| (container.id.clone(), container.name.clone().into()))
    }

    fn open_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name)) = self.shell_target(cx) else {
            return;
        };
        let Some(engine) = self.store.read(cx).engine().cloned() else {
            return;
        };
        let shell = cx.new(|cx| Shell::new(engine, id, cx));
        window.focus(&shell.read(cx).terminal().focus_handle(cx), cx);
        self.shell = Some((name, shell));
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let (title, detail): (SharedString, SharedString) = match store.connection() {
            Connection::Connecting => ("Looking for engines…".into(), "".into()),
            Connection::Connected(engine) => {
                let info = engine.info();
                (
                    format!("{} {}", info.kind.label(), info.version).into(),
                    engine.endpoint().to_string().into(),
                )
            }
            Connection::Unavailable(_) => ("No engine".into(), "".into()),
        };
        h_flex()
            .flex_none()
            .h(px(48.))
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().font_semibold().child(title))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
            .child(
                Button::new("open-shell")
                    .label("Open terminal")
                    .small()
                    .disabled(self.shell_target(cx).is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.open_shell(window, cx))),
            )
    }

    fn content(&self, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Connection::Unavailable(failures) = store.connection() else {
            return DataTable::new(&self.table)
                .accessibility_label("Containers")
                .bordered(false)
                .into_any_element();
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .child("No container engine is running"),
            )
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Start Docker or Podman. Tomis connects as soon as it's available."),
            )
            .children(failures.iter().map(|failure| {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(failure.clone())
            }))
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.store.read(cx).error().cloned();
        let shell = self.shell.clone();
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.toolbar(cx))
            .children(error.map(|error| {
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(div().flex_1().min_h_0().child(self.content(cx)))
            .children(shell.map(|(name, shell)| {
                v_flex()
                    .flex_none()
                    .h(px(320.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .flex_none()
                            .px_4()
                            .py_1()
                            .justify_between()
                            .text_sm()
                            .child(name)
                            .child(Button::new("close-shell").label("Close").xsmall().on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.shell = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(div().flex_1().min_h_0().child(shell))
            }))
    }
}
