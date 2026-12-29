//! Finds the engines installed on this machine.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::future::ready;
use futures::{FutureExt as _, Stream, StreamExt as _, stream};
use serde::Deserialize;

use crate::client::Engine;
use crate::machine;

/// Generous, because a working engine can be slow to say what it is. One that
/// hangs is noticed much sooner.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Where an engine listens.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Endpoint {
    Unix(PathBuf),
    NamedPipe(String),
}

impl Endpoint {
    /// Reads a `DOCKER_HOST` style address. Remote addresses aren't supported.
    pub fn parse(address: &str) -> Option<Self> {
        if let Some(path) = address.strip_prefix("unix://") {
            (!path.is_empty()).then(|| Self::Unix(path.into()))
        } else {
            let path = address.strip_prefix("npipe://")?;
            (!path.is_empty()).then(|| Self::pipe(path))
        }
    }

    /// Windows accepts both kinds of slashes; the HTTP client only one.
    pub(crate) fn pipe(path: &str) -> Self {
        Self::NamedPipe(path.replace('\\', "/"))
    }

    /// The same endpoint with links followed, so two names for one socket
    /// compare equal.
    fn resolved(&self) -> Self {
        match self {
            Self::Unix(path) => {
                Self::Unix(std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
            }
            Self::NamedPipe(path) => Self::NamedPipe(path.to_lowercase()),
        }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(path) => write!(f, "unix://{}", path.display()),
            Self::NamedPipe(path) => write!(f, "npipe://{path}"),
        }
    }
}

/// A place worth looking for an engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub endpoint: Endpoint,
    /// The user pointed at it, so say so when it fails instead of skipping it.
    pub explicit: bool,
}

impl Candidate {
    fn found(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            explicit: false,
        }
    }
}

/// The part of a Docker context's description that matters here.
#[derive(Deserialize)]
struct Context {
    #[serde(rename = "Endpoints")]
    endpoints: ContextEndpoints,
}

#[derive(Deserialize)]
struct ContextEndpoints {
    docker: ContextEndpoint,
}

#[derive(Deserialize)]
struct ContextEndpoint {
    #[serde(rename = "Host")]
    host: String,
}

/// The parts of the environment that discovery reads, so tests can supply
/// their own.
#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub docker_host: Option<String>,
    /// Where the Docker command line keeps its settings.
    pub docker_config: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub runtime_dir: Option<PathBuf>,
}

impl Environment {
    pub fn current() -> Self {
        let home = std::env::home_dir();
        Self {
            docker_host: std::env::var("DOCKER_HOST").ok(),
            docker_config: std::env::var_os("DOCKER_CONFIG")
                .map(PathBuf::from)
                .or_else(|| Some(home.as_ref()?.join(".docker"))),
            home,
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        }
    }

    /// Candidates in order of preference.
    pub fn candidates(&self) -> Vec<Candidate> {
        let explicit = self
            .docker_host
            .as_deref()
            .and_then(Endpoint::parse)
            .map(|endpoint| Candidate {
                endpoint,
                explicit: true,
            });
        let well_known = if cfg!(windows) {
            windows_pipes()
        } else {
            self.unix_sockets()
        };
        let mut seen = HashSet::new();
        explicit
            .into_iter()
            .chain(
                well_known
                    .into_iter()
                    .chain(self.contexts())
                    .map(Candidate::found),
            )
            .filter(|candidate| seen.insert(candidate.endpoint.resolved()))
            .collect()
    }

    /// Local engines that the user or an installer set up as Docker contexts.
    fn contexts(&self) -> Vec<Endpoint> {
        let Some(folder) = &self.docker_config else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(folder.join("contexts/meta")) else {
            return Vec::new();
        };
        let mut endpoints: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let text = std::fs::read_to_string(entry.path().join("meta.json")).ok()?;
                let context: Context = serde_json::from_str(&text).ok()?;
                Endpoint::parse(&context.endpoints.docker.host)
            })
            .collect();
        // Folders come in no particular order.
        endpoints.sort_by_key(ToString::to_string);
        endpoints
    }

    fn unix_sockets(&self) -> Vec<Endpoint> {
        let in_runtime_dir = |name: &str| self.runtime_dir.as_ref().map(|dir| dir.join(name));
        let in_home = |name: &str| self.home.as_ref().map(|dir| dir.join(name));
        [
            in_runtime_dir("podman/podman.sock"),
            in_runtime_dir("docker.sock"),
            in_home(".docker/run/docker.sock"),
            in_home(".docker/desktop/docker.sock"),
            in_home(".local/share/containers/podman/machine/podman.sock"),
            Some("/var/run/docker.sock".into()),
            Some("/run/podman/podman.sock".into()),
        ]
        .into_iter()
        .flatten()
        .map(Endpoint::Unix)
        .collect()
    }
}

