//! Podman's pods: the list, and the details of the selected one.

use std::cmp::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, Render, SharedString, Subscription, Window};
use tomis_engine::ContainerAction;
use tomis_engine::pods::Pod;

use super::actions::{self, Action};
use super::list::{List, Row, Selected};
use super::projects::close_button;
use super::{container_actions, facts, group};
use crate::format;
use crate::stores::EngineStore;

impl Row for Pod {
    const ONE: &'static str = "pod";
    const TITLE: &'static str = "Pods";
    const COLUMNS: &'static [&'static str] = &["Name", "State", "Containers", "Created"];

    fn all(store: &EngineStore) -> Vec<Self> {
        store.pods().to_vec()
    }

    fn key(&self) -> String {
        self.id.clone()
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.name.clone().into(),
            1 => self.state.label().into(),
            2 => names(self).join(", ").into(),
            _ => format::ago(self.created, format::now()).into(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        vec![self.text(1), self.text(2)]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 => self.state.cmp(&other.state),
            2 => self.containers.len().cmp(&other.containers.len()),
            _ => other.created.cmp(&self.created),
        }
    }

    fn default_order(&self, other: &Self) -> Ordering {
        self.state.cmp(&other.state)
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        actions::add_to_menu(menu, pod_actions(self, store, cx))
    }
}

fn names(pod: &Pod) -> Vec<String> {
    let containers = pod.containers.iter();
    containers.map(|member| member.name.clone()).collect()
}

fn pod_actions(pod: &Pod, store: &Entity<EngineStore>, cx: &App) -> Vec<Action> {
    let ready = store.read(cx).is_ready(&pod.id);
    let mut actions: Vec<_> = [
        ("pod-start", ContainerAction::Start),
        ("pod-resume", ContainerAction::Resume),
        ("pod-stop", ContainerAction::Stop),
        ("pod-restart", ContainerAction::Restart),
        ("pod-pause", ContainerAction::Pause),
    ]
    .into_iter()
    .filter(|(_, action)| pod.state.allows(*action))
    .map(|(id, action)| {
        let (pod, store) = (pod.clone(), store.clone());
        let icon = container_actions::icon(action);
        Action::new(id, action.label(), icon, ready, move |_, cx| {
            store.update(cx, |store, cx| store.run_pod_action(&pod, action, cx));
        })
    })
    .collect();
    let (pod, store) = (pod.clone(), store.clone());
    let remove = Action::new(
        "pod-remove",
        "Remove…",
        IconName::Trash,
        ready,
        move |window, cx| confirm_remove(&pod, &store, window, cx),
    );
    actions.push(remove.danger());
    actions
}

fn confirm_remove(pod: &Pod, store: &Entity<EngineStore>, window: &mut Window, cx: &mut App) {
    let (pod, store) = (pod.clone(), store.clone());
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (removed, store) = (pod.clone(), store.clone());
        let names = names(&pod);
        dialog
            .confirm()
            .title(format!("Remove the pod {}?", pod.name))
            .description(
                v_flex()
                    .gap_3()
                    .child(match (names.is_empty(), pod.state.is_running()) {
                        (true, _) => "It has no containers.",
                        (false, true) => {
                            "It's running, so it will be stopped. Its containers go with it, and \
                             so do files saved inside them:"
                        }
                        (false, false) => {
                            "Its containers go with it, and so do files saved inside them:"
                        }
                    })
                    .child(v_flex().children(names)),
            )
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                store.update(cx, |store, cx| store.remove_pod(&removed, cx));
                true
            })
    });
}

pub struct PodsView {
    store: Entity<EngineStore>,
    list: Entity<List<Pod>>,
    selected: Option<String>,
    _subscriptions: [Subscription; 2],
}

impl PodsView {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| List::new(store.clone(), window, cx));
        let subscriptions = [
            cx.observe(&store, |this, _, cx| {
                if this.selected.is_some() && this.pod(cx).is_none() {
                    this.close(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&list, |this, _, Selected(key), cx| {
                this.selected = Some(key.clone());
                cx.notify();
            }),
        ];
        Self {
            store,
            list,
            selected: None,
            _subscriptions: subscriptions,
        }
    }

    /// What's to choose from, for the sidebar.
    pub fn list(&self) -> Entity<List<Pod>> {
        self.list.clone()
    }

    fn pod(&self, cx: &App) -> Option<Pod> {
        let id = self.selected.as_ref()?;
        let mut pods = self.store.read(cx).pods().iter();
        pods.find(|pod| pod.id == *id).cloned()
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.list.update(cx, |list, cx| list.clear_selection(cx));
        cx.notify();
    }

    fn panel(&self, pod: &Pod, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let members: Vec<_> = pod
            .containers
            .iter()
            .filter_map(|member| Some((SharedString::default(), store.container(&member.id)?)))
            .map(|(part, container)| group::Member {
                part,
                container: Some(container.clone()),
                ..group::Member::default()
            })
            .collect();
        let top = if members.is_empty() {
            facts::notice("It has no containers.", cx)
        } else {
            group::members(members, &self.store, cx)
        };
        let close = close_button().on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(group::header(
                pod.name.clone(),
                pod.state.label(),
                pod_actions(pod, &self.store, cx),
                None,
                close,
                cx,
            ))
            .child(
                group::body(top, None)
                    .border_t_1()
                    .border_color(cx.theme().border),
            )
            .into_any_element()
    }
}

impl Render for PodsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.pod(cx) {
            Some(pod) => self.panel(&pod, cx),
            None => self.list.read(cx).hint(cx),
        }
    }
}
