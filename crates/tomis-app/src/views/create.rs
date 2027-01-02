//! The form for a new container.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AsyncApp, Context, Div, Entity, Focusable as _, Render, SharedString, Task,
    WeakEntity, Window, div, px,
};
use tomis_engine::client::Created;
use tomis_engine::create::{Draft, Field, MountDraft, NewContainer, PortDraft, Restart};
use tomis_engine::{Engine, EngineKind};

use super::choice::Choice;
use crate::runtime;
use crate::stores::{EngineStore, Notice};

/// Opens the form, with the image filled in if there's one to start from.
pub fn open(store: &Entity<EngineStore>, image: Option<&str>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| CreateForm::new(store.clone(), image, window, cx));
    let first = form.read(cx).image.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let (ok, cancel) = (form.clone(), form.clone());
        dialog
            .title("New container")
            .w(px(680.))
            // A click beside it would lose everything typed so far.
            .overlay_closable(false)
            .on_ok(move |_, window, cx| {
                ok.update(cx, |form, cx| form.submit(window, cx));
                false
            })
            .on_cancel(move |_, _, cx| cancel.update(cx, |form, cx| form.cancel(cx)))
            .footer(footer(&form, cx))
            .child(form.clone())
    });
    // The dialog takes the focus when it opens; typing should work at once.
    window.defer(cx, move |window, cx| {
        first.focus_handle(cx).focus(window, cx);
    });
}

type Choices<T> = Entity<SelectState<Vec<Choice<T>>>>;

struct PortRow {
    id: usize,
    host: Entity<InputState>,
    container: Entity<InputState>,
    udp: bool,
}

struct VariableRow {
    id: usize,
    name: Entity<InputState>,
    value: Entity<InputState>,
}

struct MountRow {
    id: usize,
    source: Entity<InputState>,
    target: Entity<InputState>,
    read_only: bool,
}

/// What it's doing. Tasks stop when they're dropped.
enum Stage {
    Editing,
    /// Getting the image if it isn't here.
    Preparing {
        /// The store's download, once it's under way.
        pull: Option<usize>,
    },
    Creating,
}

struct CreateForm {
    store: Entity<EngineStore>,
    image: Entity<InputState>,
    name: Entity<InputState>,
    command: Entity<InputState>,
    ports: Vec<PortRow>,
    variables: Vec<VariableRow>,
    mounts: Vec<MountRow>,
    /// Tells rows apart when others are removed.
    rows_added: usize,
    network: Choices<Option<String>>,
    restart: Choices<Restart>,
    memory: Entity<InputState>,
    cpus: Entity<InputState>,
    start: bool,
    /// Mistakes are shown once the user believes to be done.
    attempted: bool,
    stage: Stage,
    error: Option<SharedString>,
    work: Task<()>,
}

impl Drop for CreateForm {
    fn drop(&mut self) {
        // It goes on when the window is closed. Cancelling has stopped it before.
        std::mem::replace(&mut self.work, Task::ready(())).detach();
    }
}

impl CreateForm {
    fn new(
        store: Entity<EngineStore>,
        image: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut networks = vec![Choice {
            title: "The engine's default".into(),
            value: None,
        }];
        let named = store.read(cx).networks().iter();
        let named = named.filter(|network| !network.is_built_in());
        let mut names: Vec<_> = named.map(|network| network.name.clone()).collect();
        names.sort();
        networks.extend(names.into_iter().map(|name| Choice {
            title: name.clone().into(),
            value: Some(name),
        }));
        networks.extend([("This computer's own", "host"), ("None", "none")].map(
            |(title, name)| Choice {
                title: title.into(),
                value: Some(name.to_owned()),
            },
        ));
        let restarts = Restart::ALL.map(|restart| Choice {
            title: restart.label().into(),
            value: restart,
        });
        // It has the progress of the download.
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let form = Self {
            image: input("docker.io/library/nginx:latest", window, cx),
            name: input("Picked by the engine", window, cx),
            command: input("The image's own", window, cx),
            ports: Vec::new(),
            variables: Vec::new(),
            mounts: Vec::new(),
            rows_added: 0,
            network: choices(networks, window, cx),
            restart: choices(restarts.into(), window, cx),
            memory: input("No limit, or 512m, 2g…", window, cx),
            cpus: input("No limit, or 2, 0.5…", window, cx),
            start: true,
            attempted: false,
            stage: Stage::Editing,
            error: None,
            work: Task::ready(()),
            store,
        };
        if let Some(image) = image {
            let image = image.to_owned();
            form.image
                .update(cx, |input, cx| input.set_value(image, window, cx));
        }
        form
    }

