//! What to try when no engine works.

use crate::discovery::{Endpoint, ProbeFailure};
use crate::process;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub text: &'static str,
    /// What to type in a terminal, if that's what it takes.
    pub command: Option<&'static str>,
}

/// Which tools are on this machine, so tests can say so themselves.
struct Installed {
    docker: bool,
    podman: bool,
}

/// Suggests how to get an engine running, given what discovery found.
pub fn advice<'a>(failures: impl IntoIterator<Item = (&'a Endpoint, ProbeFailure)>) -> Vec<Advice> {
    let installed = Installed {
        // On Linux `docker` is often Podman under another name.
        docker: process::find(if cfg!(target_os = "linux") {
            "dockerd"
        } else {
            "docker"
        })
        .is_some(),
        podman: process::find("podman").is_some(),
    };
    let refused = failures
        .into_iter()
        .any(|(_, failure)| failure == ProbeFailure::PermissionDenied);
    if cfg!(target_os = "linux") {
        on_linux(&installed, refused)
    } else {
        elsewhere(&installed)
    }
}

fn on_linux(installed: &Installed, refused: bool) -> Vec<Advice> {
    let mut advice = Vec::new();
    if installed.podman {
        advice.push(Advice {
            text: "Podman is installed, but apps can't reach it. Start its socket:",
            command: Some("systemctl --user restart podman.socket"),
        });
    }
    if refused {
        advice.push(Advice {
            text: "An engine is running, but your account may not use it. For Docker, join its \
                   group and sign in again. Members of the group control the whole machine.",
            command: Some("sudo usermod -aG docker \"$USER\""),
        });
    } else if installed.docker {
        advice.push(Advice {
            text: "Docker is installed, but it isn't running. Start it:",
            command: Some("sudo systemctl start docker"),
        });
    }
    or_install(advice)
}

fn elsewhere(installed: &Installed) -> Vec<Advice> {
    let mut advice = Vec::new();
    if installed.podman {
        advice.push(Advice {
            text: "Podman is installed, but its machine isn't running. Start it:",
            command: Some("podman machine start"),
        });
    }
    if installed.docker {
        advice.push(Advice {
            text: "Docker is installed, but it isn't running. Start Docker Desktop.",
            command: None,
        });
    }
    or_install(advice)
}

fn or_install(advice: Vec<Advice>) -> Vec<Advice> {
    if advice.is_empty() {
        vec![Advice {
            text: "Neither Docker nor Podman was found. Install one of them first.",
            command: None,
        }]
    } else {
        advice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(advice: &[Advice]) -> Vec<&str> {
        advice.iter().filter_map(|advice| advice.command).collect()
    }

    #[test]
    fn suggests_starting_what_is_installed() {
        let podman = Installed {
            docker: false,
            podman: true,
        };
        assert_eq!(
            commands(&on_linux(&podman, false)),
            ["systemctl --user restart podman.socket"]
        );
        assert_eq!(commands(&elsewhere(&podman)), ["podman machine start"]);
    }

    #[test]
    fn a_running_docker_that_refuses_is_not_started_again() {
        let docker = Installed {
            docker: true,
            podman: false,
        };
        assert_eq!(
            commands(&on_linux(&docker, true)),
            ["sudo usermod -aG docker \"$USER\""]
        );
        assert_eq!(
            commands(&on_linux(&docker, false)),
            ["sudo systemctl start docker"]
        );
    }

    #[test]
    fn suggests_installing_when_there_is_nothing() {
        let nothing = Installed {
            docker: false,
            podman: false,
        };
        assert_eq!(on_linux(&nothing, false).len(), 1);
        assert_eq!(elsewhere(&nothing), on_linux(&nothing, false));
    }
}
