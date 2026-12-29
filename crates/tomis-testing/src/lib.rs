//! Throwaway containers on a real engine, for tests.
//!
//! Everything a sandbox creates carries its own label, and that label alone
//! decides what it removes. It never touches anything else on the machine.

use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bollard::Docker;
use bollard::models::{ContainerCreateBody, HostConfig, PortBinding};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, ListContainersOptionsBuilder, RemoveContainerOptionsBuilder,
};
use futures::future::ready;
use futures::{StreamExt as _, TryStreamExt as _};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use tomis_engine::{Endpoint, Engine, Environment, discover};

const LABEL: &str = "io.github.tomis.test";

pub struct Sandbox {
    runtime: Runtime,
    docker: Docker,
    engine: Engine,
    id: String,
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
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is past 1970");
        Self {
            runtime,
            docker,
            engine,
            id: format!("{}-{}", std::process::id(), now.subsec_nanos()),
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

    /// Creates a container without starting it, and returns its id. The image,
    /// from `TOMIS_TEST_IMAGE`, must be present and contain `sh`.
    pub fn create(&self, name: &str, command: &[&str], port: Option<u16>) -> String {
        let image = std::env::var("TOMIS_TEST_IMAGE")
            .unwrap_or_else(|_| "docker.io/library/alpine:3".to_owned());
        let port = port.map(|port| format!("{port}/tcp"));
        let any_local_port = PortBinding {
            host_ip: Some("127.0.0.1".into()),
            host_port: None,
        };
        let body = ContainerCreateBody {
            image: Some(image),
            cmd: Some(command.iter().map(|part| (*part).to_owned()).collect()),
            labels: Some(HashMap::from([(LABEL.to_owned(), self.id.clone())])),
            exposed_ports: port.clone().map(|port| vec![port]),
            stop_timeout: Some(1),
            host_config: Some(HostConfig {
                port_bindings: port.map(|port| HashMap::from([(port, Some(vec![any_local_port]))])),
                ..Default::default()
            }),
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

    async fn clean_up(&self) -> Result<(), bollard::errors::Error> {
        let filters = HashMap::from([("label".to_owned(), vec![format!("{LABEL}={}", self.id)])]);
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        for container in self.docker.list_containers(Some(options)).await? {
            // Checked again here, so a filter an engine ignores can't widen it.
            let ours = container
                .labels
                .is_some_and(|labels| labels.get(LABEL) == Some(&self.id));
            if let Some(id) = container.id.filter(|_| ours) {
                let options = RemoveContainerOptionsBuilder::default().force(true).build();
                self.docker.remove_container(&id, Some(options)).await?;
            }
        }
        Ok(())
    }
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
            eprintln!("containers labelled {LABEL}={} are left over", self.id);
        }
    }
}