    fn draft(&self, cx: &App) -> Draft {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let network = self.network.read(cx).selected_value();
        let restart = self.restart.read(cx).selected_value();
        Draft {
            image: text(&self.image),
            name: text(&self.name),
            command: text(&self.command),
            ports: self
                .ports
                .iter()
                .map(|row| PortDraft {
                    host: text(&row.host),
                    container: text(&row.container),
                    udp: row.udp,
                })
                .collect(),
            variables: self
                .variables
                .iter()
                .map(|row| (text(&row.name), text(&row.value)))
                .collect(),
            mounts: self
                .mounts
                .iter()
                .map(|row| MountDraft {
                    source: text(&row.source),
                    target: text(&row.target),
                    read_only: row.read_only,
                })
                .collect(),
            network: network.cloned().flatten(),
            restart: restart.copied().unwrap_or_default(),
            memory: text(&self.memory),
            cpus: text(&self.cpus),
        }
    }

    fn is_busy(&self) -> bool {
        !matches!(self.stage, Stage::Editing)
    }

    fn next_row(&mut self) -> usize {
        self.rows_added += 1;
        self.rows_added
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.attempted = true;
        self.error = None;
        cx.notify();
        let Ok(container) = self.draft(cx).check() else {
            return;
        };
        let Some(engine) = self.store.read(cx).engine().cloned() else {
            self.error = Some("The engine isn't answering right now.".into());
            return;
        };
        let start = self.start;
        let store = self.store.clone();
        self.stage = Stage::Preparing { pull: None };
        self.work = cx.spawn_in(window, async move |this, cx| {
            let result = Self::create(&this, &store, engine, container, start, cx).await;
            let is_created = matches!(result, Ok(Some(_)));
            let error = result.as_ref().err().map(|error| error.to_string().into());
            let updated = this.update_in(cx, |this, window, cx| {
                this.stage = Stage::Editing;
                if is_created {
                    window.close_dialog(cx);
                }
                this.error = error;
                cx.notify();
            });
            store.update(cx, |store, cx| match result {
                Ok(Some(created)) => store.report_created(created, updated.is_ok(), cx),
                // The form would have shown it, but the window was closed.
                Err(error) if updated.is_err() => cx.emit(Notice::Failed {
                    title: "Couldn't create the container".into(),
                    message: error.to_string().into(),
                }),
                Ok(None) | Err(_) => {}
            });
        });
    }

    /// Stops a download. Returns whether the form can close: a container that's
    /// being created is seen through, so it's either there or not.
    fn cancel(&mut self, cx: &mut Context<Self>) -> bool {
        match self.stage {
            Stage::Creating => return false,
            Stage::Preparing { pull: Some(id) } => {
                self.store.update(cx, |store, cx| store.end_pull(id, cx));
            }
            Stage::Preparing { pull: None } | Stage::Editing => {}
        }
        self.work = Task::ready(());
        self.stage = Stage::Editing;
        true
    }

    /// Returns `None` if the user stops the download of the image.
    async fn create(
        this: &WeakEntity<Self>,
        store: &Entity<EngineStore>,
        engine: Engine,
        container: NewContainer,
        start: bool,
        cx: &mut AsyncApp,
    ) -> tomis_engine::Result<Option<Created>> {
        let (asked, image) = (engine.clone(), container.image().to_owned());
        let looking = cx.update(|cx| {
            runtime::spawn(cx, {
                let image = image.clone();
                async move { asked.has_image(&image).await }
            })
        });
        if !looking.await? {
            // The store's, so that it can still be seen and stopped when the
            // window is closed and opened again.
            let (pull, pulled) = store.update(cx, |store, cx| store.pull_for(&engine, &image, cx));
            this.update(cx, |this, cx| {
                this.stage = Stage::Preparing { pull: Some(pull) };
                cx.notify();
            })
            .ok();
            let Ok(result) = pulled.await else {
                return Ok(None);
            };
            result?;
        }
        this.update(cx, |this, cx| {
            this.stage = Stage::Creating;
            cx.notify();
        })
        .ok();
        let creating = async move { engine.create(&container, start).await };
        cx.update(|cx| runtime::spawn(cx, creating)).await.map(Some)
    }

