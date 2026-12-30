//! A connection to one engine.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use bollard::models::{ChangeType, EventMessageTypeEnum, SystemVersion};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, EventsOptionsBuilder,
    ExportImageOptions, InspectImageOptions, ListContainersOptionsBuilder, ListImagesOptions,
    ListNetworksOptions, ListVolumesOptions, LogsOptionsBuilder, RemoveContainerOptionsBuilder,
    RemoveImageOptionsBuilder, RemoveVolumeOptions,
};
use bollard::{API_DEFAULT_VERSION, ClientVersion, Docker};
use futures::{Stream, StreamExt as _, TryStreamExt as _};
use hyper::body::Bytes;
use tokio::io::AsyncWrite;

use crate::create::NewContainer;
use crate::details::ContainerDetails;
use crate::discovery::Endpoint;
use crate::files::{self, FileChangeKind, ImageFiles, StoredFile};
use crate::layers::Layer;
use crate::logs::{LineSplitter, LogLine};
use crate::model::{Container, ContainerState};
use crate::pull::{PullProgress, with_tag};
use crate::resources::{Details, Image, Network, Target, Volume};
use crate::stats::{Meter, Usage};
use crate::{Error, Result};

const TIMEOUT_SECONDS: u64 = 120;
/// Podman prepares the whole image before it sends the first byte.
pub(crate) const EXPORT_TIMEOUT: Duration = Duration::from_secs(3600);
const PING_TIMEOUT: Duration = Duration::from_secs(5);

/// Prefers bash and settles for sh. `exec` keeps the shell as the only process.
const SHELL_SCRIPT: &str = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    Docker,
    Podman,
}

impl EngineKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }
}

/// Something to do to a container.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Pause,
    Resume,
    /// Ends the container at once, without letting it clean up.
    Kill,
}

impl ContainerAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Kill => "Kill",
        }
    }

    /// Whether it makes sense in this state.
    pub fn applies_to(self, state: ContainerState) -> bool {
        use ContainerState as S;
        match self {
            Self::Start => matches!(state, S::Created | S::Exited | S::Unknown),
            Self::Stop => matches!(state, S::Running | S::Restarting),
            Self::Restart => matches!(state, S::Running | S::Restarting | S::Exited),
            Self::Pause => state == S::Running,
            Self::Resume => state == S::Paused,
            Self::Kill => matches!(state, S::Running | S::Paused | S::Restarting | S::Stopping),
        }
    }
}

/// A kind of thing that changed on the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    Containers,
    Images,
    Volumes,
    Networks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineInfo {
    /// The same for every address of one engine. Podman has none.
    pub id: Option<String>,
    pub kind: EngineKind,
    pub version: String,
    pub arch: String,
}

impl From<SystemVersion> for EngineInfo {
    fn from(version: SystemVersion) -> Self {
        // Podman answers on Docker's API and is often installed under Docker's
        // names, so only its component list tells the two apart.
        let is_podman = version
            .components
            .iter()
            .flatten()
            .any(|component| component.name.to_lowercase().contains("podman"));
        Self {
            id: None,
            kind: if is_podman {
                EngineKind::Podman
            } else {
                EngineKind::Docker
            },
            version: version.version.unwrap_or_default(),
            arch: version.arch.unwrap_or_default(),
        }
    }
}

/// A new container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub id: String,
    /// What the engine left out, such as limits the system doesn't support.
    pub warnings: Vec<String>,
}

/// Cheap to clone: clones share the connection.
#[derive(Clone, Debug)]
pub struct Engine {
    docker: Docker,
    endpoint: Endpoint,
    info: EngineInfo,
}

impl Engine {
    pub async fn connect(endpoint: Endpoint) -> Result<Self> {
        // Any engine answers a ping at once, so silence means it's stuck. The
        // version can take Podman a second, and far longer on a busy machine.
        // The ping must not name an API version: Docker refuses any request with
        // a version newer than its own.
        let ping = Docker::connect_with_host(&endpoint.to_string())?;
        let ping = tokio::time::timeout(PING_TIMEOUT, ping.ping_info())
            .await
            .map_err(|_| Error::Connection("the engine isn't responding".to_owned()))??;
        let docker = open(&endpoint, &common_version(ping.api_version.as_deref()))?;
        let mut info = EngineInfo::from(docker.version().await?);
        // Podman makes up a new id for every answer.
        if info.kind == EngineKind::Docker {
            info.id = docker.info().await?.id;
        }
        Ok(Self {
            docker,
            endpoint,
            info,
        })
    }

