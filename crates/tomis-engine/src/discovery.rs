//! Finds the engines installed on this machine.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::future::join_all;

use crate::client::Engine;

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
            (!path.is_empty()).then(|| Self::NamedPipe(path.replace('\\', "/")))
        }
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

/// The parts of the environment that discovery reads, so tests can supply
/// their own.
#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub docker_host: Option<String>,
    pub home: Option<PathBuf>,
    pub runtime_dir: Option<PathBuf>,
}

impl Environment {
    pub fn current() -> Self {
        Self {
            docker_host: std::env::var("DOCKER_HOST").ok(),
            home: std::env::home_dir(),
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
            .chain(well_known.into_iter().map(|endpoint| Candidate {
                endpoint,
                explicit: false,
            }))
            .filter(|candidate| seen.insert(candidate.endpoint.resolved()))
            .collect()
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
#[derive(Debug)]
pub struct Probe {
    pub endpoint: Endpoint,
    pub result: Result<Engine, ProbeFailure>,
}

/// Tries every candidate at once. Working engines come first, each group in
/// order of preference. Well-known places with nothing there are left out.
pub async fn discover(environment: &Environment) -> Vec<Probe> {
    let candidates = environment.candidates();
    let mut probes: Vec<_> = join_all(candidates.into_iter().map(async |candidate| {
        let result = probe(&candidate.endpoint).await;
        let worth_showing = candidate.explicit || !matches!(result, Err(ProbeFailure::NotFound));
        worth_showing.then_some(Probe {
            endpoint: candidate.endpoint,
            result,
        })
    }))
    .await
    .into_iter()
    .flatten()
    .collect();
    probes.sort_by_key(|probe| probe.result.is_err());
    probes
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
    }
}
