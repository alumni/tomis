//! What can be done with a Compose project and its services.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{StyledExt as _, WindowExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, SharedString, Window, div};
use tomis_engine::ContainerAction;
use tomis_engine::compose::{ComposeAction, Configuration, Project, UpOptions};
use tomis_engine::model::Container;

use super::actions::Action;
use super::container_actions;
use crate::stores::{ContainerTab, EngineStore, Place, project_key};

pub fn project_actions(project: &Project, store: &Entity<EngineStore>, cx: &App) -> Vec<Action> {
    let state = store.read(cx);
    let ready = state.engine().is_some() && !state.is_working(&project_key(project));
    let has_tool = ready && state.project_problem(project).is_none();
    let compose = |id, label, icon, action: ComposeAction| {
        let (project, store) = (project.clone(), store.clone());
        Action::new(id, label, icon, has_tool, move |_, cx| {
            store.update(cx, |store, cx| {
                store.run_compose(&project, action.clone(), cx);
            });
        })
    };
    let mut actions = vec![
        compose(
            "project-up",
            "Up: create and start",
            IconName::ArrowUp,
            ComposeAction::Up(UpOptions::default()),
        )
        .with_text("Up"),
        compose(
            "project-pull",
            "Pull its images",
            IconName::Download,
            ComposeAction::Pull,
        ),
    ];
    for (id, action) in [
        ("project-start", ContainerAction::Start),
        ("project-stop", ContainerAction::Stop),
        ("project-restart", ContainerAction::Restart),
    ] {
        let mut containers = project.containers.iter();
        if containers.any(|container| action.applies_to(container.state)) {
            let (project, store) = (project.clone(), store.clone());
            let icon = container_actions::icon(action);
            actions.push(Action::new(
                id,
                action.label(),
                icon,
                ready,
                move |_, cx| {
                    store.update(cx, |store, cx| {
                        store.run_on_all(&project.containers, action, cx);
                    });
                },
            ));
        }
    }
    let (down, downer) = (project.clone(), store.clone());
    actions.push(
        Action::new(
            "project-down",
            "Down…",
            IconName::ArrowDown,
            has_tool,
            move |window, cx| confirm_down(&down, &downer, window, cx),
        )
        .danger()
        .with_text("Down…"),
    );
    if project.containers.is_empty() {
        let (project, store) = (project.clone(), store.clone());
        let forget = Action::new(
            "project-forget",
            "Take it off this list",
            IconName::ListX,
            ready,
            move |_, cx| store.update(cx, |store, cx| store.forget_project(&project, cx)),
        );
        actions.push(forget);
    }
    actions
}

/// What can be done with one service from the project's files.
pub fn service_actions(
    project: &Project,
    service: &str,
    store: &Entity<EngineStore>,
    cx: &App,
) -> Vec<Action> {
    let state = store.read(cx);
    let enabled = state.engine().is_some()
        && !state.is_working(&project_key(project))
        && state.project_problem(project).is_none();
    let compose = |id, label, icon, action: ComposeAction| {
        let (project, store) = (project.clone(), store.clone());
        Action::new(id, label, icon, enabled, move |_, cx| {
            store.update(cx, |store, cx| {
                store.run_compose(&project, action.clone(), cx);
            });
        })
    };
    vec![
        compose(
            "service-up",
            "Up: create and start it, and what it depends on",
            IconName::ArrowUp,
            ComposeAction::UpService(service.to_owned()),
        )
        .with_text("Up"),
        compose(
            "service-pull",
            "Pull its image",
            IconName::Download,
            ComposeAction::PullService(service.to_owned()),
        ),
    ]
}

/// What can be done with one container of a project.
pub fn member_actions(
    project: &Project,
    container: &Container,
    store: &Entity<EngineStore>,
    cx: &App,
) -> Vec<Action> {
    let state = store.read(cx);
    let ready = state.is_ready(&container.id) && !state.is_working(&project_key(project));
    let actions = [
        ("service-start", ContainerAction::Start),
        ("service-resume", ContainerAction::Resume),
        ("service-stop", ContainerAction::Stop),
        ("service-restart", ContainerAction::Restart),
    ];
    let actions = actions.into_iter();
    let actions = actions.filter(|(_, action)| action.applies_to(container.state));
    let actions = actions.map(|(id, action)| {
        let (container, store) = (container.clone(), store.clone());
        let icon = container_actions::icon(action);
        Action::new(id, action.label(), icon, ready, move |window, cx| {
            container_actions::run(action, &container, &store, window, cx);
        })
    });
    let show = |id, label, icon, enabled, tab| {
        let (container, store) = (container.id.clone(), store.clone());
        Action::new(id, label, icon, enabled, move |_, cx| {
            let place = Place::Container {
                id: container.clone(),
                tab: Some(tab),
            };
            store.update(cx, |store, cx| store.show(place, cx));
        })
    };
    let links = [
        show(
            "service-logs",
            "Show its logs",
            IconName::ScrollText,
            true,
            ContainerTab::Logs,
        ),
        show(
            "service-terminal",
            "Open a terminal in it",
            IconName::SquareTerminal,
            container.state.is_running(),
            ContainerTab::Terminal,
        ),
    ];
    actions.chain(links).collect()
}

