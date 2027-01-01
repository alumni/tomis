//! Compose projects: groups of containers described by files. Existing ones
//! are recognised by their containers' labels; the files are left to the
//! Compose tools.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::{Stream, StreamExt as _, future, stream};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_saphyr::DuplicateKeyPolicy;
use tokio::process::Command;

use crate::client::EngineKind;
use crate::discovery::Endpoint;
use crate::model::{COMPOSE_PROJECT_LABEL, Container};
use crate::{Error, Result, process};

const SERVICE_LABEL: &str = "com.docker.compose.service";
const FOLDER_LABEL: &str = "com.docker.compose.project.working_dir";
const FILES_LABEL: &str = "com.docker.compose.project.config_files";
const ENV_FILES_LABEL: &str = "com.docker.compose.project.environment_file";
/// Only podman-compose sets this one.
const PODMAN_COMPOSE_LABEL: &str = "io.podman.compose.project";

const QUERY_LIMIT: Duration = Duration::from_secs(20);

/// What a container's labels say about the project it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub project: String,
    pub service: String,
    /// `None` when the labels don't name any files.
    pub source: Option<Source>,
}

/// Where a project comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Source {
    pub folder: PathBuf,
    /// The Compose files. Later ones add to earlier ones. Never empty.
    pub files: Vec<PathBuf>,
    pub env_files: Vec<PathBuf>,
    /// The tool that started it. The others wouldn't find its containers.
    pub started_with: Option<ToolKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ToolKind {
    DockerCompose,
    PodmanCompose,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::DockerCompose => "Docker Compose",
            Self::PodmanCompose => "podman-compose",
        }
    }
}

impl Membership {
    pub(crate) fn from_labels(labels: &HashMap<String, String>) -> Option<Self> {
        let get = |label| labels.get(label).filter(|value| !value.is_empty());
        Some(Self {
            project: get(COMPOSE_PROJECT_LABEL)?.clone(),
            service: get(SERVICE_LABEL).cloned().unwrap_or_default(),
            source: get(FOLDER_LABEL)
                .zip(get(FILES_LABEL))
                .map(|(folder, files)| {
                    let folder = PathBuf::from(folder);
                    // podman-compose names them relative to the folder.
                    let list =
                        |paths: &str| paths.split(',').map(|path| folder.join(path)).collect();
                    Source {
                        files: list(files),
                        env_files: get(ENV_FILES_LABEL)
                            .map(|files| list(files))
                            .unwrap_or_default(),
                        started_with: Some(if get(PODMAN_COMPOSE_LABEL).is_some() {
                            ToolKind::PodmanCompose
                        } else {
                            ToolKind::DockerCompose
                        }),
                        folder,
                    }
                }),
        })
    }
}

impl Source {
    /// A project that the user points at.
    pub fn open(file: &Path) -> Result<Self> {
        let missing = || Error::Tool(format!("There's no file {}", file.display()));
        let file = std::path::absolute(file).map_err(|_| missing())?;
        if !file.is_file() {
            return Err(missing());
        }
        Ok(Self {
            folder: file.parent().map(Path::to_owned).unwrap_or_default(),
            files: vec![file],
            env_files: Vec::new(),
            started_with: None,
        })
    }

    /// What the Compose tools will most likely call the project. Only they
    /// know for sure.
    pub fn likely_name(&self) -> String {
        let named = self.files.iter().rev().find_map(|file| {
            let text = std::fs::read_to_string(file).ok()?;
            let line = text.lines().find_map(|line| line.strip_prefix("name:"))?;
            let line = line.split(" #").next().unwrap_or_default();
            let name = line.trim().trim_matches(['"', '\'']);
            // It may refer to variables.
            (!name.is_empty() && !name.contains('$')).then(|| name.to_owned())
        });
        named.unwrap_or_else(|| {
            let folder = self.folder.file_name().unwrap_or_default();
            let name = folder.to_string_lossy().to_lowercase();
            let is_allowed = |c: &char| c.is_ascii_alphanumeric() || "_-".contains(*c);
            let name: String = name.chars().filter(is_allowed).collect();
            name.trim_start_matches(['_', '-']).to_owned()
        })
    }

