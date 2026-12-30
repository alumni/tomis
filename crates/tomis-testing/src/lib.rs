//! Throwaway containers, images, volumes and networks on a real engine, for
//! tests.
//!
//! Everything a sandbox creates carries its own label, and that label alone
//! decides what it removes. It never touches anything else on the machine.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bollard::Docker;
use bollard::models::{
    ContainerConfig, ContainerCreateBody, HostConfig, NetworkCreateRequest, PortBinding,
    VolumeCreateRequest,
};
use bollard::query_parameters::{
    CommitContainerOptionsBuilder, CreateContainerOptionsBuilder, KillContainerOptions,
    ListContainersOptionsBuilder, ListImagesOptionsBuilder, ListNetworksOptionsBuilder,
    ListVolumesOptionsBuilder, RemoveContainerOptionsBuilder, RemoveImageOptionsBuilder,
    RemoveVolumeOptions, WaitContainerOptions,
};
use futures::future::ready;
use futures::{StreamExt as _, TryStreamExt as _};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use tomis_engine::libpod::{self, Method};
use tomis_engine::{Endpoint, Engine, EngineKind, Environment, discover};

const LABEL: &str = "io.github.tomis.test";

pub struct Sandbox {
    runtime: Runtime,
    docker: Docker,
    engine: Engine,
    id: String,
    folders: RefCell<Vec<PathBuf>>,
}