/// What's done less often. It looks for the project's files, so it's only meant
/// for a menu that opens.
pub fn more_actions(project: &Project, store: &Entity<EngineStore>, cx: &App) -> Vec<Action> {
    let state = store.read(cx);
    let can_go_up = state.engine().is_some()
        && !state.is_working(&project_key(project))
        && state.project_problem(project).is_none();
    let (asked, asker) = (project.clone(), store.clone());
    let mut actions = vec![Action::new(
        "project-options",
        "Up with options…",
        IconName::SlidersHorizontal,
        can_go_up,
        move |window, cx| ask_for_options(&asked, &asker, window, cx),
    )];
    let Some(source) = &project.source else {
        return actions;
    };
    let open = |id, label: String, icon, path: &Path| {
        let path = path.to_owned();
        Action::new(id, label, icon, path.exists(), move |_, cx| {
            cx.open_with_system(&path);
        })
    };
    actions.push(open(
        "project-folder",
        "Open its folder".to_owned(),
        IconName::FolderOpen,
        &source.folder,
    ));
    let (folder, store) = (source.folder.clone(), store.clone());
    actions.push(Action::new(
        "project-terminal",
        "Open a terminal in its folder",
        IconName::SquareTerminal,
        folder.is_dir(),
        move |_, cx| store.update(cx, |store, cx| store.open_terminal(folder.clone(), cx)),
    ));
    actions.extend(source.files.iter().map(|file| {
        // The path tells apart files of the same name.
        let name = file.strip_prefix(&source.folder).unwrap_or(file);
        let label = format!("Open {}", name.display());
        open("project-file", label, IconName::FileText, file)
    }));
    actions
}

/// Reads the project's files first, to know what there is to choose.
fn ask_for_options(
    project: &Project,
    store: &Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let reading = store.read(cx).read_configuration(project, cx);
    let (project, store) = (project.clone(), store.clone());
    window
        .spawn(cx, async move |cx| {
            // If that fails, bringing it up will fail too, and say why.
            let configuration = match reading {
                Some(reading) => reading.await.unwrap_or_default(),
                None => Configuration::default(),
            };
            cx.update(|window, cx| {
                open_options(project, &configuration, store, window, cx);
            })
            .ok();
        })
        .detach();
}

/// The profiles whose services all have a container, so they were asked for
/// before.
fn profiles_in_use(project: &Project, configuration: &Configuration) -> UpOptions {
    let is_created = |service: &str| {
        let mut containers = project.containers.iter();
        containers.any(|container| {
            let compose = container.compose.as_ref();
            compose.is_some_and(|compose| compose.service == service)
        })
    };
    let profiles = configuration.profiles().into_iter().filter(|profile| {
        let services = configuration.services.iter();
        let mut services =
            services.filter(|service| service.profiles.iter().any(|name| name == profile));
        services.all(|service| is_created(&service.name))
    });
    UpOptions {
        profiles: profiles.map(str::to_owned).collect(),
        ..UpOptions::default()
    }
}

