//! A connection to one engine.

use std::collections::HashMap;
use std::pin::Pin;
use std::time::Duration;

use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use bollard::models::SystemVersion;
use bollard::query_parameters::{EventsOptionsBuilder, ListContainersOptionsBuilder};
use bollard::{API_DEFAULT_VERSION, ClientVersion, Docker};
use futures::{Stream, StreamExt as _, TryStreamExt as _};
use tokio::io::AsyncWrite;

use crate::discovery::Endpoint;
use crate::model::Container;
use crate::{Error, Result};

const TIMEOUT_SECONDS: u64 = 120;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineInfo {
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
        let info = docker.version().await?.into();
        Ok(Self {
            docker,
            endpoint,
            info,
        })
    }

    pub fn info(&self) -> &EngineInfo {
        &self.info
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub async fn containers(&self) -> Result<Vec<Container>> {
        let options = ListContainersOptionsBuilder::default().all(true).build();
        let summaries = self.docker.list_containers(Some(options)).await?;
        Ok(summaries.into_iter().map(Container::from).collect())
    }

    /// Yields whenever containers changed. Ends when the connection is lost.
    pub fn container_changes(&self) -> impl Stream<Item = Result<()>> + Send + use<> {
        let filters = HashMap::from([("type".to_owned(), vec!["container".to_owned()])]);
        let options = EventsOptionsBuilder::default().filters(&filters).build();
        self.docker
            .events(Some(options))
            .map_ok(|_| ())
            .map_err(Error::from)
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
        match self.docker.start_exec(&exec.id, Some(options)).await? {
            StartExecResults::Attached { output, input } => Ok(ExecSession {
                output: output
                    .map(|chunk| chunk.map(LogOutput::into_bytes).map_err(Error::from))
                    .map_ok(|bytes| bytes.to_vec())
                    .boxed(),
                input,
                resizer: ExecResizer {
                    docker: self.docker.clone(),
                    id: exec.id,
                },
            }),
            StartExecResults::Detached => Err(Error::NoShell),
        }
    }
}

/// An interactive process inside a container.
pub struct ExecSession {
    pub output: Pin<Box<dyn Stream<Item = Result<Vec<u8>>> + Send>>,
    pub input: Pin<Box<dyn AsyncWrite + Send>>,
    pub resizer: ExecResizer,
}

#[derive(Clone)]
pub struct ExecResizer {
    docker: Docker,
    id: String,
}

impl ExecResizer {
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
            for body in ["", r#"{"Version":"29.1.0","ApiVersion":"1.44"}"#] {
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
        assert_eq!(
            server.await.expect("server"),
            ["HEAD /_ping HTTP/1.1", "GET /v1.44/version HTTP/1.1"]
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
