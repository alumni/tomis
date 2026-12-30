//! Creating containers: checks what the user typed, and writes the same thing
//! as a command.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;

use bollard::models::{
    ContainerCreateBody, HostConfig, PortBinding, RestartPolicy, RestartPolicyNameEnum,
};

use crate::EngineKind;

/// When the engine starts a container again by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Restart {
    #[default]
    Never,
    OnFailure,
    UnlessStopped,
    Always,
}

impl Restart {
    pub const ALL: [Self; 4] = [
        Self::Never,
        Self::OnFailure,
        Self::UnlessStopped,
        Self::Always,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::OnFailure => "When it fails",
            Self::UnlessStopped => "Unless it was stopped",
            Self::Always => "Always",
        }
    }

    fn policy(self) -> Option<(&'static str, RestartPolicyNameEnum)> {
        match self {
            Self::Never => None,
            Self::OnFailure => Some(("on-failure", RestartPolicyNameEnum::ON_FAILURE)),
            Self::UnlessStopped => Some(("unless-stopped", RestartPolicyNameEnum::UNLESS_STOPPED)),
            Self::Always => Some(("always", RestartPolicyNameEnum::ALWAYS)),
        }
    }
}

/// A container as typed by the user. Rows that are all empty don't count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub image: String,
    pub name: String,
    pub command: String,
    pub ports: Vec<PortDraft>,
    /// Names and values.
    pub variables: Vec<(String, String)>,
    pub mounts: Vec<MountDraft>,
    /// `None` leaves it to the engine.
    pub network: Option<String>,
    pub restart: Restart,
    pub memory: String,
    pub cpus: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortDraft {
    /// Optionally with the address to listen on, as in `127.0.0.1:8080`.
    pub host: String,
    pub container: String,
    pub udp: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MountDraft {
    /// A folder or file on this computer, or the name of a volume.
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

/// A part of a draft. Numbers count rows from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Image,
    Name,
    Command,
    HostPort(usize),
    ContainerPort(usize),
    Variable(usize),
    Source(usize),
    Target(usize),
    Memory,
    Cpus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Port {
    address: Option<IpAddr>,
    /// `None` lets the engine pick a free one.
    host: Option<u16>,
    container: u16,
    udp: bool,
}

/// A container that can be created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewContainer {
    image: String,
    name: Option<String>,
    command: Vec<String>,
    ports: Vec<Port>,
    variables: Vec<String>,
    mounts: Vec<String>,
    network: Option<String>,
    restart: Restart,
    memory: Option<u64>,
    /// In billionths of a CPU.
    nano_cpus: Option<u64>,
}

type Checked<T> = Result<T, &'static str>;

impl Draft {
    /// Everything that's wrong with it, or the container it describes.
    pub fn check(&self) -> Result<NewContainer, Vec<(Field, &'static str)>> {
        let mut problems = Vec::new();
        let image = note(&mut problems, Field::Image, image(&self.image));
        let name = note(&mut problems, Field::Name, optional(&self.name, name));
        let command = shlex::split(&self.command).ok_or("A quote isn't closed");
        let command = note(&mut problems, Field::Command, command);

        let mut ports = Vec::new();
        for (row, port) in self.ports.iter().enumerate() {
            if port.host.trim().is_empty() && port.container.trim().is_empty() {
                continue;
            }
            let host = optional(&port.host, listen_address);
            let host = note(&mut problems, Field::HostPort(row), host);
            let container = number(&port.container);
            let container = note(&mut problems, Field::ContainerPort(row), container);
            let (address, host) = host.flatten().unwrap_or_default();
            ports.extend(container.map(|container| Port {
                address,
                host,
                container,
                udp: port.udp,
            }));
        }

        let mut variables = Vec::new();
        for (row, (name, value)) in self.variables.iter().enumerate() {
            if name.trim().is_empty() && value.is_empty() {
                continue;
            }
            let name = note(&mut problems, Field::Variable(row), variable(name));
            variables.extend(name.map(|name| format!("{name}={value}")));
        }

        let mut mounts = Vec::new();
        for (row, mount) in self.mounts.iter().enumerate() {
            if mount.source.trim().is_empty() && mount.target.trim().is_empty() {
                continue;
            }
            let from = note(&mut problems, Field::Source(row), source(&mount.source));
            let to = note(&mut problems, Field::Target(row), target(&mount.target));
            if let (Some(from), Some(to)) = (from, to) {
                let mode = if mount.read_only { ":ro" } else { "" };
                mounts.push(format!("{from}:{to}{mode}"));
            }
        }

        let memory = optional(&self.memory, memory);
        let memory = note(&mut problems, Field::Memory, memory);
        let nano_cpus = note(&mut problems, Field::Cpus, optional(&self.cpus, nano_cpus));
        match (image, name, command, memory, nano_cpus) {
            (Some(image), Some(name), Some(command), Some(memory), Some(nano_cpus))
                if problems.is_empty() =>
            {
                Ok(NewContainer {
                    image,
                    name,
                    command,
                    ports,
                    variables,
                    mounts,
                    network: self.network.clone(),
                    restart: self.restart,
                    memory,
                    nano_cpus,
                })
            }
            _ => Err(problems),
        }
    }
}

fn note<T>(
    problems: &mut Vec<(Field, &'static str)>,
    field: Field,
    checked: Checked<T>,
) -> Option<T> {
    checked
        .map_err(|problem| problems.push((field, problem)))
        .ok()
}

fn optional<T>(text: &str, check: impl FnOnce(&str) -> Checked<T>) -> Checked<Option<T>> {
    let text = text.trim();
    if text.is_empty() {
        Ok(None)
    } else {
        check(text).map(Some)
    }
}

fn image(text: &str) -> Checked<String> {
    let text = text.trim();
    if text.is_empty() {
        Err("Which image should it run?")
    } else if text.starts_with('-') || text.contains(char::is_whitespace) {
        Err("Image names have no spaces and don't start with a dash")
    } else {
        Ok(text.to_owned())
    }
}

/// The rule engines have for the names of containers and volumes.
pub(crate) fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

fn name(text: &str) -> Checked<String> {
    if is_name(text) {
        Ok(text.to_owned())
    } else {
        Err("Use letters, digits, dots, dashes and underscores, starting with a letter or digit")
    }
}

fn number(text: &str) -> Checked<u16> {
    match text.trim().parse() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err("A number from 1 to 65535"),
    }
}

fn listen_address(text: &str) -> Checked<(Option<IpAddr>, Option<u16>)> {
    let Some((address, port)) = text.rsplit_once(':') else {
        return Ok((None, Some(number(text)?)));
    };
    let address = address
        .strip_prefix('[')
        .and_then(|address| address.strip_suffix(']'))
        .unwrap_or(address);
    let address = address
        .parse()
        .map_err(|_| "Either a port, or an address and a port such as 127.0.0.1:8080")?;
    Ok((Some(address), Some(number(port)?)))
}

fn variable(text: &str) -> Checked<String> {
    let text = text.trim();
    if text.is_empty() {
        Err("The variable needs a name")
    } else if text.contains('=') {
        Err("Names can't contain “=”")
    } else {
        Ok(text.to_owned())
    }
}

fn source(text: &str) -> Checked<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("A folder on this computer, or the name of a volume");
    }
    if is_name(text) {
        return Ok(text.to_owned());
    }
    let mut path = text.to_owned();
    if let Some(rest) = text.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(['/', '\\']))
    {
        // Shells do this, but engines don't.
        let home = std::env::home_dir().ok_or("Give the full path")?;
        path = format!("{}{rest}", home.display());
    }
    if !Path::new(&path).is_absolute() {
        return Err("Give the full path, or the name of a volume");
    }
    // On Windows there's one after the drive letter.
    let allowed = usize::from(cfg!(windows));
    if path.matches(':').count() > allowed {
        return Err("Engines don't take paths with a colon");
    }
    Ok(path)
}