    fn add_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = PortRow {
            id: self.next_row(),
            host: input("Any free port", window, cx),
            container: input("80", window, cx),
            udp: false,
        };
        row.host.focus_handle(cx).focus(window, cx);
        self.ports.push(row);
        cx.notify();
    }

    fn add_variable(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = VariableRow {
            id: self.next_row(),
            name: input("Name", window, cx),
            value: input("Value", window, cx),
        };
        row.name.focus_handle(cx).focus(window, cx);
        self.variables.push(row);
        cx.notify();
    }

    fn add_mount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = MountRow {
            id: self.next_row(),
            source: input("Folder or volume", window, cx),
            target: input("/data", window, cx),
            read_only: false,
        };
        row.source.focus_handle(cx).focus(window, cx);
        self.mounts.push(row);
        cx.notify();
    }

    /// A field with its label, and what's wrong with it.
    fn field(
        &self,
        label: &'static str,
        id: &'static str,
        state: &Entity<InputState>,
        problem: Option<&'static str>,
        cx: &App,
    ) -> Div {
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(caption(label, cx))
            .child(
                Input::new(state)
                    .id(id)
                    .aria_label(label)
                    .small()
                    .disabled(self.is_busy()),
            )
            .children(problem.map(|problem| mistake(problem, cx)))
    }

    /// A list the user can add rows to.
    fn rows(
        &self,
        label: &'static str,
        add: (&'static str, &'static str),
        rows: Vec<AnyElement>,
        on_add: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Div {
        let (id, add) = add;
        v_flex()
            .gap_2()
            .child(
                h_flex().justify_between().child(caption(label, cx)).child(
                    Button::new(id)
                        .label(add)
                        .icon(IconName::Plus)
                        .ghost()
                        .xsmall()
                        .disabled(self.is_busy())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            on_add(this, window, cx);
                        })),
                ),
            )
            .children(rows)
    }

    fn cell(&self, label: &'static str, id: usize, state: &Entity<InputState>) -> Div {
        div().flex_1().min_w_0().child(
            Input::new(state)
                .id((label, id))
                .aria_label(label)
                .small()
                .disabled(self.is_busy()),
        )
    }

    fn remove_button(&self, id: usize, cx: &Context<Self>, remove: fn(&mut Self, usize)) -> Button {
        Button::new(("remove-row", id))
            .icon(IconName::X)
            .accessibility_label("Remove this row")
            .ghost()
            .small()
            .disabled(self.is_busy())
            .on_click(cx.listener(move |this, _, _, cx| {
                remove(this, id);
                cx.notify();
            }))
    }

    fn port_rows(&self, problems: &Problems, cx: &Context<Self>) -> Vec<AnyElement> {
        let rows = self.ports.iter().enumerate().map(|(index, row)| {
            let id = row.id;
            let line = h_flex()
                .gap_2()
                .child(self.cell("Port on this computer", id, &row.host))
                .child("→")
                .child(self.cell("Port in the container", id, &row.container))
                .child(
                    Checkbox::new(("udp", id))
                        .label("UDP")
                        .small()
                        .checked(row.udp)
                        .disabled(self.is_busy())
                        .on_change(cx.listener(move |this, checked, _, cx| {
                            this.ports[index].udp = *checked;
                            cx.notify();
                        })),
                )
                .child(self.remove_button(id, cx, |this, id| {
                    this.ports.retain(|row| row.id != id);
                }));
            let fields = [Field::HostPort(index), Field::ContainerPort(index)];
            with_mistakes(line, &fields, problems, cx)
        });
        rows.collect()
    }

    fn variable_rows(&self, problems: &Problems, cx: &Context<Self>) -> Vec<AnyElement> {
        let rows = self.variables.iter().enumerate().map(|(index, row)| {
            let id = row.id;
            let line = h_flex()
                .gap_2()
                .child(self.cell("Variable", id, &row.name))
                .child("=")
                .child(self.cell("Its value", id, &row.value))
                .child(self.remove_button(id, cx, |this, id| {
                    this.variables.retain(|row| row.id != id);
                }));
            with_mistakes(line, &[Field::Variable(index)], problems, cx)
        });
        rows.collect()
    }

    fn mount_rows(&self, problems: &Problems, cx: &Context<Self>) -> Vec<AnyElement> {
        let rows = self.mounts.iter().enumerate().map(|(index, row)| {
            let id = row.id;
            let line = h_flex()
                .gap_2()
                .child(self.cell("Folder or volume", id, &row.source))
                .child("→")
                .child(self.cell("Path in the container", id, &row.target))
                .child(
                    Checkbox::new(("read-only", id))
                        .label("Read-only")
                        .small()
                        .checked(row.read_only)
                        .disabled(self.is_busy())
                        .on_change(cx.listener(move |this, checked, _, cx| {
                            this.mounts[index].read_only = *checked;
                            cx.notify();
                        })),
                )
                .child(self.remove_button(id, cx, |this, id| {
                    this.mounts.retain(|row| row.id != id);
                }));
            let fields = [Field::Source(index), Field::Target(index)];
            with_mistakes(line, &fields, problems, cx)
        });
        rows.collect()
    }

    fn choice<T: Clone + PartialEq + 'static>(
        &self,
        label: &'static str,
        id: &'static str,
        choices: &Choices<T>,
        cx: &App,
    ) -> Div {
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(caption(label, cx))
            .child(
                Select::new(choices)
                    .id(id)
                    .accessibility_label(label)
                    .small()
                    .disabled(self.is_busy()),
            )
    }

    /// The same as a command, once there are no mistakes.
    fn command_line(&self, container: Option<&NewContainer>, cx: &App) -> Div {
        let engine = self.store.read(cx).current();
        let kind = engine.map_or(EngineKind::Docker, |engine| engine.info().kind);
        let line = container.map(|container| container.command_line(kind, self.start));
        v_flex().gap_1().child(caption("As a command", cx)).child(
            h_flex()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .child(match &line {
                    Some(line) => div()
                        .flex_1()
                        .min_w_0()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .child(line.clone()),
                    None => div()
                        .flex_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Appears here once the form is filled in."),
                })
                .children(line.map(|line| {
                    Clipboard::new("copy-create-command")
                        .accessibility_label("Copy the command")
                        .value(line)
                })),
        )
    }
}