fn windows_pipes() -> Vec<Endpoint> {
    [
        "//./pipe/docker_engine",
        "//./pipe/dockerDesktopLinuxEngine",
        "//./pipe/podman-machine-default",
    ]
    .map(|path| Endpoint::NamedPipe(path.to_owned()))
    .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeFailure {
    NotFound,
    PermissionDenied,
    NotResponding,
}

impl ProbeFailure {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotFound => "Nothing is listening there",
            Self::PermissionDenied => "You don't have permission to use it",
            Self::NotResponding => "It isn't responding",
        }
    }
}

/// What was found at a candidate.
#[derive(Clone, Debug)]
pub struct Probe {
    pub endpoint: Endpoint,
    pub result: Result<Engine, ProbeFailure>,
}

/// Tries every candidate at once and yields what it finds in order of
/// preference. Leaves out well-known places with nothing there, and other
/// addresses of an engine that was already found.
pub fn discover(environment: Environment) -> impl Stream<Item = Probe> + Send {
    let well_known = async move { environment.candidates() };
    // Asking Podman takes a moment, so what's already known goes first.
    let machines = async {
        machine::endpoints()
            .await
            // Without an answer there are no machines to show, and the
            // well-known places still work.
            .unwrap_or_default()
            .into_iter()
            .map(Candidate::found)
            .collect()
    };
    let mut endpoints = HashSet::new();
    let mut engines = HashSet::new();
    stream::iter([well_known.boxed(), machines.boxed()])
        .buffered(2)
        .flat_map(stream::iter::<Vec<Candidate>>)
        .filter(move |candidate| ready(endpoints.insert(candidate.endpoint.resolved())))
        .map(|candidate| async move {
            let result = probe(&candidate.endpoint).await;
            let worth_showing = candidate.explicit
                || match result {
                    Err(ProbeFailure::NotFound) => false,
                    // Root's Podman keeps its socket in a folder that others
                    // can't look into, whether or not it runs.
                    Err(ProbeFailure::PermissionDenied) => is_visible(&candidate.endpoint),
                    _ => true,
                };
            worth_showing.then_some(Probe {
                endpoint: candidate.endpoint,
                result,
            })
        })
        .buffered(16)
        .filter_map(ready)
        .filter(move |probe| {
            let id = probe
                .result
                .as_ref()
                .ok()
                .and_then(|engine| engine.info().id.clone());
            ready(id.is_none_or(|id| engines.insert(id)))
        })
}

async fn probe(endpoint: &Endpoint) -> Result<Engine, ProbeFailure> {
    if let Endpoint::Unix(path) = endpoint {
        check_socket(path).await?;
    }
    match tokio::time::timeout(PROBE_TIMEOUT, Engine::connect(endpoint.clone())).await {
        Ok(Ok(engine)) => Ok(engine),
        // A missing pipe only shows up as a failed connection.
        Ok(Err(_)) if matches!(endpoint, Endpoint::NamedPipe(_)) => Err(ProbeFailure::NotFound),
        Ok(Err(_)) | Err(_) => Err(ProbeFailure::NotResponding),
    }
}

fn is_visible(endpoint: &Endpoint) -> bool {
    match endpoint {
        Endpoint::Unix(path) => path.exists(),
        Endpoint::NamedPipe(_) => true,
    }
}

/// Opens the socket directly, because the HTTP client reports a socket it may
/// not read as missing.
#[cfg(unix)]
async fn check_socket(path: &Path) -> Result<(), ProbeFailure> {
    use std::io::ErrorKind;

    match tokio::net::UnixStream::connect(path).await {
        Ok(_) => Ok(()),
        Err(error) => Err(match error.kind() {
            ErrorKind::NotFound => ProbeFailure::NotFound,
            ErrorKind::PermissionDenied => ProbeFailure::PermissionDenied,
            _ => ProbeFailure::NotResponding,
        }),
    }
}

