//! What can be done to a container, the same wherever it's offered.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, Window};
use tomis_engine::ContainerAction;
use tomis_engine::model::Container;

use crate::stores::EngineStore;

pub fn icon(action: ContainerAction) -> IconName {
    match action {
        ContainerAction::Start | ContainerAction::Resume => IconName::Play,
        ContainerAction::Stop => IconName::Square,
        ContainerAction::Restart => IconName::RotateCw,
        ContainerAction::Pause => IconName::Pause,
        ContainerAction::Kill => IconName::Zap,
    }
}

/// Runs an action, after asking if it can lose data.
pub fn run(
    action: ContainerAction,
    container: &Container,
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    if action == ContainerAction::Kill {
        confirm_kill(container, store, window, cx);
    } else {
        store.update(cx, |store, cx| store.run_action(container, action, cx));
    }
}

/// Adds the given actions that make sense now, then removal.
pub fn add_to_menu(
    mut menu: PopupMenu,
    actions: &[ContainerAction],
    container: &Container,
    store: &Entity<EngineStore>,
    cx: &App,
) -> PopupMenu {
    let ready = store.read(cx).is_ready(&container.id);
    for &action in actions {
        if !action.applies_to(container.state) {
            continue;
        }
        let container = container.clone();
        let store = store.clone();
        menu = menu.item(
            PopupMenuItem::new(match action {
                ContainerAction::Kill => "Kill…",
                action => action.label(),
            })
            .icon(icon(action))
            .disabled(!ready)
            .on_click(move |_, window, cx| run(action, &container, &store, window, cx)),
        );
    }
    let container = container.clone();
    let store = store.clone();
    menu.separator().item(
        PopupMenuItem::new("Remove…")
            .icon(IconName::Trash)
            .danger()
            .disabled(!ready)
            .on_click(move |_, window, cx| confirm_remove(&container, &store, window, cx)),
    )
}

fn confirm_kill(
    container: &Container,
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let container = container.clone();
    let store = store.clone();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let killed = container.clone();
        let store = store.clone();
        dialog
            .confirm()
            .title(format!("Kill {}?", container.name))
            .description("It ends at once, without the chance to save its work. Stop is gentler.")
            .ok_text("Kill")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                store.update(cx, |store, cx| {
                    store.run_action(&killed, ContainerAction::Kill, cx);
                });
                true
            })
    });
}

pub fn confirm_remove(
    container: &Container,
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let container = container.clone();
    let store = store.clone();
    let with_volumes = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let removed = container.clone();
        let store = store.clone();
        let ticked = with_volumes.clone();
        let chosen = with_volumes.clone();
        let warning = if container.state.is_running() {
            "It's running, so it will be stopped. Files saved inside it are deleted too."
        } else {
            "Files saved inside it are deleted too."
        };
        dialog
            .confirm()
            .title(format!("Remove {}?", container.name))
            .description(
                v_flex().gap_3().child(warning).child(
                    Checkbox::new("remove-volumes")
                        .label("Also delete its unnamed volumes")
                        .checked(with_volumes.get())
                        .on_change(move |checked, window, _| {
                            ticked.set(*checked);
                            window.refresh();
                        }),
                ),
            )
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                store.update(cx, |store, cx| {
                    store.remove_container(&removed, chosen.get(), cx)
                });
                true
            })
    });
}