fn target(text: &str) -> Checked<String> {
    let text = text.trim();
    if !text.starts_with('/') {
        Err("The full path inside the container, such as /data")
    } else if text == "/" {
        Err("The container's root can't be replaced")
    } else if text.contains(':') {
        Err("Engines don't take paths with a colon")
    } else {
        Ok(text.to_owned())
    }
}

/// Units are what `docker run --memory` makes of them: powers of 1024.
pub(crate) fn memory(text: &str) -> Checked<u64> {
    const PROBLEM: &str = "An amount with a unit, such as 512m or 2g";
    let text = text.to_ascii_lowercase();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let power = match text[digits.len()..].trim_end_matches('b') {
        "k" | "ki" => 1,
        "m" | "mi" => 2,
        "g" | "gi" => 3,
        _ => return Err(PROBLEM),
    };
    let amount = positive(digits.trim()).ok_or(PROBLEM)?;
    Ok((amount * 1024f64.powi(power)) as u64)
}

fn nano_cpus(text: &str) -> Checked<u64> {
    let cpus = positive(text).filter(|cpus| (0.01..=10_000.).contains(cpus));
    let cpus = cpus.ok_or("A number such as 2 or 0.5")?;
    Ok((cpus * 1e9).round() as u64)
}

fn positive(text: &str) -> Option<f64> {
    let number: f64 = text.parse().ok()?;
    (number.is_finite() && number > 0.).then_some(number)
}

