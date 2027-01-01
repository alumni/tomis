//! Podman machines: the list, and the details of the selected one.

use std::cmp::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Focusable as _, Render, SharedString, Subscription,
    WeakEntity, Window, div, px,
};
use tomis_engine::machine::{Machine, MachineAction, MachineDraft, MachineField, MachineState};

use super::actions::{self, Action};
use super::facts::Facts as _;
use super::list::{List, Row, Selected, tool};
use super::output::OutputView;
use super::projects::close_button;
use super::{facts, group};
use crate::format;
use crate::stores::{EngineStore, machine_key};

const DEFAULT_NAME: &str = "podman-machine-default";

impl Row for Machine {
    const ONE: &'static str = "machine";
    const TITLE: &'static str = "Machines";
    const COLUMNS: &'static [&'static str] = &["Name", "State", "CPUs", "Memory", "Disk"];

    fn all(store: &EngineStore) -> Vec<Self> {
        store.machines().unwrap_or_default().to_vec()
    }

    fn is_loaded(store: &EngineStore) -> bool {
        store.machines().is_some()
    }

    fn key(&self) -> String {
        self.name.clone()
    }

    fn text(&self, column: usize) -> SharedString {
        match column {
            0 => self.name.clone().into(),
            1 => self.state.label().into(),
            2 => self.cpus.to_string().into(),
            3 => format::gibibytes(self.memory).into(),
            _ => format::gibibytes(self.disk).into(),
        }
    }

    fn summary(&self) -> Vec<SharedString> {
        let cpus = match self.cpus {
            1 => "1 CPU".to_owned(),
            cpus => format!("{cpus} CPUs"),
        };
        vec![self.text(1), cpus.into(), self.text(3)]
    }

    fn compare(&self, other: &Self, column: usize) -> Ordering {
        match column {
            0 => Ordering::Equal,
            1 => self.state.cmp(&other.state),
            2 => self.cpus.cmp(&other.cpus),
            3 => self.memory.cmp(&other.memory),
            _ => self.disk.cmp(&other.disk),
        }
    }

    fn default_order(&self, other: &Self) -> Ordering {
        other.is_default.cmp(&self.is_default)
    }

    fn menu(&self, menu: PopupMenu, store: &Entity<EngineStore>, cx: &App) -> PopupMenu {
        actions::add_to_menu(menu, machine_actions(self, store, cx))
    }
}

fn machine_actions(machine: &Machine, store: &Entity<EngineStore>, cx: &App) -> Vec<Action> {
    let ready = !store.read(cx).is_working(&machine_key(&machine.name));
    let run = |id, label, icon, action: MachineAction| {
        let store = store.clone();
        Action::new(id, label, icon, ready, move |_, cx| {
            store.update(cx, |store, cx| store.run_machine_action(action.clone(), cx));
        })
    };
    let name = machine.name.clone();
    let mut actions = vec![match machine.state {
        MachineState::Stopped => run(
            "machine-start",
            "Start",
            IconName::Play,
            MachineAction::Start(name),
        ),
        MachineState::Running | MachineState::Starting => run(
            "machine-stop",
            "Stop",
            IconName::Square,
            MachineAction::Stop(name),
        ),
    }];
    let (name, store) = (machine.name.clone(), store.clone());
    let remove = Action::new(
        "machine-remove",
        "Delete…",
        IconName::Trash,
        ready,
        move |window, cx| confirm_remove(&name, &store, window, cx),
    );
    actions.push(remove.danger());
    actions
}

fn confirm_remove(name: &str, store: &Entity<EngineStore>, window: &mut Window, cx: &mut App) {
    let (name, store) = (name.to_owned(), store.clone());
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (removed, store) = (name.clone(), store.clone());
        dialog
            .confirm()
            .title(format!("Delete the machine {name}?"))
            .description(
                "Everything on it is deleted for good: all its containers, images, volumes and \
                 networks.",
            )
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                let action = MachineAction::Remove(removed.clone());
                store.update(cx, |store, cx| store.run_machine_action(action, cx));
                true
            })
    });
}

pub struct MachinesView {
    store: Entity<EngineStore>,
    list: Entity<List<Machine>>,
    /// By name. It may still be being created.
    selected: Option<String>,
    /// Whether the selected one was in the list last time.
    is_listed: bool,
    output: Entity<OutputView>,
    _subscriptions: [Subscription; 2],
}

impl MachinesView {
    pub fn new(store: Entity<EngineStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let list = cx.new(|cx| {
            List::new(store.clone(), window, cx).with_tools(move |_, _| {
                let this = this.clone();
                tool("new-machine", IconName::Plus, "New machine…")
                    .on_click(move |_, window, cx| ask_for_machine(&this, window, cx))
                    .into_any_element()
            })
        });
        let subscriptions = [
            cx.observe(&store, |this, _, cx| {
                let is_there = this.selected.as_ref().is_none_or(|name| {
                    this.store.read(cx).job(&machine_key(name)).is_some()
                        || this.machine(cx).is_some()
                });
                if !is_there {
                    this.close(cx);
                }
                let is_listed = this.machine(cx).is_some();
                if is_listed && !this.is_listed {
                    let name = this.selected.clone().unwrap_or_default();
                    this.list.update(cx, |list, cx| list.select(&name, cx));
                }
                this.is_listed = is_listed;
                cx.notify();
            }),
            cx.subscribe(&list, |this, _, Selected(name), cx| {
                this.select(Some(name.clone()), cx);
            }),
        ];
        Self {
            output: cx.new(|cx| OutputView::new(store.clone(), cx)),
            store,
            list,
            selected: None,
            is_listed: false,
            _subscriptions: subscriptions,
        }
    }

