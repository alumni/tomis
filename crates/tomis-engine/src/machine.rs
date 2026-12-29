//! Podman machines: the virtual machines that run Podman on macOS and Windows.

use std::time::Duration;

use serde::Deserialize;

use crate::discovery::Endpoint;
use crate::{Error, Result, process};

const QUERY_LIMIT: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listed {
    name: String,
    running: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Inspected {
    connection_info: ConnectionInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ConnectionInfo {
    podman_socket: Option<Address>,
    podman_pipe: Option<Address>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Address {
    path: String,
}

/// Where the running machines listen. Empty without Podman or machines.
pub async fn endpoints() -> Result<Vec<Endpoint>> {
    let Some(podman) = process::find("podman") else {
        return Ok(Vec::new());
    };
    let list = process::output(
        &podman,
        &["machine", "list", "--format", "json"],
        QUERY_LIMIT,
    )
    .await?;
    let running = running_machines(&list)?;
    if running.is_empty() {
        return Ok(Vec::new());
    }
    let mut arguments = vec!["machine", "inspect"];
    arguments.extend(running.iter().map(String::as_str));
    let inspected = process::output(&podman, &arguments, QUERY_LIMIT).await?;
    parse_endpoints(&inspected)
}

fn running_machines(json: &str) -> Result<Vec<String>> {
    let machines: Vec<Listed> = serde_json::from_str(json).map_err(unexpected)?;
    Ok(machines
        .into_iter()
        .filter(|machine| machine.running)
        // The list marks the default machine with an asterisk.
        .map(|machine| machine.name.trim_end_matches('*').to_owned())
        .collect())
}

fn parse_endpoints(json: &str) -> Result<Vec<Endpoint>> {
    let machines: Vec<Inspected> = serde_json::from_str(json).map_err(unexpected)?;
    Ok(machines
        .into_iter()
        .filter_map(|machine| {
            let info = machine.connection_info;
            if cfg!(windows) {
                let path = info.podman_pipe?.path;
                (!path.is_empty()).then(|| Endpoint::pipe(&path))
            } else {
                let path = info.podman_socket?.path;
                (!path.is_empty()).then(|| Endpoint::Unix(path.into()))
            }
        })
        .collect())
}

fn unexpected(error: serde_json::Error) -> Error {
    Error::Tool(format!("Podman gave an unexpected answer: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_running_machines_are_asked_about() {
        let json = r#"[{"Name":"podman-machine-default*","Running":true,"VMType":"wsl"},
                       {"Name":"other","Running":false}]"#;
        assert_eq!(
            running_machines(json).expect("valid"),
            ["podman-machine-default"]
        );
        assert!(running_machines("[]").expect("valid").is_empty());
        assert!(running_machines("oops").is_err());
    }

    #[test]
    fn the_address_for_this_system_is_used() {
        let json = r#"[{"ConnectionInfo":{
                "PodmanSocket":{"Path":"/var/folders/x/podman-machine-default-api.sock"},
                "PodmanPipe":{"Path":"\\\\.\\pipe\\podman-machine-default"}}},
            {"ConnectionInfo":{"PodmanSocket":null,"PodmanPipe":null}}]"#;
        let expected = if cfg!(windows) {
            Endpoint::NamedPipe("//./pipe/podman-machine-default".into())
        } else {
            Endpoint::Unix("/var/folders/x/podman-machine-default-api.sock".into())
        };
        assert_eq!(parse_endpoints(json).expect("valid"), [expected]);
    }
}
