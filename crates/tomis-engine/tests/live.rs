//! Runs against a real engine: `cargo test -p tomis-engine --test live -- --ignored`

use std::time::Duration;

use futures::StreamExt as _;
use tokio::io::AsyncWriteExt as _;
use tomis_engine::model::ContainerState;
use tomis_testing::Sandbox;

#[test]
#[ignore = "needs a container engine"]
fn containers_are_listed_with_their_state_and_ports() {
    let sandbox = Sandbox::new();
    let running = sandbox.run("running", Some(80));
    let created = sandbox.create("created", &["true"], None);

    let containers = sandbox
        .block_on(sandbox.engine().containers())
        .expect("list containers");
    let find = |id: &str| {
        containers
            .iter()
            .find(|container| container.id == id)
            .expect("the container is listed")
    };
    let running = find(&running);
    assert_eq!(running.name, sandbox.name("running"));
    assert_eq!(running.state, ContainerState::Running);
    assert_eq!(running.ports.len(), 1);
    assert_eq!(running.ports[0].container, 80);
    assert!(running.ports[0].host.is_some());
    assert_eq!(find(&created).state, ContainerState::Created);
}

#[test]
#[ignore = "needs a container engine"]
fn starting_a_container_is_reported_as_a_change() {
    let sandbox = Sandbox::new();
    let mut changes = Box::pin(sandbox.engine().container_changes());
    // The subscription starts with the first poll, so poll while creating.
    let change = sandbox.spawn(async move { changes.next().await });
    std::thread::sleep(Duration::from_millis(500));
    sandbox.run("noticed", None);
    let change = sandbox
        .block_on(async { tokio::time::timeout(Duration::from_secs(10), change).await })
        .expect("a change within 10 seconds")
        .expect("the listener doesn't panic");
    assert!(matches!(change, Some(Ok(()))));
}

#[test]
#[ignore = "needs a container engine"]
fn a_shell_takes_input_and_follows_the_window_size() {
    let sandbox = Sandbox::new();
    let container = sandbox.run("shell", None);
    let output = sandbox.block_on(async {
        let mut session = sandbox
            .engine()
            .shell(&container)
            .await
            .expect("open a shell");
        session.resizer.resize(101, 33).await.expect("resize");
        session
            .input
            .write_all(b"stty size; echo term=$TERM; exit\n")
            .await
            .expect("type into the shell");
        session.input.flush().await.expect("send the input");
        let mut output = Vec::new();
        while let Some(chunk) = session.output.next().await {
            output.extend(chunk.expect("read the output"));
        }
        String::from_utf8_lossy(&output).into_owned()
    });
    assert!(output.contains("33 101"), "{output}");
    assert!(output.contains("term=xterm-256color"), "{output}");
}

#[test]
#[ignore = "needs a container engine"]
fn the_engine_is_recognised() {
    let sandbox = Sandbox::new();
    let info = sandbox.engine().info();
    assert!(!info.version.is_empty());
    if let Ok(expected) = std::env::var("TOMIS_TEST_ENGINE") {
        assert_eq!(info.kind.label().to_lowercase(), expected);
    }
}