    /// The profiles that the files put services in, by service. What can't be
    /// read is left out: the Compose tools will say what's wrong with it.
    fn profiles(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut profiles: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        let mut files = self.files.clone();
        // Files may include each other, and call each other different names.
        let mut seen = BTreeSet::new();
        while let Some(path) = files.pop() {
            let is_new = path.canonicalize().is_ok_and(|path| seen.insert(path));
            let Some(file) = is_new.then(|| ComposeFile::read(&path)).flatten() else {
                continue;
            };
            for (name, service) in file.services.unwrap_or_default() {
                let names = service.and_then(|service| service.profiles);
                let names = names.unwrap_or_default();
                profiles.entry(name).or_default().extend(names);
            }
            let folder = path.parent().unwrap_or(&self.folder);
            let included = file.include.unwrap_or_default();
            files.extend(included.iter().map(|file| folder.join(file.path())));
        }
        profiles
    }
}

/// The little that must be known of a Compose file to name its profiles.
#[derive(Deserialize)]
struct ComposeFile {
    services: Option<BTreeMap<String, Option<ServiceInFile>>>,
    include: Option<Vec<Include>>,
}

#[derive(Deserialize)]
struct ServiceInFile {
    profiles: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Include {
    Path(PathBuf),
    /// podman-compose only takes one path here.
    Options {
        path: PathBuf,
    },
}

impl ComposeFile {
    fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        // As podman-compose does it.
        let options = serde_saphyr::options! { duplicate_keys: DuplicateKeyPolicy::LastWins };
        serde_saphyr::from_str_with_options(&text, options).ok()
    }
}

impl Include {
    fn path(&self) -> &Path {
        match self {
            Self::Path(path) | Self::Options { path } => path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub source: Option<Source>,
    /// By service, then by name.
    pub containers: Vec<Container>,
}

impl Project {
    /// The projects that have containers.
    pub fn list(containers: &[Container]) -> Vec<Self> {
        let mut projects: Vec<Self> = Vec::new();
        for container in containers {
            let Some(membership) = &container.compose else {
                continue;
            };
            let project = match projects
                .iter_mut()
                .find(|project| project.name == membership.project)
            {
                Some(project) => project,
                None => {
                    projects.push(Self {
                        name: membership.project.clone(),
                        source: None,
                        containers: Vec::new(),
                    });
                    projects.last_mut().expect("just added")
                }
            };
            if project.source.is_none() {
                project.source = membership.source.clone();
            }
            project.containers.push(container.clone());
        }
        for project in &mut projects {
            project.containers.sort_by(|a, b| {
                let service = |container: &Container| {
                    let membership = container.compose.as_ref();
                    membership.map(|membership| membership.service.clone())
                };
                (service(a), &a.name).cmp(&(service(b), &b.name))
            });
        }
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        projects
    }
}

/// What a project's files describe, once the Compose tool has put them
/// together and filled in their variables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Configuration {
    /// In YAML, as the tool prints it.
    pub text: String,
    /// By name, whatever their profiles.
    pub services: Vec<Service>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    /// `None` if it's built and has no name of its own. podman-compose also
    /// keeps quiet about one that comes from another service with `extends`.
    pub image: Option<String>,
    /// It's only started with one of these, or by its name. Most have none.
    pub profiles: Vec<String>,
}

#[derive(Deserialize)]
struct Printed {
    services: Option<BTreeMap<String, Option<PrintedService>>>,
}

#[derive(Default, Deserialize)]
struct PrintedService {
    image: Option<String>,
    profiles: Option<Vec<String>>,
}

impl Configuration {
    fn parse(text: String) -> Result<Self> {
        let printed: Printed = serde_saphyr::from_str(&text)
            .map_err(|error| Error::Tool(format!("Its configuration can't be read: {error}")))?;
        let services = printed.services.unwrap_or_default().into_iter();
        let services = services.map(|(name, service)| {
            let service = service.unwrap_or_default();
            Service {
                name,
                image: service.image,
                profiles: service.profiles.unwrap_or_default(),
            }
        });
        Ok(Self {
            services: services.collect(),
            text,
        })
    }