impl NewContainer {
    pub fn image(&self) -> &str {
        &self.image
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The command that does the same, ready for a shell.
    pub fn command_line(&self, kind: EngineKind, start: bool) -> String {
        let mut words = vec![match kind {
            EngineKind::Docker => "docker".to_owned(),
            EngineKind::Podman => "podman".to_owned(),
        }];
        if start {
            words.extend(["run".to_owned(), "--detach".to_owned()]);
        } else {
            words.push("create".to_owned());
        }
        let mut option = |name: &str, value: &str| {
            words.extend([format!("--{name}"), value.to_owned()]);
        };
        if let Some(name) = &self.name {
            option("name", name);
        }
        for port in &self.ports {
            option("publish", &port.argument());
        }
        for variable in &self.variables {
            option("env", variable);
        }
        for mount in &self.mounts {
            option("volume", mount);
        }
        if let Some(network) = &self.network {
            option("network", network);
        }
        if let Some((policy, _)) = self.restart.policy() {
            option("restart", policy);
        }
        if let Some(memory) = self.memory {
            option("memory", &memory_argument(memory));
        }
        if let Some(cpus) = self.nano_cpus {
            option("cpus", &(cpus as f64 / 1e9).to_string());
        }
        words.push(self.image.clone());
        words.extend(self.command.iter().cloned());
        // Quoting only fails for a zero byte, which can't be typed.
        shlex::try_join(words.iter().map(String::as_str)).unwrap_or_default()
    }

    pub(crate) fn body(&self) -> ContainerCreateBody {
        let mut bindings = HashMap::<_, Option<Vec<_>>>::new();
        for port in &self.ports {
            let binding = PortBinding {
                host_ip: port.address.map(|address| address.to_string()),
                host_port: Some(port.host.map(|port| port.to_string()).unwrap_or_default()),
            };
            bindings
                .entry(port.key())
                .or_default()
                .get_or_insert_default()
                .push(binding);
        }
        let mut exposed: Vec<_> = bindings.keys().cloned().collect();
        exposed.sort();
        ContainerCreateBody {
            image: Some(self.image.clone()),
            // Without one, the image's own is used.
            cmd: (!self.command.is_empty()).then(|| self.command.clone()),
            env: Some(self.variables.clone()),
            exposed_ports: Some(exposed),
            host_config: Some(HostConfig {
                binds: Some(self.mounts.clone()),
                port_bindings: Some(bindings),
                network_mode: self.network.clone(),
                restart_policy: self.restart.policy().map(|(_, name)| RestartPolicy {
                    name: Some(name),
                    maximum_retry_count: None,
                }),
                memory: self.memory.map(|memory| memory as i64),
                nano_cpus: self.nano_cpus.map(|cpus| cpus as i64),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

impl Port {
    fn key(&self) -> String {
        let protocol = if self.udp { "udp" } else { "tcp" };
        format!("{}/{protocol}", self.container)
    }

    fn argument(&self) -> String {
        let mut text = match self.address {
            Some(IpAddr::V6(address)) => format!("[{address}]:"),
            Some(address) => format!("{address}:"),
            None => String::new(),
        };
        if let Some(host) = self.host {
            text += &format!("{host}:");
        }
        text += &self.container.to_string();
        if self.udp {
            text += "/udp";
        }
        text
    }
}

fn memory_argument(bytes: u64) -> String {
    let units = [(1 << 30, "g"), (1 << 20, "m"), (1 << 10, "k")];
    match units
        .into_iter()
        .find(|(size, _)| bytes.is_multiple_of(*size))
    {
        Some((size, unit)) => format!("{}{unit}", bytes / size),
        None => format!("{bytes}b"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft {
            image: "nginx".to_owned(),
            ..Default::default()
        }
    }

    fn port(host: &str, container: &str) -> PortDraft {
        PortDraft {
            host: host.to_owned(),
            container: container.to_owned(),
            udp: false,
        }
    }

    fn mount(source: &str, target: &str) -> MountDraft {
        MountDraft {
            source: source.to_owned(),
            target: target.to_owned(),
            read_only: false,
        }
    }

    fn command(draft: &Draft) -> String {
        let container = draft.check().expect("a valid draft");
        container.command_line(EngineKind::Docker, true)
    }

    fn problems(draft: &Draft) -> Vec<Field> {
        let problems = draft.check().expect_err("an invalid draft");
        problems.into_iter().map(|(field, _)| field).collect()
    }

    #[test]
    fn only_the_image_is_needed() {
        assert_eq!(problems(&Draft::default()), [Field::Image]);
        assert_eq!(command(&draft()), "docker run --detach nginx");
        let container = draft().check().expect("valid");
        assert_eq!(
            container.command_line(EngineKind::Podman, false),
            "podman create nginx"
        );
        let body = container.body();
        assert_eq!(body.cmd, None);
        assert_eq!(body.host_config.expect("settings").network_mode, None);
    }

    #[test]
    fn the_command_has_everything() {
        let draft = Draft {
            name: "web".to_owned(),
            command: "sh -c 'echo $HOME && sleep 5'".to_owned(),
            ports: vec![
                port("8080", "80"),
                PortDraft {
                    udp: true,
                    ..port("127.0.0.1:53", "53")
                },
                port("[::1]:9000", "90"),
                port("", "443"),
                port(" ", ""),
            ],
            variables: vec![
                ("MODE".to_owned(), "a b".to_owned()),
                ("EMPTY".to_owned(), String::new()),
                (String::new(), String::new()),
            ],
            mounts: vec![MountDraft {
                read_only: true,
                ..mount("data", "/data")
            }],
            network: Some("shop".to_owned()),
            restart: Restart::UnlessStopped,
            memory: "1.5 GB".to_owned(),
            cpus: "0.5".to_owned(),
            ..draft()
        };
        assert_eq!(
            command(&draft),
            "docker run --detach --name web --publish 8080:80 --publish 127.0.0.1:53:53/udp \
             --publish '[::1]:9000:90' --publish 443 --env 'MODE=a b' --env 'EMPTY=' \
             --volume data:/data:ro --network shop --restart unless-stopped --memory 1536m \
             --cpus 0.5 nginx sh -c 'echo $HOME && sleep 5'"
        );
        let body = draft.check().expect("valid").body();
        assert_eq!(body.exposed_ports.expect("ports").len(), 4);
        let settings = body.host_config.expect("settings");
        assert_eq!(settings.memory, Some(1536 << 20));
        assert_eq!(settings.nano_cpus, Some(500_000_000));
        let bindings = settings.port_bindings.expect("ports");
        let dns = bindings["53/udp"].as_ref().expect("a binding");
        assert_eq!(dns[0].host_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(dns[0].host_port.as_deref(), Some("53"));
    }

    #[test]
    fn one_container_port_can_be_published_twice() {
        let draft = Draft {
            ports: vec![port("8080", "80"), port("8081", "80")],
            ..draft()
        };
        let body = draft.check().expect("valid").body();
        let bindings = body.host_config.and_then(|settings| settings.port_bindings);
        assert_eq!(
            bindings.expect("ports")["80/tcp"].as_ref().map(Vec::len),
            Some(2)
        );
    }

    #[test]
    fn every_mistake_is_found_at_once() {
        let draft = Draft {
            image: "two words".to_owned(),
            name: "-web".to_owned(),
            command: "echo 'hi".to_owned(),
            ports: vec![port("70000", "0"), port("nowhere:80", "80"), port("80", "")],
            variables: vec![
                (String::new(), "x".to_owned()),
                ("A=B".to_owned(), "x".to_owned()),
            ],
            mounts: vec![mount("./here", "data"), mount("", "/")],
            memory: "512".to_owned(),
            cpus: "-1".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            problems(&draft),
            [
                Field::Image,
                Field::Name,
                Field::Command,
                Field::HostPort(0),
                Field::ContainerPort(0),
                Field::HostPort(1),
                Field::ContainerPort(2),
                Field::Variable(0),
                Field::Variable(1),
                Field::Source(0),
                Field::Target(0),
                Field::Source(1),
                Field::Target(1),
                Field::Memory,
                Field::Cpus,
            ]
        );
    }

    #[test]
    fn options_cannot_be_smuggled_in_as_the_image() {
        let draft = Draft {
            image: "--privileged".to_owned(),
            ..Default::default()
        };
        assert_eq!(problems(&draft), [Field::Image]);
    }

    #[test]
    fn the_home_folder_can_be_abbreviated() {
        let home = std::env::home_dir().expect("a home folder");
        assert_eq!(source("~/site"), Ok(format!("{}/site", home.display())));
        assert!(source("~someone/site").is_err());
    }

    #[test]
    fn memory_uses_the_units_of_the_command_line() {
        assert_eq!(memory("512m"), Ok(512 << 20));
        assert_eq!(memory("2G"), Ok(2 << 30));
        assert_eq!(memory("64 KiB"), Ok(64 << 10));
        assert_eq!(memory_argument(2 << 30), "2g");
        assert_eq!(memory_argument(1000), "1000b");
        for text in ["512", "m", "-1g", "nan g", "1x", "1b"] {
            assert!(memory(text).is_err(), "{text}");
        }
    }
}