    /// What's to choose from, for the sidebar.
    pub fn list(&self) -> Entity<List<Machine>> {
        self.list.clone()
    }

    fn machine(&self, cx: &App) -> Option<Machine> {
        let name = self.selected.as_ref()?;
        let mut machines = self.store.read(cx).machines()?.iter();
        machines.find(|machine| machine.name == *name).cloned()
    }

    fn select(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let key = name.as_deref().map(machine_key);
        self.selected = name;
        self.output.update(cx, |output, cx| output.show(key, cx));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| list.clear_selection(cx));
        self.select(None, cx);
    }

    fn panel(&self, name: &str, cx: &mut Context<Self>) -> AnyElement {
        let machine = self.machine(cx);
        let output = self.store.read(cx).job(&machine_key(name));
        let output = output.filter(|job| job.is_shown);
        let output = output.map(|_| self.output.clone().into_any_element());
        let actions = machine
            .as_ref()
            .map(|machine| machine_actions(machine, &self.store, cx));
        let top = match &machine {
            None => facts::notice("It isn't there yet, or not any more.", cx),
            Some(machine) => {
                let list = DescriptionList::horizontal()
                    .fact("CPUs", machine.cpus.to_string(), 1)
                    .fact("Memory", format::gibibytes(machine.memory), 1)
                    .fact("Disk", format::gibibytes(machine.disk), 1)
                    .fact("Runs on", facts::or_dash(&machine.provider), 1);
                facts::page(list, Vec::new(), None, cx)
            }
        };
        let state = machine.as_ref().map(|machine| match machine.is_default {
            true => format!("{}, the default", machine.state.label()),
            false => machine.state.label().to_owned(),
        });
        let close = close_button().on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(group::header(
                name.to_owned(),
                state.unwrap_or_default(),
                actions.unwrap_or_default(),
                None,
                close,
                cx,
            ))
            .child(
                group::body(top, output)
                    .border_t_1()
                    .border_color(cx.theme().border),
            )
            .into_any_element()
    }
}

impl Render for MachinesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.selected.clone() {
            Some(name) => self.panel(&name, cx),
            None => self.list.read(cx).hint(cx),
        }
    }
}

/// The form for a new machine.
struct MachineForm {
    fields: [(MachineField, &'static str, &'static str, Entity<InputState>); 4],
    with_root: bool,
    attempted: bool,
}

impl MachineForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = [
            (MachineField::Name, "Name", "machine-name", DEFAULT_NAME),
            (MachineField::Cpus, "CPUs", "machine-cpus", "Podman decides"),
            (
                MachineField::Memory,
                "Memory",
                "machine-memory",
                "Podman decides, or 4g…",
            ),
            (
                MachineField::Disk,
                "Disk",
                "machine-disk",
                "Podman decides, or 100g…",
            ),
        ];
        Self {
            fields: fields.map(|(field, label, id, placeholder)| {
                let input = cx.new(|cx| {
                    let input = InputState::new(window, cx).placeholder(placeholder);
                    if field == MachineField::Name {
                        input.default_value(DEFAULT_NAME)
                    } else {
                        input
                    }
                });
                cx.subscribe(&input, |_, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
                (field, label, id, input)
            }),
            with_root: false,
            attempted: false,
        }
    }

    fn draft(&self, cx: &App) -> MachineDraft {
        let [name, cpus, memory, disk] = &self.fields;
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        MachineDraft {
            name: text(&name.3),
            cpus: text(&cpus.3),
            memory: text(&memory.3),
            disk: text(&disk.3),
            with_root: self.with_root,
        }
    }
}

impl Render for MachineForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problems = match self.draft(cx).check() {
            Err(problems) if self.attempted => problems,
            _ => Vec::new(),
        };
        v_flex()
            .gap_3()
            .text_sm()
            .child("Podman downloads the machine's system first, which can take a while.")
            .children(self.fields.iter().map(|(field, label, id, input)| {
                let problem = problems.iter().find(|(wrong, _)| wrong == field);
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().flex_none().w(px(80.)).child(*label))
                            .child(
                                div()
                                    .flex_1()
                                    .child(Input::new(input).id(*id).aria_label(*label).small()),
                            ),
                    )
                    .children(problem.map(|(_, problem)| {
                        div()
                            .pl(px(92.))
                            .text_xs()
                            .text_color(cx.theme().danger)
                            .child(*problem)
                    }))
            }))
            .child(
                Checkbox::new("machine-root")
                    .label("Let containers use the machine's administrator rights")
                    .checked(self.with_root)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.with_root = *checked;
                        cx.notify();
                    })),
            )
    }
}

fn ask_for_machine(view: &WeakEntity<MachinesView>, window: &mut Window, cx: &mut App) {
    let view = view.clone();
    let form = cx.new(|cx| MachineForm::new(window, cx));
    let first = form.read(cx).fields[0].3.clone();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (view, filled) = (view.clone(), form.clone());
        dialog
            .confirm()
            .title("New machine")
            .description(form.clone())
            .ok_text("Create")
            .on_ok(move |_, _, cx| {
                let checked = filled.update(cx, |form, cx| {
                    form.attempted = true;
                    cx.notify();
                    form.draft(cx).check()
                });
                let Ok(machine) = checked else {
                    return false;
                };
                view.update(cx, |view, cx| {
                    let action = MachineAction::Create(machine);
                    let name = action.machine().to_owned();
                    view.store
                        .update(cx, |store, cx| store.run_machine_action(action, cx));
                    view.select(Some(name), cx);
                })
                .ok();
                true
            })
    });
    // The dialog takes the focus when it opens; typing should work at once.
    window.defer(cx, move |window, cx| {
        first.focus_handle(cx).focus(window, cx);
    });
}
