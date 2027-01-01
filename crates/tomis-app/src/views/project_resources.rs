//! The volumes, networks and images of a project.

use std::collections::BTreeSet;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, SharedString, TestSupportExt as _, div, px};
use tomis_engine::Target;
use tomis_engine::compose::{Configuration, Project};
use tomis_engine::model::Container;
use tomis_engine::resources::name_parts;

use super::facts;
use super::list::Name;
use super::resources::{uses_image, uses_network, uses_volume};
use crate::format;
use crate::stores::{EngineStore, Place, key};

struct Row {
    /// `None` if the engine doesn't have it.
    target: Option<Target>,
    name: Name,
    note: String,
    /// The services that use it.
    services: BTreeSet<String>,
}

fn service(container: &Container) -> String {
    let compose = container.compose.as_ref();
    compose.map_or_else(String::new, |compose| compose.service.clone())
}

/// What belongs to the project, and what its containers use besides.
fn rows<T>(
    project: &Project,
    things: &[T],
    uses: impl Fn(&Container, &T) -> bool,
    owner: impl Fn(&T) -> Option<&String>,
    describe: impl Fn(&T) -> (Target, String, String),
) -> Vec<Row> {
    let rows = things.iter().filter_map(|thing| {
        let users = project.containers.iter();
        let users = users.filter(|container| uses(container, thing));
        let services: BTreeSet<_> = users.map(service).collect();
        if services.is_empty() && owner(thing) != Some(&project.name) {
            return None;
        }
        let (target, name, note) = describe(thing);
        Some(Row {
            target: Some(target),
            name: Name::plain(name),
            note,
            services,
        })
    });
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by_key(|row| row.name.text());
    rows
}

fn images(project: &Project, configuration: &Configuration, store: &EngineStore) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut add = |target: Option<Target>, name: Name, note: String, service: String| match rows
        .iter_mut()
        .find(|row| row.name == name)
    {
        Some(row) => {
            row.services.insert(service);
        }
        None => rows.push(Row {
            target,
            name,
            note,
            services: [service].into(),
        }),
    };
    for container in &project.containers {
        // One image can have several names.
        let images = store.images().iter();
        let images: Vec<_> = images
            .filter(|image| uses_image(container, image))
            .collect();
        let named = images
            .iter()
            .find(|image| image.tag.as_ref() == Some(&container.image));
        match named.or(images.first()) {
            Some(image) => add(
                Some(image.target()),
                image.name_parts().into(),
                format::size(image.size),
                service(container),
            ),
            None => add(
                None,
                name_parts(&container.image).into(),
                String::new(),
                service(container),
            ),
        }
    }
    let is_created = |name: &str| project.containers.iter().any(|one| service(one) == name);
    for service in &configuration.services {
        if let Some(image) = &service.image
            && !is_created(&service.name)
        {
            add(
                None,
                name_parts(image).into(),
                String::new(),
                service.name.clone(),
            );
        }
    }
    rows.sort_by_key(|row| row.name.text());
    rows
}

pub fn view(
    project: &Project,
    configuration: &Configuration,
    store: &Entity<EngineStore>,
    cx: &App,
) -> AnyElement {
    let state = store.read(cx);
    let volumes = rows(
        project,
        state.volumes(),
        uses_volume,
        |volume| volume.compose_project.as_ref(),
        |volume| (volume.target(), volume.name.clone(), volume.driver.clone()),
    );
    let networks = rows(
        project,
        state.networks(),
        uses_network,
        |network| network.compose_project.as_ref(),
        |network| {
            let subnets = network.subnets.join(", ");
            (network.target(), network.name.clone(), subnets)
        },
    );
    let images = images(project, configuration, state);
    let sections = [
        ("Volumes", volumes),
        ("Networks", networks),
        ("Images", images),
    ];
    if sections.iter().all(|(_, rows)| rows.is_empty()) {
        return facts::notice("It has no volumes, networks or images yet.", cx);
    }
    let sections = sections.into_iter().filter(|(_, rows)| !rows.is_empty());
    let sections = sections.map(|(title, rows)| {
        v_flex()
            .pb_3()
            .child(div().px_4().py_1().font_semibold().child(title))
            .children(rows.into_iter().map(|thing| row(thing, store, cx)))
    });
    v_flex()
        .id("project-resources")
        .size_full()
        .py_2()
        .text_sm()
        .overflow_y_scrollbar()
        .children(sections)
        .into_any_element()
}

fn row(row: Row, store: &Entity<EngineStore>, cx: &App) -> impl IntoElement {
    let services: Vec<_> = row.services.iter().map(String::as_str).collect();
    let users = match services.as_slice() {
        [] => "Not in use".to_owned(),
        services => services.join(", "),
    };
    let name = row.name.text();
    let id = row.target.as_ref().map_or_else(|| name.clone(), key);
    let muted = cx.theme().muted_foreground;
    h_flex()
        .id(SharedString::from(format!("resource-{id}")))
        .test_support()
        .aria_label(name)
        .px_4()
        .py_1()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(row.name.render(cx)),
        )
        .child(
            div()
                .flex_none()
                .w(px(130.))
                .truncate()
                .text_color(muted)
                .child(row.note),
        )
        .child(
            div()
                .flex_none()
                .w(px(180.))
                .truncate()
                .text_color(muted)
                .child(users),
        )
        .when_some(row.target, |row, target| {
            let store = store.clone();
            row.cursor_pointer()
                .hover(|row| row.bg(cx.theme().muted))
                .on_click(move |_, _, cx| {
                    let place = Place::Thing(target.clone());
                    store.update(cx, |store, cx| store.show(place, cx));
                })
        })
}