#[cfg(not(unix))]
async fn check_socket(_: &Path) -> Result<(), ProbeFailure> {
    Err(ProbeFailure::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_parsed() {
        assert_eq!(
            Endpoint::parse("unix:///run/docker.sock"),
            Some(Endpoint::Unix("/run/docker.sock".into()))
        );
        assert_eq!(
            Endpoint::parse(r"npipe://\\.\pipe\docker_engine"),
            Some(Endpoint::NamedPipe("//./pipe/docker_engine".into()))
        );
        assert_eq!(Endpoint::parse("ssh://host"), None);
        assert_eq!(Endpoint::parse("tcp://127.0.0.1:2375"), None);
        assert_eq!(Endpoint::parse("unix://"), None);
    }

    #[test]
    fn docker_host_comes_first() {
        let environment = Environment {
            docker_host: Some("unix:///custom.sock".into()),
            ..Default::default()
        };
        let first = &environment.candidates()[0];
        assert_eq!(first.endpoint, Endpoint::Unix("/custom.sock".into()));
        assert!(first.explicit);
    }

    #[test]
    fn local_docker_contexts_are_used() {
        let config = tempfile::tempdir().expect("temp dir");
        let add = |name: &str, text: &str| {
            let folder = config.path().join("contexts/meta").join(name);
            std::fs::create_dir_all(&folder).expect("create dir");
            std::fs::write(folder.join("meta.json"), text).expect("write");
        };
        let context = |host: &str| {
            format!(
                r#"{{"Name":"x","Metadata":{{}},"Endpoints":{{"docker":{{"Host":"{host}"}}}}}}"#
            )
        };
        add("local", &context("unix:///opt/engine.sock"));
        add("remote", &context("ssh://me@server"));
        add("broken", "not json");
        let environment = Environment {
            docker_config: Some(config.path().into()),
            ..Default::default()
        };
        assert_eq!(
            environment.contexts(),
            [Endpoint::Unix("/opt/engine.sock".into())]
        );
        assert_eq!(Environment::default().contexts(), []);
    }

    #[cfg(unix)]
    mod sockets {
        use super::*;
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        use std::os::unix::net::UnixListener;

        #[test]
        fn a_link_to_a_known_socket_is_the_same_engine() {
            let dir = tempfile::tempdir().expect("temp dir");
            let real = dir.path().join("podman/podman.sock");
            std::fs::create_dir(dir.path().join("podman")).expect("create dir");
            let _listener = UnixListener::bind(&real).expect("bind");
            symlink(&real, dir.path().join("docker.sock")).expect("link");

            let environment = Environment {
                runtime_dir: Some(dir.path().into()),
                ..Default::default()
            };
            let ours: Vec<_> = environment
                .candidates()
                .into_iter()
                .filter(|candidate| {
                    matches!(&candidate.endpoint, Endpoint::Unix(path) if path.starts_with(dir.path()))
                })
                .collect();
            assert_eq!(ours.len(), 1);
        }

        #[tokio::test]
        async fn failures_say_what_is_wrong() {
            let dir = tempfile::tempdir().expect("temp dir");
            let missing = dir.path().join("missing.sock");
            assert_eq!(check_socket(&missing).await, Err(ProbeFailure::NotFound));

            let stale = dir.path().join("stale.sock");
            drop(UnixListener::bind(&stale).expect("bind"));
            assert_eq!(check_socket(&stale).await, Err(ProbeFailure::NotResponding));

            let forbidden = dir.path().join("forbidden.sock");
            let _listener = UnixListener::bind(&forbidden).expect("bind");
            let no_access = std::fs::Permissions::from_mode(0o000);
            std::fs::set_permissions(&forbidden, no_access).expect("chmod");
            // Root ignores permissions, as in some CI containers.
            let result = check_socket(&forbidden).await;
            assert!(matches!(
                result,
                Err(ProbeFailure::PermissionDenied) | Ok(())
            ));
        }

        #[tokio::test]
        async fn sockets_that_cannot_be_seen_are_left_out() {
            let dir = tempfile::tempdir().expect("temp dir");
            let folder = dir.path().join("podman");
            std::fs::create_dir(&folder).expect("create dir");
            let _listener = UnixListener::bind(folder.join("podman.sock")).expect("bind");
            let allow = |mode| {
                let permissions = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(&folder, permissions).expect("chmod");
            };
            allow(0o000);
            // Root can look into any folder, as in some CI containers.
            let hidden = std::fs::read_dir(&folder).is_err();
            let environment = Environment {
                runtime_dir: Some(dir.path().into()),
                ..Default::default()
            };
            let found: Vec<_> = discover(environment).collect().await;
            allow(0o700);
            if hidden {
                assert!(found.iter().all(|probe| {
                    !matches!(&probe.endpoint, Endpoint::Unix(path) if path.starts_with(dir.path()))
                }));
            }
        }
    }
}
