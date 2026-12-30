//! Podman machines: the virtual machines that run Podman on macOS and Windows.

use std::time::Duration;

use serde::Deserialize;

use futures::{Stream, StreamExt as _, stream};

use crate::discovery::Endpoint;
use crate::{Error, Result, create, process};

const QUERY_LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub name: String,
    pub state: MachineState,
    /// Used when no other is named.
    pub is_default: bool,
    pub cpus: u64,
    /// In bytes, like the disk's size.
    pub memory: u64,
    pub disk: u64,
    /// What runs it, such as "wsl" or "applehv".
    pub provider: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MachineState {
    Running,
    Starting,
    Stopped,
}

impl MachineState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Starting => "Starting",
            Self::Stopped => "Stopped",
        }
    }
}

/// Something to do with a machine, by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineAction {
    Create(NewMachine),
    Start(String),
    Stop(String),
    /// With everything on it: containers, images and volumes.
    Remove(String),
}

/// A machine that can be created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMachine {
    name: String,
    cpus: Option<u32>,
    memory_mib: Option<u64>,
    disk_gib: Option<u64>,
    with_root: bool,
}

/// A machine as typed by the user. Podman decides what's left empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineDraft {
    pub name: String,
    pub cpus: String,
    pub memory: String,
    pub disk: String,
    /// Whether containers may act as the machine's administrator.
    pub with_root: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MachineField {
    Name,
    Cpus,
    Memory,
    Disk,
}

impl MachineDraft {
    /// Everything that's wrong with it, or the machine it describes.
    pub fn check(&self) -> std::result::Result<NewMachine, Vec<(MachineField, &'static str)>> {
        let mut problems = Vec::new();
        let name = self.name.trim();
        if !create::is_name(name) {
            problems.push((
                MachineField::Name,
                "Use letters, digits, dots, dashes and underscores",
            ));
        }
        let mut number = |field, text: &str, unit: u64, least: u64, problem| {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            let amount = if unit == 1 {
                text.parse().ok()
            } else {
                create::memory(text).ok().map(|bytes| bytes / unit)
            };
            let amount = amount.filter(|amount| (least..=1 << 30).contains(amount));
            if amount.is_none() {
                problems.push((field, problem));
            }
            amount
        };
        let cpus = number(MachineField::Cpus, &self.cpus, 1, 1, "A whole number");
        let memory_mib = number(
            MachineField::Memory,
            &self.memory,
            1 << 20,
            512,
            "At least 512m, for example 4g",
        );
        let disk_gib = number(
            MachineField::Disk,
            &self.disk,
            1 << 30,
            10,
            "At least 10g, for example 100g",
        );
        if problems.is_empty() {
            Ok(NewMachine {
                name: name.to_owned(),
                cpus: cpus.map(|cpus| cpus as u32),
                memory_mib,
                disk_gib,
                with_root: self.with_root,
            })
        } else {
            Err(problems)
        }
    }
}

impl MachineAction {
    pub fn machine(&self) -> &str {
        match self {
            Self::Create(machine) => &machine.name,
            Self::Start(name) | Self::Stop(name) | Self::Remove(name) => name,
        }
    }

    fn arguments(&self) -> Vec<String> {
        let mut arguments = vec!["machine".to_owned()];
        let mut add = |argument: &str| arguments.push(argument.to_owned());
        match self {
            Self::Create(machine) => {
                add("init");
                let mut option = |name: &str, value: Option<u64>| {
                    if let Some(value) = value {
                        add(name);
                        add(&value.to_string());
                    }
                };
                option("--cpus", machine.cpus.map(u64::from));
                option("--memory", machine.memory_mib);
                option("--disk-size", machine.disk_gib);
                if machine.with_root {
                    add("--rootful");
                }
            }
            Self::Start(_) => add("start"),
            Self::Stop(_) => add("stop"),
            // Without this it asks, and nobody would be there to answer.
            Self::Remove(_) => {
                add("rm");
                add("--force");
            }
        }
        add(self.machine());
        arguments
    }
}

/// Runs an action and yields what Podman says about it. Ends with an error if
/// it fails. Creating a machine downloads its system first.
pub fn run(action: &MachineAction) -> impl Stream<Item = Result<String>> + Send + use<> {
    let Some(podman) = process::find("podman") else {
        let error = Error::Tool("Podman isn't installed".to_owned());
        return stream::iter([Err(error)]).left_stream();
    };
    let mut command = process::command(&podman);
    command.args(action.arguments());
    process::lines(command).right_stream()
}

