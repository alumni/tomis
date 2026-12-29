//! Runs against a real engine: `cargo test -p tomis-engine --test live -- --ignored`

use std::time::Duration;

use futures::StreamExt as _;
use tokio::io::AsyncWriteExt as _;
use tomis_engine::model::ContainerState;
use tomis_engine::{ContainerAction, Error};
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

#[test]
#[ignore = "needs a container engine"]
fn a_container_can_be_controlled_and_removed() {
    use ContainerAction as Action;

    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let id = sandbox.create("controlled", &["sleep", "600"], None);
    let state = || {
        let containers = sandbox.block_on(engine.containers()).expect("list");
        containers
            .into_iter()
            .find(|container| container.id == id)
            .map(|container| container.state)
    };
    let act = |action| {
        sandbox
            .block_on(engine.run_action(&id, action))
            .unwrap_or_else(|error| panic!("{action:?}: {error}"));
        state()
    };
    assert_eq!(act(Action::Start), Some(ContainerState::Running));
    assert_eq!(act(Action::Pause), Some(ContainerState::Paused));
    assert_eq!(act(Action::Resume), Some(ContainerState::Running));
    assert_eq!(act(Action::Restart), Some(ContainerState::Running));
    assert_eq!(act(Action::Stop), Some(ContainerState::Exited));
    assert_eq!(act(Action::Start), Some(ContainerState::Running));
    // Removing a running container works too.
    sandbox
        .block_on(engine.remove_container(&id, false))
        .expect("remove");
    assert_eq!(state(), None);
    let error = sandbox
        .block_on(engine.run_action(&id, Action::Start))
        .expect_err("it's gone");
    assert!(
        matches!(error, Error::Engine { status: 404, .. }),
        "{error}"
    );
}

#[test]
#[ignore = "needs a container engine"]
fn killing_a_container_ends_it() {
    let sandbox = Sandbox::new();
    let id = sandbox.run("killed", None);
    sandbox
        .block_on(sandbox.engine().run_action(&id, ContainerAction::Kill))
        .expect("kill");
    let ended = (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        let details = sandbox.block_on(sandbox.engine().container_details(&id));
        details.expect("inspect").exit_code == Some(137)
    });
    assert!(ended, "it should end with the exit code for a kill");
}

#[test]
#[ignore = "needs a container engine"]
fn logs_start_with_the_past_and_go_on() {
    let sandbox = Sandbox::new();
    let script = "echo old; echo first; echo problem >&2; sleep 1; echo later; printf unfinished";
    let id = sandbox.create("logs", &["sh", "-c", script], None);
    let engine = sandbox.engine();
    sandbox
        .block_on(engine.run_action(&id, ContainerAction::Start))
        .expect("start");
    std::thread::sleep(Duration::from_millis(400));
    let lines: Vec<_> = sandbox.block_on(async {
        let all = engine.logs(&id, 2).collect::<Vec<_>>();
        tokio::time::timeout(Duration::from_secs(15), all)
            .await
            .expect("the logs end with the container")
            .into_iter()
            .flat_map(|lines| lines.expect("read the logs"))
            .collect()
    });
    let find = |text: &str| lines.iter().find(|line| line.text == text);
    assert!(find("old").is_none(), "{lines:?}");
    assert!(
        find("problem").is_some_and(|line| line.is_error),
        "{lines:?}"
    );
    assert!(
        find("later").is_some_and(|line| !line.is_error),
        "{lines:?}"
    );
    assert!(find("unfinished").is_some(), "{lines:?}");
    assert!(
        lines.iter().all(|line| line.timestamp.starts_with("20")),
        "{lines:?}"
    );
}

#[test]
#[ignore = "needs a container engine"]
fn details_describe_the_container() {
    let sandbox = Sandbox::new();
    let id = sandbox.run("details", Some(80));
    let details = sandbox
        .block_on(sandbox.engine().container_details(&id))
        .expect("inspect");
    assert_eq!(details.id, id);
    assert!(
        details.command.ends_with("sleep 600"),
        "{}",
        details.command
    );
    assert!(details.started.starts_with("20"), "{}", details.started);
    assert_eq!(details.finished, "");
    assert!(details.environment.iter().any(|(name, _)| name == "PATH"));
    assert!(!details.networks.is_empty());
    serde_json::from_str::<serde_json::Value>(&details.json).expect("valid JSON");
}
