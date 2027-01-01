//! Images, volumes and networks.

use bollard::models::{ImageInspect, ImageSummary, NetworkInspect};
use serde::Serialize;

use crate::model::{COMPOSE_PROJECT_LABEL, short_id};

/// One name of an image, or an image without a name. An image with several
/// names appears once for each, because each can be removed on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub id: String,
    /// Such as `docker.io/library/alpine:3`.
    pub tag: Option<String>,
    /// Where an image without a tag came from, if that's known.
    pub origin: Option<String>,
    pub created: i64,
    pub size: u64,
}

impl Image {
    pub(crate) fn list(summary: ImageSummary) -> Vec<Self> {
        let origin = summary
            .repo_digests
            .first()
            .and_then(|digest| digest.split_once('@'))
            .map(|(repository, _)| repository.to_owned())
            .filter(|repository| repository != "<none>");
        let image = |tag| Self {
            id: summary.id.clone(),
            tag,
            origin: origin.clone(),
            created: summary.created,
            size: summary.size.try_into().unwrap_or_default(),
        };
        let tags: Vec<_> = summary
            .repo_tags
            .iter()
            .filter(|tag| *tag != "<none>:<none>")
            .cloned()
            .map(|tag| image(Some(tag)))
            .collect();
        if tags.is_empty() {
            vec![image(None)]
        } else {
            tags
        }
    }

    pub fn name(&self) -> String {
        self.name_parts().concat()
    }

    /// The registry, the path and the version, as in [`name_parts`]. The ID
    /// stands for what isn't known.
    pub fn name_parts(&self) -> [String; 3] {
        let id = short_id(&self.id);
        match (&self.tag, &self.origin) {
            (Some(tag), _) => name_parts(tag).map(str::to_owned),
            (None, Some(origin)) => {
                let [registry, path, _] = name_parts(origin);
                [registry.to_owned(), path.to_owned(), format!(" ({id})")]
            }
            (None, None) => [String::new(), id.to_owned(), String::new()],
        }
    }

    pub fn target(&self) -> Target {
        Target::Image(self.tag.clone().unwrap_or_else(|| self.id.clone()))
    }

    /// What it's a version of, such as `docker.io/library/alpine`, if that's
    /// known.
    pub fn repository(&self) -> Option<&str> {
        match &self.tag {
            Some(tag) => Some(split_tag(tag).0),
            None => self.origin.as_deref(),
        }
    }

    /// What tells it from the others in its repository: the part of the tag
    /// after the colon, or the start of the ID.
    pub fn version(&self) -> &str {
        match &self.tag {
            Some(tag) => split_tag(tag).1,
            None => short_id(&self.id),
        }
    }
}

/// The repository and what follows its colon, which is all of it if there's
/// nothing to tell them apart.
fn split_tag(tag: &str) -> (&str, &str) {
    match tag.rsplit_once(':') {
        // A colon before a slash is for the port of the registry.
        Some((repository, version)) if !version.is_empty() && !version.contains('/') => {
            (repository, version)
        }
        _ => (tag, tag),
    }
}

/// The registry a repository is in and its path there. Docker leaves out its
/// own registry.
pub fn split_registry(repository: &str) -> (&str, &str) {
    match repository.split_once('/') {
        Some((registry, path)) if registry == "localhost" || registry.contains(['.', ':']) => {
            (registry, path)
        }
        _ => ("docker.io", repository),
    }
}

