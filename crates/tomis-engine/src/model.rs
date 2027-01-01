//! What the UI shows, with the differences between engines smoothed out.

use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;

use crate::compose::Membership;
use bollard::models::{ContainerSummary, ContainerSummaryStateEnum, PortSummary};

pub const COMPOSE_PROJECT_LABEL: &str = "com.docker.compose.project";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContainerState {
    Running,
    Paused,
    Restarting,
    Created,
    Stopping,
    Exited,
    Dead,
    Unknown,
}

impl ContainerState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Paused => "Paused",
            Self::Restarting => "Restarting",
            Self::Created => "Created",
            Self::Stopping => "Stopping",
            Self::Exited => "Exited",
            Self::Dead => "Dead",
            Self::Unknown => "Unknown",
        }
    }

    pub fn is_running(self) -> bool {
        self == Self::Running
    }
}

impl From<ContainerSummaryStateEnum> for ContainerState {
    fn from(state: ContainerSummaryStateEnum) -> Self {
        use ContainerSummaryStateEnum as S;
        match state {
            S::RUNNING => Self::Running,
            S::PAUSED => Self::Paused,
            S::RESTARTING => Self::Restarting,
            S::CREATED => Self::Created,
            S::STOPPING | S::REMOVING => Self::Stopping,
            S::EXITED | S::STOPPED => Self::Exited,
            S::DEAD => Self::Dead,
            _ => Self::Unknown,
        }
    }
}

/// A published or exposed port. Ordered so that published ports come first.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Port {
    pub host: Option<u16>,
    pub container: u16,
    pub protocol: String,
    /// Where it's published, unless that's this computer or everywhere.
    pub address: Option<IpAddr>,
}

impl Port {
    /// Where a browser finds it, if there's any chance that it does.
    pub fn url(&self) -> Option<String> {
        let port = self.host.filter(|_| self.protocol == "tcp")?;
        let scheme = if self.container == 443 {
            "https"
        } else {
            "http"
        };
        Some(match self.address {
            None => format!("{scheme}://localhost:{port}"),
            Some(IpAddr::V6(address)) => format!("{scheme}://[{address}]:{port}"),
            Some(address) => format!("{scheme}://{address}:{port}"),
        })
    }
}

impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(host) = self.host {
            match self.address {
                None => {}
                Some(IpAddr::V6(address)) => write!(f, "[{address}]:")?,
                Some(address) => write!(f, "{address}:")?,
            }
            write!(f, "{host}→")?;
        }
        write!(f, "{}", self.container)?;
        if self.protocol != "tcp" {
            write!(f, "/{}", self.protocol)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: ContainerState,
    /// The engine's own wording, such as "Up 3 hours".
    pub status: String,
    pub ports: Vec<Port>,
    pub created: i64,
    pub compose: Option<Membership>,
    pub image_id: String,
    pub volumes: Vec<String>,
    pub networks: Vec<String>,
}

impl Container {
    pub fn ports_label(&self) -> String {
        let ports: Vec<_> = self.ports.iter().map(ToString::to_string).collect();
        ports.join(", ")
    }
}

impl From<ContainerSummary> for Container {
    fn from(summary: ContainerSummary) -> Self {
        let id = summary.id.unwrap_or_default();
        let name = summary
            .names
            .unwrap_or_default()
            .into_iter()
            .map(|name| name.trim_start_matches('/').to_owned())
            // Legacy links show up as "other/alias"; the real name has no slash.
            .find(|name| !name.is_empty() && !name.contains('/'))
            .unwrap_or_else(|| short_id(&id).to_owned());
        let status = summary.status.unwrap_or_default();
        let state = summary
            .state
            .map_or(ContainerState::Unknown, ContainerState::from);
        Self {
            name,
            image: summary.image.unwrap_or_default(),
            // Podman says it's still running and only words the status differently.
            state: if status == "Stopping" {
                ContainerState::Stopping
            } else {
                state
            },
            status,
            ports: ports(summary.ports.unwrap_or_default()),
            created: summary.created.unwrap_or_default(),
            image_id: summary.image_id.unwrap_or_default(),
            volumes: summary
                .mounts
                .unwrap_or_default()
                .into_iter()
                .filter_map(|mount| mount.name.filter(|name| !name.is_empty()))
                .collect(),
            networks: summary
                .network_settings
                .and_then(|settings| settings.networks)
                .map(|networks| {
                    let mut names: Vec<_> = networks.into_keys().collect();
                    // They come in no particular order.
                    names.sort();
                    names
                })
                .unwrap_or_default(),
            compose: summary.labels.as_ref().and_then(Membership::from_labels),
            id,
        }
    }
}