    pub fn info(&self) -> &EngineInfo {
        &self.info
    }

    pub(crate) fn docker(&self) -> &Docker {
        &self.docker
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub async fn containers(&self) -> Result<Vec<Container>> {
        let options = ListContainersOptionsBuilder::default().all(true).build();
        let summaries = self.docker.list_containers(Some(options)).await?;
        Ok(summaries.into_iter().map(Container::from).collect())
    }

    pub async fn images(&self) -> Result<Vec<Image>> {
        let summaries = self.docker.list_images(None::<ListImagesOptions>).await?;
        Ok(summaries.into_iter().flat_map(Image::list).collect())
    }

    pub async fn volumes(&self) -> Result<Vec<Volume>> {
        let response = self.docker.list_volumes(None::<ListVolumesOptions>).await?;
        let volumes = response.volumes.unwrap_or_default();
        Ok(volumes.into_iter().map(Volume::from).collect())
    }

    pub async fn networks(&self) -> Result<Vec<Network>> {
        let networks = self
            .docker
            .list_networks(None::<ListNetworksOptions>)
            .await?;
        Ok(networks.into_iter().map(Network::from).collect())
    }

    /// Removes something no container uses, and fails for the rest.
    pub async fn remove(&self, target: &Target) -> Result<()> {
        match target {
            Target::Image(name) => {
                let options = RemoveImageOptionsBuilder::default().build();
                self.docker.remove_image(name, Some(options), None).await?;
            }
            Target::Volume(name) => {
                self.docker
                    .remove_volume(name, None::<RemoveVolumeOptions>)
                    .await?
            }
            Target::Network(name) => {
                // Engines only look at running containers here, and stopped
                // ones could never start again.
                let users: Vec<_> = self
                    .containers()
                    .await?
                    .into_iter()
                    .filter(|container| container.networks.contains(name))
                    .map(|container| container.name)
                    .collect();
                if !users.is_empty() {
                    return Err(Error::InUse(users));
                }
                self.docker.remove_network(name).await?;
            }
        }
        Ok(())
    }

    pub async fn details(&self, target: &Target) -> Result<Details> {
        Ok(match target {
            Target::Image(name) => self
                .docker
                .inspect_image(name, None::<InspectImageOptions>)
                .await?
                .into(),
            Target::Volume(name) => self.docker.inspect_volume(name).await?.into(),
            Target::Network(name) => self.docker.inspect_network(name, None).await?.into(),
        })
    }

    /// The steps an image was built in, the first one first.
    pub async fn layers(&self, image: &str) -> Result<Vec<Layer>> {
        let history = self.docker.image_history(image).await?;
        Ok(history.into_iter().rev().map(Layer::from).collect())
    }

    /// The files of an image, and which of them each step of `layers` changed.
    /// The engine has to export the whole image for this. `read` counts
    /// the bytes so far. Dropping the future stops the export.
    pub async fn image_files(&self, image: &str, read: &AtomicU64) -> Result<ImageFiles> {
        let docker = self.docker.clone().with_timeout(EXPORT_TIMEOUT);
        let export = docker.export_image(image, None::<ExportImageOptions>);
        unpack(export, read, files::read).await
    }

    /// The files in a container, running or not, and how they differ from its
    /// image. What's in its volumes isn't among them. The engine has to export
    /// the whole container for this. `read` counts the bytes so far. Dropping
    /// the future stops the export.
    pub async fn container_files(
        &self,
        container: &str,
        read: &AtomicU64,
    ) -> Result<Vec<StoredFile>> {
        let docker = self.docker.clone().with_timeout(EXPORT_TIMEOUT);
        let changes = docker.container_changes(container).await?;
        let changes = changes.unwrap_or_default().into_iter().map(|change| {
            let kind = match change.kind {
                ChangeType::_0 => FileChangeKind::Changed,
                ChangeType::_1 => FileChangeKind::Added,
                ChangeType::_2 => FileChangeKind::Deleted,
            };
            (change.path, kind)
        });
        let changes = changes.collect();
        let export = docker.export_container(container);
        unpack(export, read, |export| {
            files::read_container(export, changes)
        })
        .await
    }

    /// Downloads an image. Yields everything known so far whenever there's
    /// news, and ends once the image is there. Dropping it stops the download.
    pub fn pull(&self, reference: &str) -> impl Stream<Item = Result<PullProgress>> + Send + use<> {
        let options = CreateImageOptionsBuilder::default()
            .from_image(&with_tag(reference))
            .build();
        self.docker
            .create_image(Some(options), None, None)
            .map_err(Error::from)
            .scan(PullProgress::default(), |progress, info| {
                let result = info
                    .and_then(|info| progress.update(info))
                    .map(|()| progress.clone());
                futures::future::ready(Some(result))
            })
    }

    pub async fn has_image(&self, reference: &str) -> Result<bool> {
        let inspected = self
            .docker
            .inspect_image(reference, None::<InspectImageOptions>)
            .await;
        match inspected.map_err(Error::from) {
            Ok(_) => Ok(true),
            Err(Error::Engine { status: 404, .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Creates a container from an image that's here, and starts it if wanted.
    /// One that can't start is removed again, so the user can correct it and
    /// try once more.
    pub async fn create(&self, container: &NewContainer, start: bool) -> Result<Created> {
        let mut options = CreateContainerOptionsBuilder::default();
        if let Some(name) = container.name() {
            options = options.name(name);
        }
        let created = self
            .docker
            .create_container(Some(options.build()), container.body())
            .await?;
        if start && let Err(error) = self.run_action(&created.id, ContainerAction::Start).await {
            // Without an answer it may be running after all.
            if matches!(error, Error::Engine { .. }) {
                // Failing to tidy up matters less than why it didn't start.
                let _ = self.remove_container(&created.id, true).await;
            }
            return Err(error);
        }
        Ok(Created {
            id: created.id,
            warnings: created.warnings,
        })
    }

    pub async fn run_action(&self, container: &str, action: ContainerAction) -> Result<()> {
        let docker = &self.docker;
        match action {
            ContainerAction::Start => docker.start_container(container, None).await.map(drop)?,
            ContainerAction::Stop => docker.stop_container(container, None).await.map(drop)?,
            ContainerAction::Restart => docker.restart_container(container, None).await?,
            ContainerAction::Pause => docker.pause_container(container).await?,
            ContainerAction::Resume => docker.unpause_container(container).await?,
            ContainerAction::Kill => docker.kill_container(container, None).await?,
        }
        Ok(())
    }

    /// Removes a container, stopping it first if it runs. Volumes without a
    /// name belong to the container alone and go only if `with_volumes`.
    pub async fn remove_container(&self, container: &str, with_volumes: bool) -> Result<()> {
        let options = RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(with_volumes)
            .build();
        Ok(self
            .docker
            .remove_container(container, Some(options))
            .await?)
    }

    pub async fn container_details(&self, container: &str) -> Result<ContainerDetails> {
        Ok(self.docker.inspect_container(container, None).await?.into())
    }

    /// The last `tail` lines, then new ones as they're written. Lines that
    /// arrive together are delivered together. Ends when the container stops.
    pub fn logs(
        &self,
        container: &str,
        tail: usize,
    ) -> impl Stream<Item = Result<Vec<LogLine>>> + Send + use<> {
        let options = LogsOptionsBuilder::default()
            .follow(true)
            .stdout(true)
            .stderr(true)
            .timestamps(true)
            .tail(&tail.to_string())
            .build();
        let chunks = self
            .docker
            .logs(container, Some(options))
            .map(Some)
            .chain(futures::stream::iter([None]));
        chunks
            .scan(LineSplitter::default(), |splitter, chunk| {
                let lines = match chunk {
                    Some(Ok(chunk)) => Ok(splitter.push(chunk)),
                    Some(Err(error)) => Err(error.into()),
                    None => Ok(splitter.finish()),
                };
                futures::future::ready(Some(lines))
            })
            .try_filter(|lines| futures::future::ready(!lines.is_empty()))
    }

    /// What a running container uses, measured every few seconds. Ends when it
    /// stops.
    pub fn stats(&self, container: &str) -> impl Stream<Item = Result<Usage>> + Send + use<> {
        self.docker
            .stats(container, None)
            .map_err(Error::from)
            .scan(Meter::default(), |meter, stats| {
                futures::future::ready(match stats {
                    Ok(stats) => meter.measure(stats).map(Ok),
                    Err(error) => Some(Err(error)),
                })
            })
    }

    /// Yields whenever something changed. Ends when the connection is lost.
    pub fn changes(&self) -> impl Stream<Item = Result<Change>> + Send + use<> {
        let kinds = ["container", "image", "volume", "network"].map(str::to_owned);
        let filters = HashMap::from([("type".to_owned(), kinds.into())]);
        let options = EventsOptionsBuilder::default().filters(&filters).build();
        self.docker
            .events(Some(options))
            .map_err(Error::from)
            .try_filter_map(|event| {
                futures::future::ok(match event.typ {
                    Some(EventMessageTypeEnum::CONTAINER) => Some(Change::Containers),
                    Some(EventMessageTypeEnum::IMAGE) => Some(Change::Images),
                    Some(EventMessageTypeEnum::VOLUME) => Some(Change::Volumes),
                    Some(EventMessageTypeEnum::NETWORK) => Some(Change::Networks),
                    _ => None,
                })
            })
    }

    /// Opens an interactive shell in a running container.
    pub async fn shell(&self, container: &str) -> Result<ExecSession> {
        let exec = self
            .docker
            .create_exec(
                container,
                CreateExecOptions {
                    attach_stdin: Some(true),
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    tty: Some(true),
                    env: Some(vec!["TERM=xterm-256color"]),
                    cmd: Some(vec!["sh", "-c", SHELL_SCRIPT]),
                    ..Default::default()
                },
            )
            .await?;
        let options = StartExecOptions {
            tty: true,
            ..Default::default()
        };
        let started = self.docker.start_exec(&exec.id, Some(options)).await;
        match started.map_err(|error| match Error::from(error) {
            Error::Engine { message, .. } if message.contains("executable file not found") => {
                Error::NoShell
            }
            error => error,
        })? {
            StartExecResults::Attached { output, input } => Ok(ExecSession {
                output: output
                    .map(|chunk| chunk.map(LogOutput::into_bytes).map_err(Error::from))
                    .map_ok(|bytes| bytes.to_vec())
                    .boxed(),
                input,
                control: ExecControl {
                    docker: self.docker.clone(),
                    id: exec.id,
                },
            }),
            StartExecResults::Detached => Err(Error::NoShell),
        }
    }
}

/// Hands an archive to what reads it, and counts the bytes. Dropping the future
/// stops both.
pub(crate) async fn unpack<T: Send + 'static>(
    archive: impl Stream<Item = std::result::Result<Bytes, bollard::errors::Error>>,
    count: &AtomicU64,
    read: impl FnOnce(files::Chunks<Bytes>) -> std::io::Result<T> + Send + 'static,
) -> Result<T> {
    let mut archive = std::pin::pin!(archive);
    let (sender, receiver) = tokio::sync::mpsc::channel(16);
    // It ends by itself once the sender is gone.
    let reading = tokio::task::spawn_blocking(move || read(files::Chunks::new(receiver)));
    while let Some(chunk) = archive.next().await {
        let chunk = chunk?;
        count.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        // It has seen enough, or found a mistake.
        if sender.send(chunk).await.is_err() {
            break;
        }
    }
    drop(sender);
    Ok(reading.await.map_err(std::io::Error::other)??)
}

/// An interactive process inside a container.
pub struct ExecSession {
    pub output: Pin<Box<dyn Stream<Item = Result<Vec<u8>>> + Send>>,
    pub input: Pin<Box<dyn AsyncWrite + Send>>,
    pub control: ExecControl,
}

#[derive(Clone)]
pub struct ExecControl {
    docker: Docker,
    id: String,
}

impl ExecControl {
    /// How it ended, or `None` while it runs.
    pub async fn exit_code(&self) -> Result<Option<i64>> {
        let state = self.docker.inspect_exec(&self.id).await?;
        Ok(state.exit_code.filter(|_| state.running != Some(true)))
    }

    pub async fn resize(&self, columns: u16, rows: u16) -> Result<()> {
        let size = ResizeExecOptions {
            height: rows,
            width: columns,
        };
        Ok(self.docker.resize_exec(&self.id, size).await?)
    }
}

/// The newest API version that both sides know.
fn common_version(engine: Option<&str>) -> ClientVersion {
    let newest = *API_DEFAULT_VERSION;
    let Some((major, minor)) = engine.and_then(|version| {
        let (major, minor) = version.split_once('.')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    }) else {
        return newest;
    };
    if (major, minor) < (newest.major_version, newest.minor_version) {
        ClientVersion {
            major_version: major,
            minor_version: minor,
        }
    } else {
        newest
    }
}

fn open(endpoint: &Endpoint, version: &ClientVersion) -> Result<Docker> {
    match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => Ok(Docker::connect_with_unix(
            &path.to_string_lossy(),
            TIMEOUT_SECONDS,
            version,
        )?),
        #[cfg(windows)]
        Endpoint::NamedPipe(path) => Ok(Docker::connect_with_named_pipe(
            path,
            TIMEOUT_SECONDS,
            version,
        )?),
        #[allow(unreachable_patterns)]
        other => Err(Error::Connection(format!(
            "{other} can't be used on this operating system"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use tokio::io::AsyncWriteExt as _;

    fn info(json: &str) -> EngineInfo {
        serde_json::from_str::<SystemVersion>(json)
            .expect("valid version")
            .into()
    }

    #[test]
    fn only_sensible_actions_are_offered() {
        use ContainerAction as A;
        let offered = |state| {
            [A::Start, A::Stop, A::Restart, A::Pause, A::Resume, A::Kill]
                .into_iter()
                .filter(|action| action.applies_to(state))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            offered(ContainerState::Running),
            [A::Stop, A::Restart, A::Pause, A::Kill]
        );
        assert_eq!(offered(ContainerState::Paused), [A::Resume, A::Kill]);
        assert_eq!(offered(ContainerState::Exited), [A::Start, A::Restart]);
        assert_eq!(offered(ContainerState::Created), [A::Start]);
        assert_eq!(offered(ContainerState::Dead), []);
    }

    #[test]
    fn the_older_api_version_wins() {
        let version = |engine| {
            let version = common_version(engine);
            (version.major_version, version.minor_version)
        };
        let newest = (
            API_DEFAULT_VERSION.major_version,
            API_DEFAULT_VERSION.minor_version,
        );
        assert_eq!(version(Some("1.44")), (1, 44));
        assert_eq!(version(Some("99.0")), newest);
        assert_eq!(version(Some("unknown")), newest);
        assert_eq!(version(None), newest);
    }

    /// Docker rejects a first request that names a version it doesn't know, and
    /// asking for the version more than once is slow.
    #[cfg(unix)]
    #[tokio::test]
    async fn connecting_settles_on_the_engines_api_version() {
        use tokio::io::{AsyncBufReadExt as _, BufReader};

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("engine.sock");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            let bodies = [
                "",
                r#"{"Version":"29.1.0","ApiVersion":"1.44"}"#,
                r#"{"ID":"one"}"#,
            ];
            for body in bodies {
                let (stream, _) = listener.accept().await.expect("accept");
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                stream.read_line(&mut request).await.expect("request line");
                let mut header = String::new();
                while stream.read_line(&mut header).await.expect("header") > 2 {
                    header.clear();
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nApi-Version: 1.44\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.expect("reply");
                requests.push(request.trim_end().to_owned());
            }
            requests
        });

        let engine = Engine::connect(Endpoint::Unix(path))
            .await
            .expect("connect");
        assert_eq!(engine.info().version, "29.1.0");
        assert_eq!(engine.info().id.as_deref(), Some("one"));
        assert_eq!(
            server.await.expect("server"),
            [
                "HEAD /_ping HTTP/1.1",
                "GET /v1.44/version HTTP/1.1",
                "GET /v1.44/info HTTP/1.1",
            ]
        );
    }

    #[test]
    fn podman_is_recognised_by_its_components() {
        let info = info(
            r#"{"Components":[{"Name":"Podman Engine","Version":"6.2.1"},{"Name":"Conmon","Version":"2.2.1"}],
                "Version":"6.2.1","Arch":"amd64"}"#,
        );
        assert_eq!(info.kind, EngineKind::Podman);
        assert_eq!(info.version, "6.2.1");
    }

    #[test]
    fn docker_is_recognised_by_its_components() {
        let info = info(
            r#"{"Platform":{"Name":"Docker Engine - Community"},
                "Components":[{"Name":"Engine","Version":"29.1.0"},{"Name":"containerd","Version":"2.1"}],
                "Version":"29.1.0","Arch":"arm64"}"#,
        );
        assert_eq!(info.kind, EngineKind::Docker);
        assert_eq!(info.arch, "arm64");
    }
}