    pub fn service(&self, name: &str) -> Option<&Service> {
        self.services.iter().find(|service| service.name == name)
    }

    pub fn profiles(&self) -> BTreeSet<&str> {
        let profiles = self.services.iter().flat_map(|service| &service.profiles);
        profiles.map(String::as_str).collect()
    }

    /// Whether a container is left over from a service that the files don't
    /// have any more.
    pub fn is_leftover(&self, container: &Container) -> bool {
        container.compose.as_ref().is_some_and(|membership| {
            !membership.service.is_empty() && self.service(&membership.service).is_none()
        })
    }
}

/// How to bring a project up, if not as usual.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpOptions {
    /// Replaces all containers, not only those whose settings changed.
    pub recreate: bool,
    /// Looks for newer images, rather than only for missing ones.
    pub pull: bool,
    /// Also starts the services in these.
    pub profiles: BTreeSet<String>,
}

/// Something only the Compose tools can do, as they need the files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposeAction {
    /// Creates and starts what's missing or changed.
    Up(UpOptions),
    /// The same for one service and those it depends on.
    UpService(String),
    /// Removes the project's containers and networks.
    Down {
        with_volumes: bool,
    },
    Pull,
    /// Only the image of one service.
    PullService(String),
}

/// The Compose tools on this machine that work with an engine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    found: Vec<Tool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Tool {
    kind: ToolKind,
    program: PathBuf,
    /// Docker Compose usually is a part of `docker`.
    is_plugin: bool,
}

impl Tools {
    pub async fn find(engine: EngineKind) -> Self {
        let docker = async {
            let plugin = check("docker", ToolKind::DockerCompose, true).await;
            match plugin {
                Some(tool) => Some(tool),
                None => check("docker-compose", ToolKind::DockerCompose, false).await,
            }
        };
        let podman = async {
            if engine == EngineKind::Podman {
                check("podman-compose", ToolKind::PodmanCompose, false).await
            } else {
                None
            }
        };
        let (docker, podman) = future::join(docker, podman).await;
        Self {
            found: docker.into_iter().chain(podman).collect(),
        }
    }

    /// The tool for a project, or why there is none.
    fn pick(&self, source: &Source) -> std::result::Result<&Tool, String> {
        let mut found = self.found.iter();
        match source.started_with {
            None => found
                .next()
                .ok_or_else(|| "This needs Docker Compose or podman-compose.".to_owned()),
            Some(kind) => found.find(|tool| tool.kind == kind).ok_or_else(|| {
                format!(
                    "The project was started with {0}, and only {0} can manage it. It isn't \
                     installed.",
                    kind.label()
                )
            }),
        }
    }

    /// Why a project's files can't be used, if so.
    pub fn problem(&self, source: Option<&Source>) -> Option<String> {
        match source {
            None => Some("Its containers don't say which files they come from.".to_owned()),
            Some(source) => self.pick(source).err(),
        }
    }

    /// Runs an action and yields what the tool prints, line by line. Ends with
    /// an error if it fails. Dropping it stops the tool.
    pub fn run(
        &self,
        source: &Source,
        project: Option<&str>,
        action: ComposeAction,
        endpoint: &Endpoint,
    ) -> impl Stream<Item = Result<String>> + Send + use<> {
        match self.ready(source) {
            Ok(tool) => process::lines(tool.command(source, project, action, endpoint)).boxed(),
            Err(error) => stream::iter([Err(error)]).boxed(),
        }
    }

    /// What a project's files come to.
    pub async fn configuration(
        &self,
        source: &Source,
        project: Option<&str>,
        endpoint: &Endpoint,
    ) -> Result<Configuration> {
        let command = self
            .ready(source)?
            .configuration_command(source, project, endpoint);
        Configuration::parse(process::output_of(command, QUERY_LIMIT).await?)
    }