type Problems = Vec<(Field, &'static str)>;

impl Render for CreateForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let checked = self.draft(cx).check();
        let container = checked.as_ref().ok();
        let problems = match &checked {
            Err(problems) if self.attempted => problems.clone(),
            _ => Vec::new(),
        };
        let problem = |field| find(&problems, field);
        let pair = || h_flex().items_start().gap_4();
        v_flex()
            .gap_4()
            .text_sm()
            .child(
                pair()
                    .child(self.field("Image", "new-image", &self.image, problem(Field::Image), cx))
                    .child(self.field("Name", "new-name", &self.name, problem(Field::Name), cx)),
            )
            .child(self.field(
                "Command",
                "new-command",
                &self.command,
                problem(Field::Command),
                cx,
            ))
            .child(self.rows(
                "Ports",
                ("add-port", "Add a port"),
                self.port_rows(&problems, cx),
                Self::add_port,
                cx,
            ))
            .child(self.rows(
                "Environment variables",
                ("add-variable", "Add a variable"),
                self.variable_rows(&problems, cx),
                Self::add_variable,
                cx,
            ))
            .child(self.rows(
                "Folders and volumes",
                ("add-mount", "Add a folder or volume"),
                self.mount_rows(&problems, cx),
                Self::add_mount,
                cx,
            ))
            .child(
                pair()
                    .child(self.choice("Network", "new-network", &self.network, cx))
                    .child(self.choice("Restart it", "new-restart", &self.restart, cx)),
            )
            .child(
                pair()
                    .child(self.field(
                        "Memory limit",
                        "new-memory",
                        &self.memory,
                        problem(Field::Memory),
                        cx,
                    ))
                    .child(self.field(
                        "CPU limit",
                        "new-cpus",
                        &self.cpus,
                        problem(Field::Cpus),
                        cx,
                    )),
            )
            .child(
                Checkbox::new("start-now")
                    .label("Start it right away")
                    .checked(self.start)
                    .disabled(self.is_busy())
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.start = *checked;
                        cx.notify();
                    })),
            )
            .child(self.command_line(container, cx))
    }
}

