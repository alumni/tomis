//! Everything about one container.

use bollard::models::{ContainerInspectResponse, HealthStatusEnum, RestartPolicy};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mount {
    /// A volume's name, or a path on the host.
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Network {
    pub name: String,
    pub address: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerDetails {
    pub id: String,
    pub image: String,
    pub command: String,
    pub created: String,
    /// Empty if it never ran.
    pub started: String,
    /// Empty while it runs.
    pub finished: String,
    /// Only for a container that ran and stopped.
    pub exit_code: Option<i64>,
    /// Why it couldn't start, in the engine's words.
    pub error: String,
    pub health: String,
    pub restart_policy: String,
    pub working_folder: String,
    pub user: String,
    pub environment: Vec<(String, String)>,
    pub mounts: Vec<Mount>,
    pub networks: Vec<Network>,
    /// The engine's full answer, laid out for reading.
    pub json: String,
}

impl From<ContainerInspectResponse> for ContainerDetails {
    fn from(response: ContainerInspectResponse) -> Self {
        let json = serde_json::to_string_pretty(&response).unwrap_or_default();
        let state = response.state.unwrap_or_default();
        let config = response.config.unwrap_or_default();
        let running = state.running.unwrap_or_default();
        let started = moment(state.started_at);
        let finished = moment(state.finished_at);
        let mut networks: Vec<_> = response
            .network_settings
            .and_then(|settings| settings.networks)
            .unwrap_or_default()
            .into_iter()
            .map(|(name, endpoint)| Network {
                name,
                address: endpoint.ip_address.unwrap_or_default(),
            })
            .collect();
        networks.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            id: response.id.unwrap_or_default(),
            image: config.image.unwrap_or_default(),
            command: command_line(
                response
                    .path
                    .into_iter()
                    .chain(response.args.into_iter().flatten()),
            ),
            created: response.created.unwrap_or_default(),
            exit_code: state.exit_code.filter(|_| !running && !finished.is_empty()),
            started,
            finished: if running { String::new() } else { finished },
            error: state.error.unwrap_or_default(),
            health: state
                .health
                .and_then(|health| health.status)
                .filter(|status| {
                    !matches!(status, HealthStatusEnum::EMPTY | HealthStatusEnum::NONE)
                })
                .map(|status| status.to_string())
                .unwrap_or_default(),
            restart_policy: response
                .host_config
                .and_then(|host| host.restart_policy)
                .map(restart_policy)
                .unwrap_or_default(),
            working_folder: config.working_dir.unwrap_or_default(),
            user: config.user.unwrap_or_default(),
            environment: config
                .env
                .unwrap_or_default()
                .into_iter()
                .map(|entry| match entry.split_once('=') {
                    Some((name, value)) => (name.to_owned(), value.to_owned()),
                    None => (entry, String::new()),
                })
                .collect(),
            mounts: response
                .mounts
                .unwrap_or_default()
                .into_iter()
                .map(|mount| Mount {
                    source: mount
                        .name
                        .filter(|name| !name.is_empty())
                        .or(mount.source)
                        .unwrap_or_default(),
                    target: mount.destination.unwrap_or_default(),
                    read_only: mount.rw == Some(false),
                })
                .collect(),
            networks,
            json,
        }
    }
}

/// Engines write the year 1 for something that hasn't happened.
fn moment(time: Option<String>) -> String {
    time.filter(|time| !time.starts_with("0001-"))
        .unwrap_or_default()
}

fn restart_policy(policy: RestartPolicy) -> String {
    let name = policy.name.map(|name| name.to_string()).unwrap_or_default();
    match policy.maximum_retry_count {
        Some(count) if count > 0 => format!("{name} (up to {count} times)"),
        _ if name.is_empty() => "no".to_owned(),
        _ => name,
    }
}

/// Quotes the parts that need it, so that it's clear where each one ends.
fn command_line(parts: impl Iterator<Item = String>) -> String {
    let quoted: Vec<_> = parts
        .map(|part| {
            let plain = |c: char| c.is_alphanumeric() || "-_./:=@%+,".contains(c);
            if !part.is_empty() && part.chars().all(plain) {
                part
            } else {
                format!("'{}'", part.replace('\'', r"'\''"))
            }
        })
        .collect();
    quoted.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(json: &str) -> ContainerDetails {
        serde_json::from_str::<ContainerInspectResponse>(json)
            .expect("valid response")
            .into()
    }

    #[test]
    fn a_running_container() {
        let details = details(
            r#"{"Id":"abc","Path":"sh","Args":["-c","echo it's up"],
                "State":{"Running":true,"ExitCode":0,"StartedAt":"2026-12-30T00:12:44Z",
                         "FinishedAt":"0001-01-01T00:00:00Z","Health":{"Status":"healthy"}},
                "Config":{"Image":"nginx","Env":["A=1=2","EMPTY=","BARE"]},
                "HostConfig":{"RestartPolicy":{"Name":"on-failure","MaximumRetryCount":3}},
                "Mounts":[{"Type":"volume","Name":"data","Source":"/var/lib/x","Destination":"/data","RW":true},
                          {"Type":"bind","Source":"/home/me","Destination":"/src","RW":false}],
                "NetworkSettings":{"Networks":{"b":{"IPAddress":"10.0.0.2"},"a":{}}}}"#,
        );
        assert_eq!(details.command, r"sh -c 'echo it'\''s up'");
        assert_eq!(details.exit_code, None);
        assert_eq!(details.finished, "");
        assert_eq!(details.health, "healthy");
        assert_eq!(details.restart_policy, "on-failure (up to 3 times)");
        let environment = [("A", "1=2"), ("EMPTY", ""), ("BARE", "")];
        assert_eq!(
            details.environment,
            environment.map(|(name, value)| (name.to_owned(), value.to_owned()))
        );
        assert_eq!(details.mounts[0].source, "data");
        assert_eq!(details.mounts[1].source, "/home/me");
        assert!(details.mounts[1].read_only && !details.mounts[0].read_only);
        assert_eq!(details.networks[0].name, "a");
        assert!(details.json.contains("\"nginx\""));
    }

    #[test]
    fn a_stopped_container_has_an_exit_code_but_a_new_one_does_not() {
        let stopped = details(
            r#"{"State":{"Running":false,"ExitCode":3,"StartedAt":"2026-12-30T00:12:44Z",
                         "FinishedAt":"2026-12-30T00:12:45Z"}}"#,
        );
        assert_eq!(stopped.exit_code, Some(3));
        let new = details(
            r#"{"State":{"Running":false,"ExitCode":0,"StartedAt":"0001-01-01T00:00:00Z",
                         "FinishedAt":"0001-01-01T00:00:00Z"}}"#,
        );
        assert_eq!(new.exit_code, None);
        assert_eq!(new.started, "");
    }
}