    /// The tool for a project whose files are all there.
    fn ready(&self, source: &Source) -> Result<&Tool> {
        if let Some(file) = source.files.iter().find(|file| !file.is_file()) {
            return Err(Error::Tool(format!(
                "{} isn't there any more",
                file.display()
            )));
        }
        self.pick(source).map_err(Error::Tool)
    }
}

/// Finds a tool and makes sure it's what its name says: `docker` may well be
/// Podman, which passes `compose` on to anything.
async fn check(program: &str, kind: ToolKind, is_plugin: bool) -> Option<Tool> {
    let program = process::find(program)?;
    let arguments: &[&str] = if is_plugin {
        &["compose", "version"]
    } else {
        &["version"]
    };
    let answer = process::output(&program, arguments, QUERY_LIMIT).await;
    is_version_of(kind, &answer.ok()?).then_some(Tool {
        kind,
        program,
        is_plugin,
    })
}

fn is_version_of(kind: ToolKind, answer: &str) -> bool {
    match kind {
        // The first version, long abandoned, says "docker-compose version".
        ToolKind::DockerCompose => answer.contains("Docker Compose version"),
        ToolKind::PodmanCompose => answer.contains("podman-compose version"),
    }
}

impl Tool {
    fn command(
        &self,
        source: &Source,
        project: Option<&str>,
        action: ComposeAction,
        endpoint: &Endpoint,
    ) -> Command {
        let mut command = self.base_command(source, project, endpoint);
        match &action {
            // It would leave the services outside the active profiles running.
            ComposeAction::Down { .. } => self.add_all_profiles(&mut command, source),
            ComposeAction::UpService(service) | ComposeAction::PullService(service) => {
                self.add_profiles_of(service, &mut command, source);
            }
            ComposeAction::Up(options) => add_profiles(&mut command, options.profiles.clone()),
            ComposeAction::Pull => {}
        }
        match action {
            ComposeAction::Up(options) => {
                command.args(["up", "--detach"]);
                // podman-compose doesn't notice that an image has changed, and
                // would keep the containers of the old one.
                let must_recreate = options.pull && self.kind == ToolKind::PodmanCompose;
                if options.recreate || must_recreate {
                    command.arg("--force-recreate");
                }
                if options.pull {
                    command.arg("--pull=always");
                }
                &mut command
            }
            ComposeAction::UpService(service) => command.args(["up", "--detach"]).arg(service),
            ComposeAction::Down {
                with_volumes: false,
            } => command.arg("down"),
            ComposeAction::Down { with_volumes: true } => command.args(["down", "--volumes"]),
            ComposeAction::Pull => command.arg("pull"),
            ComposeAction::PullService(service) => command.arg("pull").arg(service),
        };
        command
    }

    fn configuration_command(
        &self,
        source: &Source,
        project: Option<&str>,
        endpoint: &Endpoint,
    ) -> Command {
        let mut command = self.base_command(source, project, endpoint);
        // Services outside the active profiles can be started by name too.
        self.add_all_profiles(&mut command, source);
        command.arg("config");
        command
    }

    fn add_all_profiles(&self, command: &mut Command, source: &Source) {
        match self.kind {
            ToolKind::DockerCompose => {
                command.args(["--profile", "*"]);
            }
            // It has no way to ask for all of them.
            ToolKind::PodmanCompose => {
                let profiles: BTreeSet<_> = source.profiles().into_values().flatten().collect();
                add_profiles(command, profiles);
            }
        }
    }

    /// Docker Compose activates the profiles of a service that's named by
    /// itself; podman-compose says there's no such service. Activating others
    /// too could be wrong: of the services that share a container name, only
    /// the last one counts.
    fn add_profiles_of(&self, service: &str, command: &mut Command, source: &Source) {
        if self.kind == ToolKind::PodmanCompose {
            let profiles = source.profiles().remove(service);
            add_profiles(command, profiles.unwrap_or_default());
        }
    }