impl Sandbox {
    /// Uses the first engine that works. Panics if there is none.
    pub fn new() -> Self {
        let runtime = Runtime::new().expect("the system can start threads");
        let mut engines =
            Box::pin(discover(Environment::current()).filter_map(|probe| ready(probe.result.ok())));
        let engine = runtime
            .block_on(engines.next())
            .expect("these tests need a running container engine");
        let address = match engine.endpoint() {
            Endpoint::Unix(path) => format!("unix://{}", path.display()),
            Endpoint::NamedPipe(path) => format!("npipe://{path}"),
        };
        let docker = Docker::connect_with_host(&address).expect("the engine was just reachable");
        // Tests that start together can read the same time.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is past 1970");
        Self {
            runtime,
            docker,
            engine,
            id: format!("{}-{}-{count}", std::process::id(), now.subsec_nanos()),
            folders: RefCell::default(),
        }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn block_on<T>(&self, work: impl Future<Output = T>) -> T {
        self.runtime.block_on(work)
    }

    /// Starts work that goes on while the test does something else.
    pub fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> JoinHandle<T> {
        self.runtime.spawn(work)
    }

    /// The name a container gets, unique to this sandbox.
    pub fn name(&self, name: &str) -> String {
        format!("tomis-test-{name}-{}", self.id)
    }

    /// The label that marks something as this sandbox's, and its value.
    pub fn label(&self) -> (&'static str, &str) {
        (LABEL, &self.id)
    }

    fn labels(&self) -> HashMap<String, String> {
        HashMap::from([(LABEL.to_owned(), self.id.clone())])
    }

    /// Creates a volume and returns its name.
    pub fn volume(&self, name: &str) -> String {
        let name = self.name(name);
        self.block_on(self.docker.create_volume(VolumeCreateRequest {
            name: Some(name.clone()),
            labels: Some(self.labels()),
            ..Default::default()
        }))
        .expect("create the volume");
        name
    }

    /// Creates a network and returns its id.
    pub fn network(&self, name: &str) -> String {
        self.block_on(self.docker.create_network(NetworkCreateRequest {
            name: self.name(name),
            labels: Some(self.labels()),
            ..Default::default()
        }))
        .expect("create the network")
        .id
    }

    /// Creates a pod with one container that sleeps, and starts it. Podman only.
    pub fn pod(&self, name: &str) -> String {
        let pod = self.name(name);
        let body = serde_json::json!({ "name": pod, "labels": self.labels() });
        self.libpod(Method::POST, "/pods/create", Some(body));
        let body = serde_json::json!({
            "name": self.name(&format!("{name}-member")),
            "image": image(),
            "command": ["sleep", "600"],
            "labels": self.labels(),
            "pod": pod,
        });
        self.libpod(Method::POST, "/containers/create", Some(body));
        self.libpod(Method::POST, &format!("/pods/{pod}/start"), None);
        pod
    }

    /// Writes a Compose file for one service, with a volume and a network, and
    /// returns its path. Nothing runs yet.
    pub fn compose_file(&self, name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(self.name(name));
        std::fs::create_dir_all(&folder).expect("create the project's folder");
        let label = format!("labels: {{ {LABEL}: \"{}\" }}", self.id);
        let text = format!(
            "services:
  web:
    image: {}
    command: [sleep, '600']
    stop_grace_period: 0s
    {label}
    volumes: ['data:/data']
volumes:
  data:
    {label}
networks:
  default:
    {label}
# A pod wouldn't get the label.
x-podman:
  in_pod: false
",
            image()
        );
        let file = folder.join("compose.yaml");
        std::fs::write(&file, text).expect("write the Compose file");
        self.folders.borrow_mut().push(folder);
        file
    }

    fn libpod(&self, method: Method, path: &str, body: Option<serde_json::Value>) {
        let body = body.map(|body| body.to_string());
        self.block_on(libpod::request(self.engine.endpoint(), method, path, body))
            .expect("Podman does as it's told");
    }

    /// Makes an image out of a container and returns its name.
    pub fn image(&self, name: &str, container: &str) -> String {
        let repository = format!("localhost/{}", self.name(name));
        let options = CommitContainerOptionsBuilder::default()
            .container(container)
            .repo(&repository)
            .tag("1")
            .build();
        let config = ContainerConfig {
            labels: Some(self.labels()),
            ..Default::default()
        };
        self.block_on(self.docker.commit_container(options, config))
            .expect("create the image");
        format!("{repository}:1")
    }

    /// Creates a container that uses a volume and a network, by name.
    pub fn create_with(&self, name: &str, volume: &str, network: &str) -> String {
        self.create_from(
            name,
            &["true"],
            HostConfig {
                binds: Some(vec![format!("{volume}:/data")]),
                network_mode: Some(network.to_owned()),
                ..Default::default()
            },
            None,
        )
    }

    /// Runs a shell script with a volume at `/data`, until it's done.
    pub fn fill(&self, name: &str, volume: &str, script: &str) {
        let host = HostConfig {
            binds: Some(vec![format!("{volume}:/data")]),
            ..Default::default()
        };
        let id = self.create_from(name, &["sh", "-c", script], host, None);
        self.block_on(async {
            self.docker.start_container(&id, None).await?;
            let ended = self
                .docker
                .wait_container(&id, None::<WaitContainerOptions>);
            ended.try_collect::<Vec<_>>().await?;
            // It would keep the volume in use.
            self.docker.remove_container(&id, None).await
        })
        .expect("the script works");
    }

    /// Creates a container without starting it, and returns its id. The image,
    /// from `TOMIS_TEST_IMAGE`, must be present and contain `sh`.
    pub fn create(&self, name: &str, command: &[&str], port: Option<u16>) -> String {
        let port = port.map(|port| format!("{port}/tcp"));
        let any_local_port = PortBinding {
            host_ip: Some("127.0.0.1".into()),
            host_port: None,
        };
        let host = HostConfig {
            port_bindings: port
                .clone()
                .map(|port| HashMap::from([(port, Some(vec![any_local_port]))])),
            ..Default::default()
        };
        self.create_from(name, command, host, port)
    }

    fn create_from(
        &self,
        name: &str,
        command: &[&str],
        host: HostConfig,
        port: Option<String>,
    ) -> String {
        let body = ContainerCreateBody {
            image: Some(image()),
            cmd: Some(command.iter().map(|part| (*part).to_owned()).collect()),
            labels: Some(self.labels()),
            exposed_ports: port.map(|port| vec![port]),
            stop_timeout: Some(1),
            host_config: Some(host),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::default()
            .name(&self.name(name))
            .build();
        self.block_on(self.docker.create_container(Some(options), body))
            .expect("create the container (is TOMIS_TEST_IMAGE present?)")
            .id
    }

    /// Creates and starts a container that stays up.
    pub fn run(&self, name: &str, port: Option<u16>) -> String {
        self.run_command(name, &["sleep", "600"], port)
    }

    /// Creates and starts a container that runs a shell script.
    pub fn run_script(&self, name: &str, script: &str, port: Option<u16>) -> String {
        self.run_command(name, &["sh", "-c", script], port)
    }

    fn run_command(&self, name: &str, command: &[&str], port: Option<u16>) -> String {
        let id = self.create(name, command, port);
        self.block_on(self.docker.start_container(&id, None))
            .expect("start the container");
        id
    }

    /// Runs a command in a container and returns what it printed.
    pub fn exec(&self, container: &str, script: &str) -> String {
        use bollard::exec::{CreateExecOptions, StartExecResults};

        self.block_on(async {
            let options = CreateExecOptions {
                attach_stdout: Some(true),
                cmd: Some(vec!["sh", "-c", script]),
                ..Default::default()
            };
            let exec = self.docker.create_exec(container, options).await?;
            let mut text = String::new();
            if let StartExecResults::Attached { mut output, .. } =
                self.docker.start_exec(&exec.id, None).await?
            {
                while let Some(chunk) = output.try_next().await? {
                    text.push_str(&String::from_utf8_lossy(&chunk.into_bytes()));
                }
            }
            Ok::<_, bollard::errors::Error>(text)
        })
        .expect("run a command in the container")
    }

    /// Whether the container still exists.
    pub fn exists(&self, container: &str) -> bool {
        self.block_on(self.docker.inspect_container(container, None))
            .is_ok()
    }

    async fn clean_up(&self) -> Result<(), Box<dyn Error>> {
        let filters = HashMap::from([("label".to_owned(), vec![format!("{LABEL}={}", self.id)])]);
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        // Checked again here, so a filter an engine ignores can't widen it.
        let ours = |labels: &HashMap<String, String>| labels.get(LABEL) == Some(&self.id);
        if self.engine.info().kind == EngineKind::Podman {
            let endpoint = self.engine.endpoint();
            let pods = libpod::request(endpoint, Method::GET, "/pods/json", None).await?;
            let pods: Vec<serde_json::Value> = serde_json::from_slice(&pods)?;
            for pod in pods.iter().filter(|pod| pod["Labels"][LABEL] == self.id) {
                if let Some(id) = pod["Id"].as_str() {
                    self.engine.remove_pod(id).await?;
                }
            }
        }
        for container in self.docker.list_containers(Some(options)).await? {
            let is_ours = container.labels.as_ref().is_some_and(ours);
            if let Some(id) = container.id.filter(|_| is_ours) {
                // Removing gives a running container ten seconds to stop. This
                // fails if it isn't running, which is fine.
                let _ = self
                    .docker
                    .kill_container(&id, None::<KillContainerOptions>)
                    .await;
                let options = RemoveContainerOptionsBuilder::default().force(true).build();
                self.docker.remove_container(&id, Some(options)).await?;
            }
        }
        let options = ListImagesOptionsBuilder::default()
            .filters(&filters)
            .build();
        for image in self.docker.list_images(Some(options)).await? {
            if ours(&image.labels) {
                let options = RemoveImageOptionsBuilder::default().force(true).build();
                self.docker
                    .remove_image(&image.id, Some(options), None)
                    .await?;
            }
        }
        let options = ListVolumesOptionsBuilder::default()
            .filters(&filters)
            .build();
        let volumes = self.docker.list_volumes(Some(options)).await?.volumes;
        for volume in volumes.unwrap_or_default() {
            if ours(&volume.labels) {
                self.docker
                    .remove_volume(&volume.name, None::<RemoveVolumeOptions>)
                    .await?;
            }
        }
        let options = ListNetworksOptionsBuilder::default()
            .filters(&filters)
            .build();
        for network in self.docker.list_networks(Some(options)).await? {
            let is_ours = network.labels.as_ref().is_some_and(ours);
            if let Some(id) = network.id.filter(|_| is_ours) {
                self.docker.remove_network(&id).await?;
            }
        }
        Ok(())
    }
}

/// What containers are made from.
pub fn image() -> String {
    std::env::var("TOMIS_TEST_IMAGE").unwrap_or_else(|_| "docker.io/library/alpine:3".to_owned())
}

impl Default for Sandbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // The timer must be created on the runtime, hence the block.
        let cleaned = self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), self.clean_up()).await
        });
        if !matches!(cleaned, Ok(Ok(()))) {
            eprintln!("things labelled {LABEL}={} are left over", self.id);
        }
        for folder in self.folders.take() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}