/// Docker lists a port once per address family, so the same mapping can
/// appear twice.
fn ports(ports: Vec<PortSummary>) -> Vec<Port> {
    let unique: BTreeSet<_> = ports
        .into_iter()
        .map(|port| Port {
            host: port.public_port,
            container: port.private_port,
            protocol: port
                .typ
                .map_or_else(|| "tcp".to_owned(), |kind| kind.to_string()),
            address: port
                .ip
                .and_then(|address| address.parse().ok())
                .filter(|address: &IpAddr| !address.is_unspecified() && !address.is_loopback()),
        })
        .collect();
    let mut ports: Vec<_> = unique.into_iter().collect();
    ports.sort_by_key(|port| (port.host.is_none(), port.host, port.container));
    ports
}

pub fn short_id(id: &str) -> &str {
    let id = id.strip_prefix("sha256:").unwrap_or(id);
    id.get(..12).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(json: &str) -> Container {
        serde_json::from_str::<ContainerSummary>(json)
            .expect("valid summary")
            .into()
    }

    #[test]
    fn docker_ports_are_listed_once_with_published_first() {
        let container = container(
            r#"{"Id":"abc","Names":["/web"],"Image":"nginx","State":"running","Status":"Up 2 hours",
                "Ports":[{"PrivatePort":443,"Type":"tcp"},
                         {"IP":"0.0.0.0","PrivatePort":80,"PublicPort":8080,"Type":"tcp"},
                         {"IP":"::","PrivatePort":80,"PublicPort":8080,"Type":"tcp"},
                         {"IP":"0.0.0.0","PrivatePort":53,"PublicPort":5353,"Type":"udp"}],
                "Labels":{"com.docker.compose.project":"shop"}}"#,
        );
        assert_eq!(container.name, "web");
        assert_eq!(container.ports_label(), "5353→53/udp, 8080→80, 443");
        let project = container.compose.as_ref().map(|compose| &*compose.project);
        assert_eq!(project, Some("shop"));
        assert!(container.state.is_running());
    }

    #[test]
    fn published_ports_lead_to_an_address() {
        let container = container(
            r#"{"Id":"abc","Ports":[
                {"IP":"0.0.0.0","PrivatePort":80,"PublicPort":8080,"Type":"tcp"},
                {"IP":"::","PrivatePort":80,"PublicPort":8080,"Type":"tcp"},
                {"IP":"127.0.0.1","PrivatePort":443,"PublicPort":8443,"Type":"tcp"},
                {"IP":"192.168.1.5","PrivatePort":80,"PublicPort":8444,"Type":"tcp"},
                {"IP":"fd00::1","PrivatePort":80,"PublicPort":8445,"Type":"tcp"},
                {"IP":"0.0.0.0","PrivatePort":53,"PublicPort":9000,"Type":"udp"},
                {"PrivatePort":9001,"Type":"tcp"}]}"#,
        );
        let urls: Vec<_> = container.ports.iter().map(Port::url).collect();
        let urls: Vec<_> = urls.iter().map(Option::as_deref).collect();
        assert_eq!(
            urls,
            [
                Some("http://localhost:8080"),
                Some("https://localhost:8443"),
                Some("http://192.168.1.5:8444"),
                Some("http://[fd00::1]:8445"),
                None,
                None
            ]
        );
        assert_eq!(container.ports[2].to_string(), "192.168.1.5:8444→80");
    }

    #[test]
    fn podman_containers_that_are_stopping_say_so() {
        let container = container(r#"{"Id":"abc","State":"running","Status":"Stopping"}"#);
        assert_eq!(container.state, ContainerState::Stopping);
    }

    #[test]
    fn a_link_alias_is_not_taken_for_the_name() {
        let container = container(r#"{"Id":"abc","Names":["/app/db","/db"]}"#);
        assert_eq!(container.name, "db");
    }

    #[test]
    fn a_nameless_container_shows_its_short_id() {
        let container = container(r#"{"Id":"0123456789abcdef","Names":[]}"#);
        assert_eq!(container.name, "0123456789ab");
        assert_eq!(container.state, ContainerState::Unknown);
    }

    #[test]
    fn short_ids_drop_the_digest_prefix() {
        assert_eq!(short_id("sha256:0123456789abcdef"), "0123456789ab");
        assert_eq!(short_id("abc"), "abc");
    }
}
