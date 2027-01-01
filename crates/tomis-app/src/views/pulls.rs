//! Downloading images.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, Focusable as _, SharedString, Window, div, px};
use tomis_engine::pull::Layer;

use super::list::{Name, tool};
use crate::format;
use crate::stores::{EngineStore, Pull};

pub fn button(store: &Entity<EngineStore>) -> impl IntoElement + use<> {
    let store = store.clone();
    tool("pull-image", IconName::Download, "Pull an image…")
        .on_click(move |_, window, cx| ask(&store, window, cx))
}

fn ask(store: &Entity<EngineStore>, window: &mut Window, cx: &mut App) {
    let store = store.clone();
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("docker.io/library/alpine:3"));
    let input = name.clone();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let store = store.clone();
        let name = name.clone();
        dialog
            .confirm()
            .title("Pull an image")
            .description(
                v_flex()
                    .gap_3()
                    .child("Its name and version. Without a version you get the latest.")
                    .child(
                        Input::new(&name)
                            .id("image-to-pull")
                            .aria_label("Image to pull"),
                    ),
            )
            .ok_text("Pull")
            .on_ok(move |_, _, cx| {
                let reference = name.read(cx).value().trim().to_owned();
                if reference.is_empty() {
                    return false;
                }
                store.update(cx, |store, cx| store.pull(&reference, cx));
                true
            })
    });
    // The dialog takes the focus when it opens; typing should work at once.
    window.defer(cx, move |window, cx| {
        input.focus_handle(cx).focus(window, cx);
    });
}

/// The downloads under way, and those that failed.
pub fn list(store: &Entity<EngineStore>, cx: &App) -> Option<AnyElement> {
    let pulls = store.read(cx).pulls();
    (!pulls.is_empty()).then(|| {
        v_flex()
            .id("pulls")
            .max_h(px(260.))
            .border_t_1()
            .border_color(cx.theme().border)
            .overflow_y_scrollbar()
            .children(pulls.iter().map(|pull| row(pull, store, cx)))
            .into_any_element()
    })
}

fn row(pull: &Pull, store: &Entity<EngineStore>, cx: &App) -> impl IntoElement + use<> {
    let id = pull.id;
    let store = store.clone();
    let progress = &pull.progress;
    let failed = pull.error.is_some();
    let status: SharedString = match &pull.error {
        Some(error) => error.clone(),
        None if progress.layers.is_empty() => "Starting…".into(),
        None => format!(
            "{} of {} layers",
            progress.layers_done(),
            progress.layers.len()
        )
        .into(),
    };
    let label = if failed { "Dismiss" } else { "Stop" };
    v_flex()
        .px_3()
        .py_2()
        .gap_1()
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(Name::image(&pull.reference).render(cx)),
                )
                .child(
                    Button::new(("end-pull", id))
                        .label(label)
                        .ghost()
                        .xsmall()
                        .on_click(move |_, _, cx| {
                            store.update(cx, |store, cx| store.end_pull(id, cx));
                        }),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(if failed {
                    cx.theme().danger
                } else {
                    cx.theme().muted_foreground
                })
                .child(status),
        )
        .when(!failed, |row| {
            row.child(Progress::new(("pull", id)).value(progress.fraction() * 100.))
                .children(
                    progress
                        .layers
                        .iter()
                        .filter(|layer| !layer.is_done())
                        .map(|layer| layer_row(layer, cx)),
                )
        })
}

fn layer_row(layer: &Layer, cx: &App) -> impl IntoElement + use<> {
    let amount = match layer.progress {
        Some((done, total)) if total > 0 => {
            format!("{} of {}", format::size(done), format::size(total))
        }
        _ => String::new(),
    };
    h_flex()
        .gap_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(
            div()
                .flex_none()
                .w(px(90.))
                .truncate()
                .font_family(cx.theme().mono_font_family.clone())
                .child(layer.id.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(if amount.is_empty() {
                    layer.status.clone()
                } else {
                    amount
                }),
        )
}