fn open_options(
    project: Project,
    configuration: &Configuration,
    store: Entity<EngineStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let options = Rc::new(RefCell::new(profiles_in_use(&project, configuration)));
    let profiles: Vec<_> = configuration.profiles().into_iter().collect();
    let profiles: Vec<_> = profiles.into_iter().map(str::to_owned).collect();
    // Without services nothing is known, so nothing can be left over.
    let leftovers: Vec<_> = project
        .containers
        .iter()
        .filter(|container| {
            !configuration.services.is_empty() && configuration.is_leftover(container)
        })
        .cloned()
        .collect();
    let with_leftovers = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let option = |id: &'static str,
                      label: &'static str,
                      is_on: bool,
                      change: fn(&mut UpOptions, bool)| {
            let options = options.clone();
            Checkbox::new(id)
                .label(label)
                .checked(is_on)
                .on_change(move |checked, window, _| {
                    change(&mut options.borrow_mut(), *checked);
                    window.refresh();
                })
        };
        let current = options.borrow().clone();
        let profiles = profiles.iter().map(|profile| {
            let (options, name) = (options.clone(), profile.clone());
            Checkbox::new(SharedString::from(format!("profile-{profile}")))
                .label(profile.clone())
                .checked(current.profiles.contains(profile))
                .on_change(move |checked, window, _| {
                    let profiles = &mut options.borrow_mut().profiles;
                    if *checked {
                        profiles.insert(name.clone());
                    } else {
                        profiles.remove(&name);
                    }
                    window.refresh();
                })
        });
        let profiles: Vec<_> = profiles.collect();
        let names: Vec<_> = leftovers.iter().map(|one| one.name.as_str()).collect();
        let ticked = with_leftovers.clone();
        let (project, store) = (project.clone(), store.clone());
        let (chosen, leftovers, removes) =
            (options.clone(), leftovers.clone(), with_leftovers.clone());
        dialog
            .confirm()
            .title(format!("Bring {} up?", project.name))
            .description(
                v_flex()
                    .gap_3()
                    .child("This creates and starts what's missing or has changed.")
                    .child(option(
                        "up-recreate",
                        "Recreate all containers. Files saved inside them are deleted.",
                        current.recreate,
                        |options, is_on| options.recreate = is_on,
                    ))
                    .child(option(
                        "up-pull",
                        "Get newer images first. Containers may be recreated for that too.",
                        current.pull,
                        |options, is_on| options.pull = is_on,
                    ))
                    .when(!names.is_empty(), |content| {
                        content.child(
                            Checkbox::new("up-leftovers")
                                .label(format!(
                                    "Remove containers of services that aren't in the files any \
                                     more, with the files saved inside them: {}",
                                    names.join(", ")
                                ))
                                .checked(with_leftovers.get())
                                .on_change(move |checked, window, _| {
                                    ticked.set(*checked);
                                    window.refresh();
                                }),
                        )
                    })
                    .when(!profiles.is_empty(), |content| {
                        content.child(
                            v_flex()
                                .gap_2()
                                .child(div().font_medium().child("Profiles to start as well"))
                                .children(profiles),
                        )
                    }),
            )
            .ok_text("Up")
            .on_ok(move |_, _, cx| {
                let leftovers = if removes.get() {
                    leftovers.clone()
                } else {
                    Vec::new()
                };
                let options = chosen.borrow().clone();
                store.update(cx, |store, cx| {
                    store.up_without(leftovers, &project, options, cx);
                });
                true
            })
    });
}

/// Names everything that goes, and leaves the volumes unless told otherwise.
fn confirm_down(project: &Project, store: &Entity<EngineStore>, window: &mut Window, cx: &mut App) {
    let ours = |name: &Option<String>| name.as_ref() == Some(&project.name);
    let state = store.read(cx);
    let networks = state.networks().iter();
    let networks = networks.filter(|network| ours(&network.compose_project));
    let removed: Vec<SharedString> = project
        .containers
        .iter()
        .map(|container| format!("Container {}", container.name).into())
        .chain(networks.map(|network| format!("Network {}", network.name).into()))
        .collect();
    let volumes = state.volumes().iter();
    let volumes = volumes.filter(|volume| ours(&volume.compose_project));
    let volumes: Vec<_> = volumes.map(|volume| volume.name.clone()).collect();
    let (project, store) = (project.clone(), store.clone());
    let with_volumes = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (ticked, chosen) = (with_volumes.clone(), with_volumes.clone());
        let (project, store) = (project.clone(), store.clone());
        dialog
            .confirm()
            .title(format!("Take {} down?", project.name))
            .description(
                v_flex()
                    .gap_3()
                    .child(if removed.is_empty() {
                        "It has no containers or networks now."
                    } else {
                        "This removes what it created. Files saved inside the containers are \
                         deleted too."
                    })
                    .child(v_flex().children(removed.clone()))
                    .when(!volumes.is_empty(), |content| {
                        content.child(
                            Checkbox::new("down-with-volumes")
                                .label(format!(
                                    "Also delete its volumes, with their data: {}",
                                    volumes.join(", ")
                                ))
                                .checked(with_volumes.get())
                                .on_change(move |checked, window, _| {
                                    ticked.set(*checked);
                                    window.refresh();
                                }),
                        )
                    }),
            )
            .ok_text("Take down")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                let action = ComposeAction::Down {
                    with_volumes: chosen.get(),
                };
                store.update(cx, |store, cx| store.run_compose(&project, action, cx));
                true
            })
    });
}