/// The machines on this computer, or `None` without Podman.
pub async fn list() -> Result<Option<Vec<Machine>>> {
    let Some(podman) = process::find("podman") else {
        return Ok(None);
    };
    let arguments = ["machine", "list", "--format", "json"];
    let list = process::output(&podman, &arguments, QUERY_LIMIT).await?;
    parse(&list).map(Some)
}

/// Whether Podman needs a machine here. On Linux it doesn't.
pub const NEEDED: bool = cfg!(any(windows, target_os = "macos"));

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listed {
    name: String,
    running: bool,
    #[serde(default)]
    starting: bool,
    #[serde(default)]
    default: bool,
    #[serde(default, rename = "CPUs")]
    cpus: u64,
    /// Numbers in quotes.
    #[serde(default)]
    memory: String,
    #[serde(default)]
    disk_size: String,
    #[serde(default, rename = "VMType")]
    provider: String,
}

impl From<Listed> for Machine {
    fn from(machine: Listed) -> Self {
        // Some versions mark the default one with an asterisk.
        let name = machine.name.trim_end_matches('*');
        Self {
            is_default: machine.default || name != machine.name,
            name: name.to_owned(),
            state: if machine.starting {
                MachineState::Starting
            } else if machine.running {
                MachineState::Running
            } else {
                MachineState::Stopped
            },
            cpus: machine.cpus,
            memory: machine.memory.parse().unwrap_or_default(),
            disk: machine.disk_size.parse().unwrap_or_default(),
            provider: machine.provider,
        }
    }
}

fn parse(json: &str) -> Result<Vec<Machine>> {
    let machines: Vec<Listed> = serde_json::from_str(json).map_err(unexpected)?;
    Ok(machines.into_iter().map(Machine::from).collect())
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
    let machines = parse(json)?.into_iter();
    let running = machines.filter(|machine| machine.state == MachineState::Running);
    Ok(running.map(|machine| machine.name).collect())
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
    fn machines_are_listed_with_their_size() {
        let json = r#"[{"Name":"podman-machine-default","Default":true,
            "Created":"2026-10-01T10:00:00.1+02:00","Running":false,"Starting":false,
            "LastUp":"2026-12-01T10:00:00.1+02:00","Stream":"","VMType":"applehv","CPUs":5,
            "Memory":"2147483648","Swap":"0","DiskSize":"107374182400","Port":50000,
            "RemoteUsername":"core","IdentityPath":"","UserModeNetworking":true}]"#;
        assert_eq!(
            parse(json).expect("valid"),
            [Machine {
                name: "podman-machine-default".to_owned(),
                state: MachineState::Stopped,
                is_default: true,
                cpus: 5,
                memory: 2 << 30,
                disk: 100 << 30,
                provider: "applehv".to_owned(),
            }]
        );
    }

    #[test]
    fn a_new_machine_becomes_a_command() {
        let draft = MachineDraft {
            name: "work".to_owned(),
            cpus: "4".to_owned(),
            memory: "4g".to_owned(),
            disk: "50 GB".to_owned(),
            with_root: true,
        };
        let machine = draft.check().expect("valid");
        assert_eq!(
            MachineAction::Create(machine).arguments().join(" "),
            "machine init --cpus 4 --memory 4096 --disk-size 50 --rootful work"
        );
        let draft = MachineDraft {
            name: "work".to_owned(),
            ..Default::default()
        };
        let machine = draft.check().expect("valid");
        assert_eq!(
            MachineAction::Create(machine).arguments().join(" "),
            "machine init work"
        );
        let draft = MachineDraft {
            name: "--now".to_owned(),
            cpus: "0".to_owned(),
            memory: "1m".to_owned(),
            disk: "lots".to_owned(),
            with_root: false,
        };
        let problems = draft.check().expect_err("invalid");
        assert_eq!(problems.len(), 4);
    }

    #[test]
    fn removing_a_machine_does_not_wait_for_an_answer() {
        let remove = MachineAction::Remove("work".to_owned());
        assert_eq!(remove.arguments(), ["machine", "rm", "--force", "work"]);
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
