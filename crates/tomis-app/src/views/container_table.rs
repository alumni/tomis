use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Hsla, SharedString, Window, div, px};
use tomis_engine::model::{Container, ContainerState};

const NAME: usize = 0;
const STATE: usize = 1;
const IMAGE: usize = 2;
const PORTS: usize = 3;

pub struct ContainerTable {
    containers: Vec<Container>,
    columns: [Column; 4],
}

impl ContainerTable {
    pub fn new() -> Self {
        Self {
            containers: Vec::new(),
            columns: [
                Column::new("name", "Name").width(px(240.)),
                Column::new("state", "State").width(px(220.)),
                Column::new("image", "Image").width(px(320.)),
                Column::new("ports", "Ports").width(px(200.)),
            ],
        }
    }

    pub fn containers(&self) -> &[Container] {
        &self.containers
    }

    pub fn set_containers(&mut self, containers: Vec<Container>) {
        self.containers = containers;
    }

    fn text(&self, row: usize, column: usize) -> SharedString {
        let container = &self.containers[row];
        match column {
            NAME => container.name.clone().into(),
            // The engine's wording says more, but Podman leaves it empty for
            // containers that never ran.
            STATE if container.status.is_empty() => container.state.label().into(),
            STATE => container.status.clone().into(),
            IMAGE => container.image.clone().into(),
            _ => container.ports_label().into(),
        }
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

impl TableDelegate for ContainerTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.containers.len()
    }

    fn column(&self, column: usize, _: &App) -> Column {
        self.columns[column].clone()
    }

    fn fill_column(&self, column: usize, _: &App) -> bool {
        column == PORTS
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, column))
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = div().truncate().child(self.text(row, column));
        if column != STATE {
            return text.into_any_element();
        }
        let color = state_color(self.containers[row].state, cx);
        h_flex()
            .gap_2()
            .child(div().size_2().flex_none().rounded_full().bg(color))
            .child(text)
            .into_any_element()
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child("No containers")
    }
}