    /// Everything that comes before what the tool should do.
    fn base_command(&self, source: &Source, project: Option<&str>, endpoint: &Endpoint) -> Command {
        let mut command = process::command(&self.program);
        command.current_dir(&source.folder).env("NO_COLOR", "1");
        match self.kind {
            ToolKind::DockerCompose => {
                if self.is_plugin {
                    command.arg("compose");
                }
                command
                    .args(["--ansi", "never", "--progress", "plain"])
                    .arg("--project-directory")
                    .arg(&source.folder);
            }
            ToolKind::PodmanCompose => {
                command.arg("--no-ansi");
            }
        }
        for file in &source.files {
            command.arg("--file").arg(file);
        }
        for file in &source.env_files {
            command.arg("--env-file").arg(file);
        }
        if let Some(project) = project {
            command.args(["--project-name", project]);
        }
        // Whatever the user's settings say, it must be this engine.
        command
            .env("DOCKER_HOST", endpoint.to_string())
            .env_remove("DOCKER_CONTEXT")
            .env("CONTAINER_HOST", endpoint.to_string())
            .env_remove("CONTAINER_CONNECTION");
        command
    }
}

fn add_profiles(command: &mut Command, profiles: BTreeSet<String>) {
    for profile in profiles {
        // In one piece, as a name could look like an option.
        command.arg(format!("--profile={profile}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn labels(labels: &[(&str, &str)]) -> HashMap<String, String> {
        labels
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn source() -> Source {
        Source {
            folder: "/srv/shop".into(),
            files: vec!["/srv/shop/compose.yaml".into(), "/srv/extra.yaml".into()],
            env_files: vec!["/srv/shop/.env".into()],
            started_with: None,
        }
    }

    fn tool(kind: ToolKind) -> Tool {
        Tool {
            kind,
            program: "/usr/bin/tool".into(),
            is_plugin: kind == ToolKind::DockerCompose,
        }
    }

    fn plain_up() -> ComposeAction {
        ComposeAction::Up(UpOptions::default())
    }

    fn arguments(command: &Command) -> String {
        let arguments: Vec<_> = command.as_std().get_args().collect();
        arguments.join(" ".as_ref()).to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    #[test]
    fn labels_lead_back_to_the_files() {
        let membership = Membership::from_labels(&labels(&[
            (COMPOSE_PROJECT_LABEL, "shop"),
            (SERVICE_LABEL, "web"),
            (FOLDER_LABEL, "/srv/shop"),
            (FILES_LABEL, "/srv/shop/compose.yaml,/srv/extra.yaml"),
            (ENV_FILES_LABEL, "/srv/shop/.env"),
        ]))
        .expect("a project");
        assert_eq!(membership.project, "shop");
        assert_eq!(membership.service, "web");
        assert_eq!(
            membership.source,
            Some(Source {
                started_with: Some(ToolKind::DockerCompose),
                ..source()
            })
        );
        let relative = Membership::from_labels(&labels(&[
            (COMPOSE_PROJECT_LABEL, "shop"),
            (PODMAN_COMPOSE_LABEL, "shop"),
            (FOLDER_LABEL, "/srv/shop"),
            (FILES_LABEL, "compose.yaml"),
        ]));
        let source = relative.and_then(|project| project.source).expect("files");
        assert_eq!(source.files, [Path::new("/srv/shop/compose.yaml")]);
        assert_eq!(source.started_with, Some(ToolKind::PodmanCompose));
        assert_eq!(Membership::from_labels(&labels(&[("other", "x")])), None);
    }

    #[test]
    fn commands_name_the_engine_and_the_files() {
        let endpoint = Endpoint::Unix("/run/engine.sock".into());
        let command = tool(ToolKind::DockerCompose).command(
            &source(),
            Some("shop"),
            ComposeAction::Down {
                with_volumes: false,
            },
            &endpoint,
        );
        assert_eq!(
            arguments(&command),
            "compose --ansi never --progress plain --project-directory /srv/shop \
             --file /srv/shop/compose.yaml --file /srv/extra.yaml --env-file /srv/shop/.env \
             --project-name shop --profile * down"
        );
        let environment: HashMap<_, _> = command.as_std().get_envs().collect();
        for name in ["DOCKER_HOST", "CONTAINER_HOST"] {
            let value = environment[std::ffi::OsStr::new(name)];
            assert_eq!(value, Some("unix:///run/engine.sock".as_ref()), "{name}");
        }
        for name in ["DOCKER_CONTEXT", "CONTAINER_CONNECTION"] {
            assert_eq!(environment[std::ffi::OsStr::new(name)], None, "{name}");
        }
        let command = tool(ToolKind::PodmanCompose).command(&source(), None, plain_up(), &endpoint);
        assert_eq!(
            arguments(&command),
            "--no-ansi --file /srv/shop/compose.yaml --file /srv/extra.yaml \
             --env-file /srv/shop/.env up --detach"
        );
    }

    #[test]
    fn volumes_are_only_removed_when_asked_for() {
        let endpoint = Endpoint::Unix("/run/engine.sock".into());
        for kind in [ToolKind::DockerCompose, ToolKind::PodmanCompose] {
            let down = |with_volumes| {
                let action = ComposeAction::Down { with_volumes };
                arguments(&tool(kind).command(&source(), None, action, &endpoint))
            };
            assert!(down(false).ends_with(" down"));
            assert!(down(true).ends_with(" down --volumes"));
        }
    }

    #[test]
    fn one_service_can_be_named() {
        let endpoint = Endpoint::Unix("/run/engine.sock".into());
        for kind in [ToolKind::DockerCompose, ToolKind::PodmanCompose] {
            let run = |action| arguments(&tool(kind).command(&source(), None, action, &endpoint));
            let up = run(ComposeAction::UpService("web".to_owned()));
            assert!(up.ends_with(" up --detach web"), "{up}");
            let pull = run(ComposeAction::PullService("web".to_owned()));
            assert!(pull.ends_with(" pull web"), "{pull}");
        }
    }

    #[test]
    fn a_project_can_be_brought_up_in_other_ways() {
        let endpoint = Endpoint::Unix("/run/engine.sock".into());
        let run = |kind, options| {
            let action = ComposeAction::Up(options);
            arguments(&tool(kind).command(&source(), None, action, &endpoint))
        };
        let docker = ToolKind::DockerCompose;
        let podman = ToolKind::PodmanCompose;
        let recreate = UpOptions {
            recreate: true,
            ..UpOptions::default()
        };
        let pull = UpOptions {
            pull: true,
            ..UpOptions::default()
        };
        let profiles = UpOptions {
            profiles: ["debug", "tools"].map(str::to_owned).into(),
            ..UpOptions::default()
        };
        for (command, end) in [
            (
                run(docker, recreate.clone()),
                "up --detach --force-recreate",
            ),
            (run(podman, recreate), "up --detach --force-recreate"),
            (run(docker, pull.clone()), "up --detach --pull=always"),
            (
                run(podman, pull),
                "up --detach --force-recreate --pull=always",
            ),
            (
                run(docker, profiles.clone()),
                "--profile=debug --profile=tools up --detach",
            ),
            (
                run(podman, profiles),
                "--profile=debug --profile=tools up --detach",
            ),
        ] {
            let end = format!("--env-file /srv/shop/.env {end}");
            assert!(command.ends_with(&end), "{command}");
        }
    }

    #[test]
    fn the_configuration_names_services_images_and_profiles() {
        let docker = "name: shop
services:
  web:
    image: nginx:1
    networks:
      default: null
  debug:
    profiles:
      - tools
      - debug
    image: busybox
  built:
    build:
      context: /srv/shop
      dockerfile: Dockerfile
networks:
  default:
    name: shop_default
";
        let podman = "services:
  web:
    image: nginx:1
  debug:
    image: busybox
    profiles:
    - tools
    - debug
  built:
    build:
      context: /srv/shop
  empty: null
volumes:
  data: null

";
        let service = |name: &str, image: Option<&str>, profiles: &[&str]| Service {
            name: name.to_owned(),
            image: image.map(str::to_owned),
            profiles: profiles.iter().map(|name| (*name).to_owned()).collect(),
        };
        let services = [
            service("built", None, &[]),
            service("debug", Some("busybox"), &["tools", "debug"]),
            service("web", Some("nginx:1"), &[]),
        ];
        let parse = |text: &str| Configuration::parse(text.to_owned()).expect("valid");
        assert_eq!(parse(docker).services, services);
        assert_eq!(parse(docker).text, docker);
        let parsed = parse(podman);
        assert_eq!(parsed.service("empty"), Some(&service("empty", None, &[])));
        assert_eq!(parsed.services.len(), 4);
        assert_eq!(parsed.service("debug"), Some(&services[1]));
        assert_eq!(parsed.profiles(), ["debug", "tools"].into());
        assert!(Configuration::parse("services: [".to_owned()).is_err());
        assert!(parse("services: {}\n").services.is_empty());
    }

    #[test]
    fn containers_of_services_that_are_gone_are_left_over() {
        let configuration = Configuration {
            services: vec![Service {
                name: "web".to_owned(),
                ..Service::default()
            }],
            ..Configuration::default()
        };
        let is_leftover = |labels: &str| {
            let json = format!(r#"{{"Id":"abc","Labels":{{{labels}}}}}"#);
            let container: bollard::models::ContainerSummary =
                serde_json::from_str(&json).expect("valid summary");
            configuration.is_leftover(&container.into())
        };
        let project = r#""com.docker.compose.project":"shop""#;
        let service = r#""com.docker.compose.service""#;
        assert!(!is_leftover(""));
        assert!(!is_leftover(project), "nobody knows its service");
        assert!(!is_leftover(&format!(r#"{project},{service}:"web""#)));
        assert!(is_leftover(&format!(r#"{project},{service}:"old""#)));
    }

    /// Services in profiles, written in all the ways that Compose allows.
    fn source_with_profiles() -> (tempfile::TempDir, Source) {
        let folder = tempfile::tempdir().expect("temp dir");
        let write = |name: &str, text: &str| {
            let file = folder.path().join(name);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("create the folder");
            std::fs::write(&file, text).expect("write");
            file
        };
        let file = write(
            "compose.yaml",
            "include: [more/one.yaml, { path: more/two.yaml }, missing.yaml]
x-tool: &tool
  image: alpine
  profiles: [tools]
services:
  web: { image: alpine, ports: ['80:80'] }
  empty:
  debug:
    image: alpine
    profiles:
      - debug
      - \"all\"
  shell:
    <<: *tool
    command: sh
",
        );
        write(
            "more/one.yaml",
            "include: [../compose.yaml]\nservices: { one: { profiles: [first] } }\n",
        );
        write("more/two.yaml", "services: { two: { profiles: [all] } }\n");
        let extra = write(
            "extra.yaml",
            "services:
  debug: { profiles: [extra] }
  web: { ports: !reset [], environment: !override { A: b } }
",
        );
        let source = Source {
            files: vec![file, extra],
            ..Source::open(&folder.path().join("compose.yaml")).expect("open")
        };
        (folder, source)
    }

    #[test]
    fn profiles_are_found_in_all_the_files() {
        let (_folder, source) = source_with_profiles();
        let profiles = source.profiles();
        let of = |service: &str| {
            let names = profiles[service].iter().map(String::as_str);
            names.collect::<Vec<_>>()
        };
        assert_eq!(of("web"), [""; 0]);
        assert_eq!(of("empty"), [""; 0]);
        assert_eq!(of("debug"), ["all", "debug", "extra"]);
        assert_eq!(of("shell"), ["tools"]);
        assert_eq!(of("one"), ["first"]);
        assert_eq!(of("two"), ["all"]);
        assert_eq!(profiles.len(), 6);
    }

    #[test]
    fn services_are_reached_whatever_their_profile() {
        let (_folder, source) = source_with_profiles();
        let endpoint = Endpoint::Unix("/run/engine.sock".into());
        let list = |kind| arguments(&tool(kind).configuration_command(&source, None, &endpoint));
        let run = |kind, action| arguments(&tool(kind).command(&source, None, action, &endpoint));
        let down = || ComposeAction::Down {
            with_volumes: false,
        };
        let up = |service: &str| ComposeAction::UpService(service.to_owned());
        let pull = |service: &str| ComposeAction::PullService(service.to_owned());

        let docker = ToolKind::DockerCompose;
        let podman = ToolKind::PodmanCompose;
        let all = "--profile=all --profile=debug --profile=extra --profile=first --profile=tools";
        for (command, end) in [
            (list(docker), "--profile * config".to_owned()),
            (run(docker, down()), "--profile * down".to_owned()),
            (list(podman), format!("extra.yaml {all} config")),
            (run(podman, down()), format!("extra.yaml {all} down")),
            (
                run(podman, up("shell")),
                "extra.yaml --profile=tools up --detach shell".to_owned(),
            ),
            (
                run(podman, pull("two")),
                "extra.yaml --profile=all pull two".to_owned(),
            ),
        ] {
            assert!(command.ends_with(&end), "{command}");
        }
        // Docker Compose finds out by itself, and the others stay inactive.
        for command in [
            run(docker, up("shell")),
            run(docker, pull("two")),
            run(podman, up("web")),
            run(docker, plain_up()),
            run(podman, plain_up()),
            run(podman, ComposeAction::Pull),
        ] {
            assert!(!command.contains("--profile"), "{command}");
        }
    }

    #[test]
    fn a_project_stays_with_the_tool_that_started_it() {
        let tools = Tools {
            found: vec![tool(ToolKind::PodmanCompose)],
        };
        let started_with = |kind| Source {
            started_with: kind,
            ..source()
        };
        assert_eq!(tools.problem(Some(&started_with(None))), None);
        let same = started_with(Some(ToolKind::PodmanCompose));
        assert_eq!(tools.problem(Some(&same)), None);
        let other = started_with(Some(ToolKind::DockerCompose));
        let problem = tools.problem(Some(&other)).expect("a problem");
        assert!(problem.contains("Docker Compose"), "{problem}");
        assert!(tools.problem(None).is_some());
        assert!(Tools::default().problem(Some(&source())).is_some());
    }

    #[test]
    fn impostors_are_not_taken_for_the_real_tool() {
        let shim = "podman version 6.2.1\npodman-compose version 1.6.0\n";
        assert!(!is_version_of(ToolKind::DockerCompose, shim));
        assert!(is_version_of(ToolKind::PodmanCompose, shim));
        let real = "Docker Compose version v2.40.3\n";
        assert!(is_version_of(ToolKind::DockerCompose, real));
        let first = "docker-compose version 1.29.2, build unknown\n";
        assert!(!is_version_of(ToolKind::DockerCompose, first));
    }

    #[test]
    fn the_name_comes_from_the_file_or_the_folder() {
        let parent = tempfile::tempdir().expect("temp dir");
        let folder = parent.path().join("My Shop.2");
        std::fs::create_dir(&folder).expect("create the folder");
        let file = folder.join("compose.yaml");
        let name = |text: &str| {
            std::fs::write(&file, text).expect("write");
            Source::open(&file).expect("open").likely_name()
        };
        assert_eq!(name("services: {}\n"), "myshop2");
        assert_eq!(name("name: \"store\" # ours\nservices: {}\n"), "store");
        assert_eq!(name("name: ${NAME}\n"), "myshop2");
        assert!(Source::open(&folder.join("missing.yaml")).is_err());
    }

    #[tokio::test]
    async fn missing_files_are_reported() {
        let tools = Tools {
            found: vec![tool(ToolKind::DockerCompose)],
        };
        let endpoint = Endpoint::Unix("/run/engine.sock".into());
        let output = tools.run(&source(), None, plain_up(), &endpoint);
        let output: Vec<_> = output.collect().await;
        let [Err(error)] = output.as_slice() else {
            panic!("one error, not {output:?}");
        };
        assert!(error.to_string().contains("isn't there"), "{error}");
    }
}