/// Always in view, unlike the form above it.
fn footer(form: &Entity<CreateForm>, cx: &App) -> impl IntoElement + use<> {
    let this = form.read(cx);
    let status = match &this.stage {
        Stage::Editing => {
            let unfinished = this.attempted && this.draft(cx).check().is_err();
            let error = this.error.clone();
            let error = error.or(unfinished.then(|| "Something above needs correcting.".into()));
            error.map(|error| {
                div()
                    .text_color(cx.theme().danger)
                    .child(error)
                    .into_any_element()
            })
        }
        Stage::Preparing { pull } => {
            let mut pulls = this.store.read(cx).pulls().iter();
            let pull = pulls
                .find(|known| Some(known.id) == *pull)
                .filter(|pull| !pull.progress.layers.is_empty());
            Some(match pull {
                None => "Looking for the image…".into_any_element(),
                Some(pull) => v_flex()
                    .gap_2()
                    .child(format!(
                        "Downloading the image: {} of {} layers",
                        pull.progress.layers_done(),
                        pull.progress.layers.len()
                    ))
                    .child(Progress::new("new-image-pull").value(pull.progress.fraction() * 100.))
                    .into_any_element(),
            })
        }
        Stage::Creating => Some("Creating the container…".into_any_element()),
    };
    let (submit, cancel, busy) = (form.clone(), form.clone(), this.is_busy());
    v_flex()
        .gap_3()
        .children(status.map(|status| div().text_sm().child(status)))
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("cancel-create")
                        .label("Cancel")
                        .disabled(matches!(this.stage, Stage::Creating))
                        .on_click(move |_, window, cx| {
                            if cancel.update(cx, |form, cx| form.cancel(cx)) {
                                window.close_dialog(cx);
                            }
                        }),
                )
                .child(
                    Button::new("create")
                        .label(if this.start { "Run" } else { "Create" })
                        .primary()
                        .loading(busy)
                        .on_click(move |_, window, cx| {
                            submit.update(cx, |form, cx| form.submit(window, cx));
                        }),
                ),
        )
}

/// An input whose changes update the form around it.
fn input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<CreateForm>,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe(&input, |_, _, event, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    input
}

/// Starts with the first one picked.
fn choices<T: Clone + PartialEq + 'static>(
    all: Vec<Choice<T>>,
    window: &mut Window,
    cx: &mut Context<CreateForm>,
) -> Choices<T> {
    let choices = cx.new(|cx| SelectState::new(all, Some(IndexPath::default()), window, cx));
    cx.subscribe(&choices, |_, _, _: &SelectEvent<_>, cx| cx.notify())
        .detach();
    choices
}

fn caption(text: &'static str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn mistake(text: &'static str, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().danger).child(text)
}

fn find(problems: &Problems, wanted: Field) -> Option<&'static str> {
    let mut problems = problems.iter();
    problems
        .find(|(field, _)| *field == wanted)
        .map(|(_, problem)| *problem)
}

fn with_mistakes(line: Div, fields: &[Field], problems: &Problems, cx: &App) -> AnyElement {
    let problems = fields.iter().filter_map(|field| find(problems, *field));
    v_flex()
        .gap_1()
        .child(line)
        .children(problems.map(|problem| mistake(problem, cx)))
        .into_any_element()
}
