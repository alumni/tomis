//! Pods: groups of containers that Podman runs together.

use hyper::Method;
use jiff::Timestamp;
use serde::Deserialize;

use crate::client::{ContainerAction, Engine, EngineKind};
use crate::libpod;
use crate::model::ContainerState;
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pod {
    pub id: String,
    pub name: String,
    pub state: PodState,
    pub created: i64,
    /// Without the one that only holds the pod together.
    pub containers: Vec<Member>,
    /// The one that only holds the pod together. Empty if there is none.
    pub infra_id: String,
}

impl Pod {
    /// Whether a container is in it, be it the one that holds it together.
    pub fn has(&self, container: &str) -> bool {
        self.infra_id == container || self.containers.iter().any(|member| member.id == container)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PodState {
    Running,
    /// Some of its containers run and some don't.
    Degraded,
    Paused,
    Created,
    Stopped,
    Unknown,
}

impl PodState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Degraded => "Partly running",
            Self::Paused => "Paused",
            Self::Created => "Created",
            Self::Stopped => "Stopped",
            Self::Unknown => "Unknown",
        }
    }

    /// Whether something in it runs.
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running | Self::Degraded | Self::Paused)
    }

    /// Whether an action makes sense for the pod as a whole.
    pub fn allows(self, action: ContainerAction) -> bool {
        match (self, action) {
            // Brings back the containers that stopped.
            (Self::Degraded, ContainerAction::Start) => true,
            (_, action) => action.applies_to(match self {
                Self::Running | Self::Degraded => ContainerState::Running,
                Self::Paused => ContainerState::Paused,
                Self::Created => ContainerState::Created,
                Self::Stopped => ContainerState::Exited,
                Self::Unknown => ContainerState::Unknown,
            }),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listed {
    id: String,
    name: String,
    status: String,
    #[serde(default)]
    created: String,
    #[serde(default)]
    infra_id: String,
    containers: Option<Vec<ListedMember>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedMember {
    id: String,
    /// One name, though the field says otherwise.
    names: String,
}

impl From<Listed> for Pod {
    fn from(pod: Listed) -> Self {
        let infra_id = pod.infra_id;
        let mut containers: Vec<_> = pod
            .containers
            .unwrap_or_default()
            .into_iter()
            .filter(|member| member.id != infra_id)
            .map(|member| Member {
                id: member.id,
                name: member.names,
            })
            .collect();
        containers.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            id: pod.id,
            name: pod.name,
            state: match pod.status.as_str() {
                "Running" => PodState::Running,
                "Degraded" => PodState::Degraded,
                "Paused" => PodState::Paused,
                "Created" => PodState::Created,
                "Stopped" | "Exited" | "Dead" => PodState::Stopped,
                _ => PodState::Unknown,
            },
            created: pod
                .created
                .parse::<Timestamp>()
                .map_or(0, |time| time.as_second()),
            containers,
            infra_id,
        }
    }
}

fn parse(json: &[u8]) -> Result<Vec<Pod>> {
    let pods: Option<Vec<Listed>> = serde_json::from_slice(json)
        .map_err(|error| Error::Tool(format!("Podman gave an unexpected answer: {error}")))?;
    Ok(pods
        .unwrap_or_default()
        .into_iter()
        .map(Pod::from)
        .collect())
}

impl Engine {
    /// Always empty with Docker, which has none.
    pub async fn pods(&self) -> Result<Vec<Pod>> {
        if self.info().kind != EngineKind::Podman {
            return Ok(Vec::new());
        }
        parse(&libpod::request(self.endpoint(), Method::GET, "/pods/json", None).await?)
    }

    pub async fn run_pod_action(&self, pod: &str, action: ContainerAction) -> Result<()> {
        let verb = match action {
            ContainerAction::Start => "start",
            ContainerAction::Stop => "stop",
            ContainerAction::Restart => "restart",
            ContainerAction::Pause => "pause",
            ContainerAction::Resume => "unpause",
            ContainerAction::Kill => "kill",
        };
        let path = format!("/pods/{}/{verb}", libpod::escape(pod));
        libpod::request(self.endpoint(), Method::POST, &path, None).await?;
        Ok(())
    }

    /// Removes a pod with all of its containers, running or not.
    pub async fn remove_pod(&self, pod: &str) -> Result<()> {
        let path = format!("/pods/{}?force=true", libpod::escape(pod));
        libpod::request(self.endpoint(), Method::DELETE, &path, None).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_container_that_holds_a_pod_together_is_left_out() {
        let pods = parse(
            br#"[{"Cgroup":"user.slice","Containers":[
                    {"Id":"d529","Names":"4673-infra","Status":"running","RestartCount":0},
                    {"Id":"19c3","Names":"web","Status":"running","RestartCount":0},
                    {"Id":"20d4","Names":"db","Status":"exited","RestartCount":0}],
                "Created":"2026-12-30T09:39:22.185585098+01:00","Id":"4673","InfraId":"d529",
                "Name":"shop","Networks":[],"Status":"Degraded","Labels":{}}]"#,
        )
        .expect("valid");
        let [pod] = pods.as_slice() else {
            panic!("one pod, not {pods:?}");
        };
        assert_eq!(pod.state, PodState::Degraded);
        assert_eq!(pod.created, 1_798_619_962);
        let names: Vec<_> = pod.containers.iter().map(|member| &member.name).collect();
        assert_eq!(names, ["db", "web"]);
        assert!(pod.has("d529") && pod.has("19c3") && !pod.has("4673"));
    }

    #[test]
    fn no_pods_can_come_in_two_ways() {
        assert_eq!(parse(b"[]").expect("valid"), []);
        assert_eq!(parse(b"null").expect("valid"), []);
        assert!(parse(b"oops").is_err());
    }

    #[test]
    fn actions_depend_on_the_state() {
        use ContainerAction as Action;
        assert!(PodState::Degraded.allows(Action::Start));
        assert!(PodState::Degraded.allows(Action::Stop));
        assert!(!PodState::Running.allows(Action::Start));
        assert!(PodState::Stopped.allows(Action::Start));
        assert!(PodState::Paused.allows(Action::Resume));
        assert!(!PodState::Created.allows(Action::Stop));
    }
}