/// The name of an image in parts: the registry with its slash, if the name
/// has it, then the path, then the tag or the digest with what sets it apart.
pub fn name_parts(name: &str) -> [&str; 3] {
    // An ID in place of a name has no parts.
    if name.starts_with("sha256:") {
        return ["", name, ""];
    }
    // A name can have a tag and a digest, which is after it.
    let named = name.split_once('@').map_or(name, |(named, _)| named);
    let version = split_tag(named).0.len();
    let repository = &name[..version];
    let registry = repository.len() - split_registry(repository).1.len();
    [
        &name[..registry],
        &name[registry..version],
        &name[version..],
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    /// Where the engine keeps it. On macOS and Windows that's inside a
    /// virtual machine.
    pub path: String,
    pub created: String,
    pub compose_project: Option<String>,
}

impl Volume {
    /// Whether the engine made it up for one container, rather than someone
    /// naming it.
    pub fn is_unnamed(&self) -> bool {
        self.name.len() == 64 && self.name.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    pub fn target(&self) -> Target {
        Target::Volume(self.name.clone())
    }
}

impl From<bollard::models::Volume> for Volume {
    fn from(mut volume: bollard::models::Volume) -> Self {
        Self {
            name: volume.name,
            driver: volume.driver,
            path: volume.mountpoint,
            created: volume.created_at.unwrap_or_default(),
            compose_project: volume.labels.remove(COMPOSE_PROJECT_LABEL),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub subnets: Vec<String>,
    pub compose_project: Option<String>,
}

impl Network {
    /// Whether it comes with the engine and can't be removed.
    pub fn is_built_in(&self) -> bool {
        matches!(
            self.name.as_str(),
            "bridge" | "host" | "none" | "podman" | "ingress" | "docker_gwbridge"
        )
    }

    /// By name: given an id, Podman 6 removes a network that's still in use.
    pub fn target(&self) -> Target {
        Target::Network(self.name.clone())
    }
}

impl From<bollard::models::Network> for Network {
    fn from(network: bollard::models::Network) -> Self {
        Self {
            id: network.id.unwrap_or_default(),
            name: network.name.unwrap_or_default(),
            driver: network.driver.unwrap_or_default(),
            subnets: network
                .ipam
                .and_then(|ipam| ipam.config)
                .into_iter()
                .flatten()
                .filter_map(|config| config.subnet)
                .collect(),
            compose_project: network
                .labels
                .and_then(|mut labels| labels.remove(COMPOSE_PROJECT_LABEL)),
        }
    }
}

/// Something other than a container, by the name the engine knows it under.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Image(String),
    Volume(String),
    Network(String),
}

/// What the engine knows about something, ready to be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub facts: Vec<(&'static str, String)>,
    pub sections: Vec<(&'static str, Vec<(String, String)>)>,
    /// The engine's full answer.
    pub json: String,
}

impl Details {
    fn new(
        answer: &impl Serialize,
        facts: Vec<(&'static str, String)>,
        sections: Vec<(&'static str, Vec<(String, String)>)>,
    ) -> Self {
        Self {
            facts: facts
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .collect(),
            sections: sections
                .into_iter()
                .filter(|(_, rows)| !rows.is_empty())
                .collect(),
            json: serde_json::to_string_pretty(answer).unwrap_or_default(),
        }
    }
}

impl From<ImageInspect> for Details {
    fn from(image: ImageInspect) -> Self {
        let config = image.config.clone().unwrap_or_default();
        let platform = [&image.os, &image.architecture, &image.variant]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("/");
        let words = |words: Option<Vec<String>>| words.unwrap_or_default().join(" ");
        let facts = vec![
            ("ID", image.id.clone().unwrap_or_default()),
            ("Platform", platform),
            ("Entry point", words(config.entrypoint)),
            ("Command", words(config.cmd)),
            ("Folder", config.working_dir.unwrap_or_default()),
            ("User", config.user.unwrap_or_default()),
        ];
        let names = image
            .repo_tags
            .iter()
            .chain(&image.repo_digests)
            .flatten()
            .map(|name| (name.clone(), String::new()))
            .collect();
        let environment = pairs(config.env.unwrap_or_default());
        Self::new(
            &image,
            facts,
            vec![("Names", names), ("Environment", environment)],
        )
    }
}

impl From<bollard::models::Volume> for Details {
    fn from(volume: bollard::models::Volume) -> Self {
        let facts = vec![
            ("Path", volume.mountpoint.clone()),
            ("Driver", volume.driver.clone()),
        ];
        let sections = vec![
            ("Options", sorted(volume.options.clone())),
            ("Labels", sorted(volume.labels.clone())),
        ];
        Self::new(&volume, facts, sections)
    }
}

impl From<NetworkInspect> for Details {
    fn from(network: NetworkInspect) -> Self {
        let configs: Vec<_> = network
            .ipam
            .iter()
            .flat_map(|ipam| ipam.config.iter().flatten())
            .collect();
        let list = |values: Vec<Option<&String>>| {
            let values: Vec<_> = values.into_iter().flatten().map(String::as_str).collect();
            values.join(", ")
        };
        let facts = vec![
            ("ID", network.id.clone().unwrap_or_default()),
            ("Driver", network.driver.clone().unwrap_or_default()),
            (
                "Subnet",
                list(configs.iter().map(|c| c.subnet.as_ref()).collect()),
            ),
            (
                "Gateway",
                list(configs.iter().map(|c| c.gateway.as_ref()).collect()),
            ),
            (
                "Internal",
                if network.internal == Some(true) {
                    "Yes, without access to the outside".to_owned()
                } else {
                    String::new()
                },
            ),
        ];
        let mut containers: Vec<_> = network
            .containers
            .iter()
            .flatten()
            .map(|(id, endpoint)| {
                let name = endpoint.name.clone().filter(|name| !name.is_empty());
                (
                    name.unwrap_or_else(|| short_id(id).to_owned()),
                    endpoint.ipv4_address.clone().unwrap_or_default(),
                )
            })
            .collect();
        containers.sort();
        let sections = vec![
            ("Running containers", containers),
            (
                "Options",
                sorted(network.options.clone().unwrap_or_default()),
            ),
            ("Labels", sorted(network.labels.clone().unwrap_or_default())),
        ];
        Self::new(&network, facts, sections)
    }
}

fn sorted(map: std::collections::HashMap<String, String>) -> Vec<(String, String)> {
    let mut pairs: Vec<_> = map.into_iter().collect();
    pairs.sort();
    pairs
}

/// Splits `NAME=value` entries.
pub(crate) fn pairs(entries: Vec<String>) -> Vec<(String, String)> {
    entries
        .into_iter()
        .map(|entry| match entry.split_once('=') {
            Some((name, value)) => (name.to_owned(), value.to_owned()),
            None => (entry, String::new()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn images(json: &str) -> Vec<Image> {
        Image::list(serde_json::from_str(json).expect("valid summary"))
    }

    #[test]
    fn an_image_is_listed_once_per_name() {
        let images = images(
            r#"{"Id":"sha256:0123456789abcdef","ParentId":"","RepoTags":["app:1","app:2"],
                "RepoDigests":[],"Created":5,"Size":10,"SharedSize":-1,"Labels":{},"Containers":-1}"#,
        );
        let names: Vec<_> = images.iter().map(Image::name).collect();
        assert_eq!(names, ["app:1", "app:2"]);
        assert_eq!(images[1].target(), Target::Image("app:2".into()));
        assert_eq!(images[0].size, 10);
    }

    #[test]
    fn the_name_of_an_image_says_where_it_is_and_which_it_is() {
        let parts = |tag: &str| {
            let (repository, version) = split_tag(tag);
            let (registry, path) = split_registry(repository);
            [registry, path, version].map(str::to_owned)
        };
        assert_eq!(
            parts("quay.io/podman/hello:latest"),
            ["quay.io", "podman/hello", "latest"]
        );
        assert_eq!(
            parts("localhost:5000/app:1"),
            ["localhost:5000", "app", "1"]
        );
        assert_eq!(parts("localhost/app:1"), ["localhost", "app", "1"]);
        // Docker's own registry goes without saying.
        assert_eq!(parts("alpine:3"), ["docker.io", "alpine", "3"]);
        assert_eq!(
            parts("library/alpine:3"),
            ["docker.io", "library/alpine", "3"]
        );
    }

    #[test]
    fn a_name_has_the_registry_and_the_version_apart() {
        assert_eq!(
            name_parts("quay.io/podman/hello:latest"),
            ["quay.io/", "podman/hello", ":latest"]
        );
        assert_eq!(
            name_parts("localhost:5000/app:1"),
            ["localhost:5000/", "app", ":1"]
        );
        assert_eq!(
            name_parts("localhost:5000/app"),
            ["localhost:5000/", "app", ""]
        );
        // Docker's own registry is there only if the name says it.
        assert_eq!(name_parts("library/alpine:3"), ["", "library/alpine", ":3"]);
        assert_eq!(
            name_parts("quay.io/app@sha256:ff"),
            ["quay.io/", "app", "@sha256:ff"]
        );
        assert_eq!(
            name_parts("quay.io/app:1.2@sha256:ff"),
            ["quay.io/", "app", ":1.2@sha256:ff"]
        );
        assert_eq!(name_parts("app"), ["", "app", ""]);
        assert_eq!(name_parts("sha256:ff"), ["", "sha256:ff", ""]);
    }

    #[test]
    fn an_image_without_a_name_goes_by_its_id() {
        let images = images(
            r#"{"Id":"sha256:0123456789abcdef","ParentId":"","RepoTags":["<none>:<none>"],
                "RepoDigests":["docker.io/library/node@sha256:ff"],"Created":5,"Size":-1,
                "SharedSize":-1,"Labels":{},"Containers":-1}"#,
        );
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].name(), "docker.io/library/node (0123456789ab)");
        assert_eq!(images[0].repository(), Some("docker.io/library/node"));
        assert_eq!(
            images[0].name_parts(),
            ["docker.io/", "library/node", " (0123456789ab)"]
        );
        assert_eq!(images[0].version(), "0123456789ab");
        assert_eq!(
            images[0].target(),
            Target::Image("sha256:0123456789abcdef".into())
        );
        assert_eq!(images[0].size, 0);
    }

    #[test]
    fn only_generated_volume_names_count_as_unnamed() {
        let volume = |name: &str| Volume {
            name: name.to_owned(),
            driver: String::new(),
            path: String::new(),
            created: String::new(),
            compose_project: None,
        };
        assert!(volume(&"0a".repeat(32)).is_unnamed());
        assert!(!volume("data").is_unnamed());
        assert!(!volume(&"z".repeat(64)).is_unnamed());
    }

    #[test]
    fn network_details_list_who_is_connected() {
        let network: NetworkInspect = serde_json::from_str(
            r#"{"Name":"shop","Id":"n1","Driver":"bridge","Internal":true,
                "IPAM":{"Config":[{"Subnet":"10.1.0.0/24","Gateway":"10.1.0.1"}]},
                "Containers":{"abc":{"Name":"web","IPv4Address":"10.1.0.2/24"}}}"#,
        )
        .expect("valid network");
        let details = Details::from(network);
        assert!(details.facts.contains(&("Subnet", "10.1.0.0/24".into())));
        assert!(details.facts.iter().any(|(label, _)| *label == "Internal"));
        assert_eq!(
            details.sections,
            [(
                "Running containers",
                vec![("web".into(), "10.1.0.2/24".into())]
            )]
        );
    }
}
