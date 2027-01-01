//! Runs against a real engine: `cargo test -p tomis-engine --test live -- --ignored`

use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use tokio::io::AsyncWriteExt as _;
use tomis_engine::compose::{ComposeAction, Project, Source, ToolKind, Tools, UpOptions};
use tomis_engine::create::{Draft, MountDraft, PortDraft, Restart};
use tomis_engine::model::ContainerState;
use tomis_engine::pods::PodState;
use tomis_engine::resources::Volume;
use tomis_engine::{
    Change, ContainerAction, EngineKind, Error, FileChangeKind, ImageFiles, StoredFile, Target,
};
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
    let mut changes = Box::pin(sandbox.engine().changes());
    // The subscription starts with the first poll, so poll while creating.
    // Other tests change things at the same time.
    let change = sandbox.spawn(async move {
        while let Some(change) = changes.next().await {
            if change.expect("events") == Change::Containers {
                return true;
            }
        }
        false
    });
    std::thread::sleep(Duration::from_millis(500));
    sandbox.run("noticed", None);
    let change = sandbox
        .block_on(async { tokio::time::timeout(Duration::from_secs(10), change).await })
        .expect("a change within 10 seconds")
        .expect("the listener doesn't panic");
    assert!(change);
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
        session.control.resize(101, 33).await.expect("resize");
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
    let act = |action, expected| {
        sandbox
            .block_on(engine.run_action(&id, action))
            .unwrap_or_else(|error| panic!("{action:?}: {error}"));
        // Docker answers a little before its list is up to date.
        let deadline = Instant::now() + Duration::from_secs(5);
        while state() != Some(expected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(state(), Some(expected), "after {action:?}");
    };
    act(Action::Start, ContainerState::Running);
    act(Action::Pause, ContainerState::Paused);
    act(Action::Resume, ContainerState::Running);
    act(Action::Restart, ContainerState::Running);
    act(Action::Stop, ContainerState::Exited);
    act(Action::Start, ContainerState::Running);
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
    // Docker may swap what's written to both outputs at once, hence the pauses.
    let script = "echo old; echo first; sleep 0.3; echo problem >&2; sleep 2; echo later; \
                  printf unfinished";
    let id = sandbox.create("logs", &["sh", "-c", script], None);
    let engine = sandbox.engine();
    sandbox
        .block_on(engine.run_action(&id, ContainerAction::Start))
        .expect("start");
    std::thread::sleep(Duration::from_millis(1000));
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

#[test]
#[ignore = "needs a container engine"]
fn images_volumes_and_networks_are_listed_and_removed() {
    let sandbox = Sandbox::new();
    let volume = sandbox.volume("data");
    let network = sandbox.network("net");
    let user = sandbox.create_with("user", &volume, &sandbox.name("net"));
    let image = sandbox.image("image", &user);
    let engine = sandbox.engine();

    let (containers, images, volumes, networks) = sandbox.block_on(async {
        (
            engine.containers().await.expect("list containers"),
            engine.images().await.expect("list images"),
            engine.volumes().await.expect("list volumes"),
            engine.networks().await.expect("list networks"),
        )
    });
    let image = images
        .iter()
        .find(|listed| listed.name() == image)
        .expect("the image is listed");
    assert!(image.size > 0);
    let volume = volumes
        .iter()
        .find(|listed| listed.name == volume)
        .expect("the volume is listed");
    assert!(!volume.is_unnamed());
    let network = networks
        .iter()
        .find(|listed| listed.id == network)
        .expect("the network is listed");
    assert!(!network.is_built_in());
    assert!(!network.subnets.is_empty());
    assert!(networks.iter().any(|network| network.is_built_in()));

    // The container says what it uses, which is how the app knows.
    let container = containers.iter().find(|container| container.id == user);
    let container = container.expect("the container is listed");
    assert_eq!(container.volumes, [volume.name.as_str()]);
    assert_eq!(container.networks, [network.name.as_str()]);
    let its_image = images.iter().find(|image| {
        image
            .id
            .ends_with(container.image_id.trim_start_matches("sha256:"))
    });
    assert!(its_image.is_some(), "{}", container.image_id);

    let targets = [image.target(), volume.target(), network.target()];
    sandbox.block_on(async {
        for target in &targets {
            let details = engine.details(target).await.expect("details");
            assert!(!details.facts.is_empty());
            serde_json::from_str::<serde_json::Value>(&details.json).expect("valid JSON");
        }
        // What a container uses stays.
        for target in &targets[1..] {
            assert!(engine.remove(target).await.is_err(), "{target:?}");
        }
        engine
            .remove_container(&user, false)
            .await
            .expect("remove the container");
        for target in &targets {
            engine.remove(target).await.expect("remove");
            assert!(
                engine.details(target).await.is_err(),
                "{target:?} is still there"
            );
        }
    });
}

/// Small, and a version so old that hardly anyone has it.
const TO_PULL: &str = "docker.io/library/busybox:1.35.0-musl";

#[test]
#[ignore = "needs a container engine and the internet"]
fn pulling_reports_progress_and_brings_the_image() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let target = Target::Image(TO_PULL.to_owned());
    sandbox.block_on(async {
        if engine.details(&target).await.is_ok() {
            eprintln!("{TO_PULL} is already here and isn't ours to remove; skipped");
            return;
        }
        let mut progress = Box::pin(engine.pull(TO_PULL));
        let mut last = None;
        while let Some(step) = progress.next().await {
            last = Some(step.expect("pull"));
        }
        let last = last.expect("some progress");
        assert!(!last.layers.is_empty(), "{last:?}");
        engine.details(&target).await.expect("the image is here");
        engine.remove(&target).await.expect("remove it again");

        let mut missing = Box::pin(engine.pull("docker.io/library/busybox:no-such-version"));
        let mut failed = false;
        while let Some(step) = missing.next().await {
            failed |= step.is_err();
        }
        assert!(failed, "a version that doesn't exist must be an error");
    });
}

#[test]
#[ignore = "needs a container engine"]
fn a_missing_shell_shows_in_the_exit_code() {
    let sandbox = Sandbox::new();
    let container = sandbox.run_script("bare", "rm /bin/sh; exec sleep 600", None);
    std::thread::sleep(Duration::from_millis(500));
    sandbox.block_on(async {
        let mut session = match sandbox.engine().shell(&container).await {
            Ok(session) => session,
            // Engines may also say so right away.
            Err(error) => return assert!(matches!(error, Error::NoShell), "{error}"),
        };
        while session.output.next().await.is_some() {}
        let code = session.control.exit_code().await.expect("exit code");
        assert!(matches!(code, Some(126 | 127)), "{code:?}");
    });
}

#[test]
#[ignore = "needs a container engine"]
fn usage_is_measured_while_the_container_runs() {
    let sandbox = Sandbox::new();
    let container = sandbox.run_script("busy", "while true; do :; done", None);
    sandbox.block_on(async {
        let mut stats = Box::pin(sandbox.engine().stats(&container));
        let measured = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let usage = stats.next().await.expect("more to come").expect("usage");
                if let Some(rates) = usage.rates {
                    return (usage, rates);
                }
            }
        });
        let (usage, rates) = measured.await.expect("rates within 20 seconds");
        assert!(usage.memory > 0);
        // It keeps one core busy, or what the machine has left of it.
        assert!((5. ..150.).contains(&rates.cpu), "{rates:?}");
    });
}

#[test]
#[ignore = "needs a container engine"]
fn a_container_is_created_as_described() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let volume = sandbox.volume("data");
    sandbox.network("net");
    // Containers take over the image's label, so the sandbox cleans up.
    let base = sandbox.create("base", &["true"], None);
    let image = sandbox.image("app", &base);
    let draft = Draft {
        image,
        name: sandbox.name("made"),
        command: "sh -c 'exec sleep 600'".to_owned(),
        ports: vec![PortDraft {
            host: String::new(),
            container: "80".to_owned(),
            udp: false,
        }],
        variables: vec![("GREETING".to_owned(), "good day".to_owned())],
        mounts: vec![MountDraft {
            source: volume.clone(),
            target: "/data".to_owned(),
            read_only: true,
        }],
        network: Some(sandbox.name("net")),
        restart: Restart::UnlessStopped,
        memory: "64m".to_owned(),
        cpus: "0.5".to_owned(),
    };
    let created = sandbox
        .block_on(engine.create(&draft.check().expect("valid"), true))
        .expect("create the container");

    let containers = sandbox.block_on(engine.containers()).expect("list");
    let container = containers
        .iter()
        .find(|container| container.id == created.id)
        .expect("the container is listed");
    assert_eq!(container.name, draft.name);
    assert_eq!(container.state, ContainerState::Running);
    assert_eq!(container.volumes, [volume]);
    assert_eq!(container.networks, [sandbox.name("net")]);
    assert_eq!(container.ports[0].container, 80);
    assert!(container.ports[0].host.is_some());
    let seen = sandbox.exec(
        &created.id,
        "echo $GREETING; touch /data/x 2>&1; cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/cpu.max",
    );
    assert!(seen.contains("good day"), "{seen}");
    assert!(seen.contains("Read-only file system"), "{seen}");
    assert!(seen.contains("67108864"), "{seen}");
    assert!(seen.contains("50000 100000"), "{seen}");
    let details = sandbox
        .block_on(engine.container_details(&created.id))
        .expect("inspect");
    assert!(details.json.contains("unless-stopped"));
}

#[test]
#[ignore = "needs a container engine"]
fn a_container_that_cannot_start_leaves_nothing_behind() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let base = sandbox.create("base", &["true"], None);
    let image = sandbox.image("app", &base);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("take a port");
    let draft = Draft {
        image,
        name: sandbox.name("unlucky"),
        ports: vec![PortDraft {
            host: taken.local_addr().expect("an address").to_string(),
            container: "80".to_owned(),
            udp: false,
        }],
        ..Default::default()
    };
    let container = draft.check().expect("valid");
    let error = sandbox
        .block_on(engine.create(&container, true))
        .expect_err("the port is taken");
    assert!(error.to_string().contains("in use"), "{error}");
    // The name is free, so correcting the mistake is enough.
    sandbox
        .block_on(engine.create(&container, false))
        .expect("create it without starting");
}

#[test]
#[ignore = "needs a container engine"]
fn missing_images_are_noticed() {
    let sandbox = Sandbox::new();
    let base = sandbox.create("base", &["true"], None);
    let image = sandbox.image("app", &base);
    let has = |name: &str| {
        sandbox
            .block_on(sandbox.engine().has_image(name))
            .expect("look for the image")
    };
    assert!(has(&image));
    assert!(!has("localhost/tomis-test-nothing:1"));
}

#[test]
#[ignore = "needs a container engine"]
fn layers_come_in_the_order_they_were_built() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let base = sandbox.create("base", &["true"], None);
    let image = sandbox.image("app", &base);
    let its_image = |name: &str| sandbox.block_on(engine.layers(name)).expect("layers");
    let layers = its_image(&image);
    // It adds one step to those of the image it's made from.
    let earlier = its_image(&tomis_testing::image());
    assert_eq!(layers.len(), earlier.len() + 1);
    assert_eq!(layers[..earlier.len()], earlier);
    assert!(earlier[0].size > 0, "{:?}", earlier[0]);
    assert!(
        layers
            .iter()
            .all(|layer| !layer.instruction.contains("#(nop)"))
    );
    assert!(
        sandbox
            .block_on(engine.layers("localhost/tomis-test-nothing:1"))
            .is_err()
    );
}

#[test]
#[ignore = "needs a container engine"]
fn layers_tell_which_files_they_changed() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let script = "mkdir /made; echo hello > /made/file; echo >> /etc/passwd; rm /etc/group; \
                  exec sleep 600";
    let base = sandbox.run_script("base", script, None);
    std::thread::sleep(Duration::from_millis(500));
    let image = sandbox.image("app", &base);
    let read = AtomicU64::new(0);
    let files = sandbox.block_on(engine.image_files(&image, &read));
    let ImageFiles { steps: files, all } = files.expect("read the files");
    let layers = sandbox.block_on(engine.layers(&image)).expect("layers");
    assert_eq!(files.len(), layers.len());
    assert!(read.into_inner() > layers.iter().map(|layer| layer.size).sum());

    let first = files[0].as_ref().expect("the first step has files");
    assert!(first.iter().all(|file| file.kind == FileChangeKind::Added));
    let last = files.last().and_then(Option::as_ref).expect("files");
    let find = |path: &str| last.iter().find(|file| file.path == path);
    let added = find("made/file").expect("the new file");
    assert_eq!((added.kind, added.size), (FileChangeKind::Added, 6));
    assert!(find("made").is_some_and(|folder| folder.is_folder));
    assert_eq!(
        find("etc/passwd").map(|file| file.kind),
        Some(FileChangeKind::Changed)
    );
    assert_eq!(
        find("etc/group").map(|file| file.kind),
        Some(FileChangeKind::Deleted)
    );
    assert!(find("etc").is_none(), "only what's in it changed");

    let find = |path: &str| all.iter().find(|file| file.path == path);
    let added = find("made/file").expect("the new file");
    assert_eq!((added.size, added.step), (6, Some(files.len() - 1)));
    assert_eq!(find("bin/sh").and_then(|file| file.step), Some(0));
    assert!(find("etc/group").is_none(), "it was deleted");

    let missing = "localhost/tomis-test-nothing:1";
    assert!(
        sandbox
            .block_on(engine.image_files(missing, &AtomicU64::new(0)))
            .is_err()
    );
}

#[test]
#[ignore = "needs a container engine"]
fn a_container_tells_its_files_and_what_it_changed() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let read = |container: &str| {
        let read = AtomicU64::new(0);
        let files = sandbox.block_on(engine.container_files(container, &read));
        assert!(read.into_inner() > 0);
        files.expect("read the files")
    };
    let check = |files: &[StoredFile]| {
        let find = |path: &str| {
            let file = files.iter().find(|file| file.path == path);
            file.map(|file| (file.size, file.change))
        };
        assert_eq!(find("made/file"), Some((6, Some(FileChangeKind::Added))));
        assert_eq!(find("etc/group"), Some((0, Some(FileChangeKind::Deleted))));
        let passwd = find("etc/passwd").expect("it's still there");
        assert_eq!(passwd.1, Some(FileChangeKind::Changed));
        let etc = find("etc").expect("it's still there");
        assert_eq!(etc.1, Some(FileChangeKind::Changed));
        assert_eq!(find("bin").expect("every image has it").1, None);
    };

    let script = "mkdir /made; echo hello > /made/file; echo >> /etc/passwd; rm /etc/group; \
                  exec sleep 600";
    let running = sandbox.run_script("running", script, None);
    std::thread::sleep(Duration::from_millis(500));
    check(&read(&running));
    sandbox
        .block_on(engine.run_action(&running, ContainerAction::Stop))
        .expect("stop");
    check(&read(&running));

    let new = read(&sandbox.create("new", &["true"], None));
    assert!(new.iter().any(|file| file.path == "bin/sh"));
    assert!(
        new.iter()
            .all(|file| file.change != Some(FileChangeKind::Deleted))
    );

    let count = AtomicU64::new(0);
    let missing = engine.container_files("tomis-test-nothing", &count);
    assert!(sandbox.block_on(missing).is_err());
}

#[test]
#[ignore = "needs a container engine"]
fn a_volume_is_read_and_stays_as_it_is() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let volume = sandbox.volume("data");
    let empty = sandbox.volume("empty");
    let script = "mkdir -p /data/a/b; echo hello > /data/a/b/file; ln -s file /data/a/b/link; \
                  mkfifo /data/pipe";
    sandbox.fill("fill", &volume, script);
    let details = |volume: &str| {
        let target = Target::Volume(volume.to_owned());
        sandbox.block_on(engine.details(&target)).expect("details")
    };
    let before = [details(&volume), details(&empty)];

    let read = AtomicU64::new(0);
    let files = sandbox.block_on(engine.volume_files(&volume, &read));
    let files = files.expect("read the volume");
    let files: Vec<_> = files
        .iter()
        .map(|file| (file.path.as_str(), file.is_folder, file.size))
        .collect();
    assert_eq!(
        files,
        [
            ("a", true, 0),
            ("a/b", true, 0),
            ("a/b/file", false, 6),
            ("a/b/link", false, 0),
            ("pipe", false, 0)
        ]
    );
    assert!(read.into_inner() > 0);
    let nothing = sandbox.block_on(engine.volume_files(&empty, &AtomicU64::new(0)));
    assert_eq!(nothing.expect("read the volume"), []);
    // At the same time, and while the last ones are still cleaned up.
    for _ in 0..5 {
        let count = AtomicU64::new(0);
        let (one, two) = sandbox.block_on(async {
            tokio::join!(
                engine.volume_files(&volume, &count),
                engine.volume_files(&volume, &count)
            )
        });
        assert_eq!(one.expect("read the volume"), two.expect("read the volume"));
    }
    // Stopped halfway, wherever that is.
    for wait in [0, 20, 100, 200] {
        sandbox.block_on(async {
            let count = AtomicU64::new(0);
            let reading = engine.volume_files(&volume, &count);
            let _ = tokio::time::timeout(Duration::from_millis(wait), reading).await;
        });
    }

    // What it needed for that goes away, and the volumes don't.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let containers = sandbox.block_on(engine.containers()).expect("containers");
        let mut left = containers.iter().filter(|container| {
            container.name.starts_with("tomis-reader-")
                && [&volume, &empty]
                    .iter()
                    .any(|volume| container.volumes.contains(volume))
        });
        let Some(left) = left.next() else { break };
        assert!(Instant::now() < deadline, "{} is still there", left.name);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!([details(&volume), details(&empty)], before);

    // Looking for a volume that's gone doesn't bring it back.
    let missing = sandbox.name("missing");
    let result = sandbox.block_on(engine.volume_files(&missing, &AtomicU64::new(0)));
    assert!(matches!(result, Err(Error::Engine { status: 404, .. })));
    let volumes = sandbox.block_on(engine.volumes()).expect("volumes");
    assert!(volumes.iter().all(|volume| volume.name != missing));
}

#[test]
#[ignore = "needs a container engine"]
fn pods_are_listed_controlled_and_removed() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    if engine.info().kind == EngineKind::Docker {
        assert!(sandbox.block_on(engine.pods()).expect("list").is_empty());
        return;
    }
    let name = sandbox.pod("group");
    let find = || {
        let pods = sandbox.block_on(engine.pods()).expect("list the pods");
        pods.into_iter().find(|pod| pod.name == name)
    };
    let pod = find().expect("the pod is listed");
    assert_eq!(pod.state, PodState::Running);
    let members: Vec<_> = pod.containers.iter().map(|member| &member.name).collect();
    assert_eq!(members, [&sandbox.name("group-member")]);
    for (action, state) in [
        (ContainerAction::Pause, PodState::Paused),
        (ContainerAction::Resume, PodState::Running),
        (ContainerAction::Start, PodState::Running),
        (ContainerAction::Kill, PodState::Stopped),
    ] {
        sandbox
            .block_on(engine.run_pod_action(&pod.id, action))
            .expect("run the action");
        assert_eq!(find().map(|pod| pod.state), Some(state), "{action:?}");
    }
    sandbox
        .block_on(engine.remove_pod(&pod.id))
        .expect("remove the pod");
    assert_eq!(find(), None);
}

#[test]
#[ignore = "needs a container engine"]
fn a_compose_project_goes_up_and_down() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let file = sandbox.compose_file("shop");
    let source = Source::open(&file).expect("open the file");
    let tools = sandbox.block_on(Tools::find(engine.info().kind));
    let problem = tools.problem(Some(&source));
    let is_expected = std::env::var("TOMIS_TEST_COMPOSE").is_ok_and(|value| !value.is_empty());
    if !is_expected && problem.is_some() {
        eprintln!("skipped: {problem:?}");
        return;
    }
    let run = |source: &Source, project: Option<&str>, action| {
        let output = tools.run(source, project, action, engine.endpoint());
        let output: Vec<_> = sandbox.block_on(output.collect());
        for line in &output {
            assert!(line.is_ok(), "{output:#?}");
        }
    };
    let project = || {
        let containers = sandbox.block_on(engine.containers()).expect("list");
        let projects = Project::list(&containers).into_iter();
        let mut projects = projects.filter(|project| {
            let source = project.source.as_ref();
            source.is_some_and(|source| source.files == [file.as_path()])
        });
        projects.next()
    };
    let volumes = |project: &str| {
        let volumes = sandbox.block_on(engine.volumes()).expect("list");
        let ours = |volume: &&Volume| volume.compose_project.as_deref() == Some(project);
        volumes.iter().filter(ours).count()
    };

    run(&source, None, ComposeAction::Up(UpOptions::default()));
    let up = project().expect("the project is recognised by its containers");
    assert_eq!(up.name, source.likely_name());
    assert_eq!(up.containers.len(), 1);
    assert!(up.containers[0].state.is_running());
    assert_eq!(volumes(&up.name), 1);

    let source = up.source.expect("the files are known");
    let down = |with_volumes| ComposeAction::Down { with_volumes };
    run(&source, Some(&up.name), down(false));
    assert!(project().is_none());
    assert_eq!(volumes(&up.name), 1, "volumes stay unless asked otherwise");

    run(
        &source,
        Some(&up.name),
        ComposeAction::Up(UpOptions::default()),
    );
    run(&source, Some(&up.name), down(true));
    assert!(project().is_none());
    assert_eq!(volumes(&up.name), 0);

    let text = std::fs::read_to_string(&file).expect("read the file");
    let more = "services:
  idle:
    extends: { service: web }
  debug:
    extends: { service: web }
    profiles: [debug]
";
    std::fs::write(&file, text.replacen("services:\n", more, 1)).expect("add services");
    let configuration = || {
        let reading = tools.configuration(&source, Some(&up.name), engine.endpoint());
        sandbox.block_on(reading).expect("read the configuration")
    };
    let read = configuration();
    let services: Vec<_> = read.services.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(services, ["debug", "idle", "web"]);
    let debug = read.service("debug").expect("it's in the file");
    assert_eq!(debug.profiles, ["debug"]);
    let web = read.service("web").expect("it's in the file");
    assert!(web.image.is_some());
    assert!(read.text.contains("stop_grace_period"));
    // The one in a profile can be started by itself, and doesn't stay behind.
    for service in ["web", "debug"] {
        let action = ComposeAction::UpService(service.to_owned());
        run(&source, Some(&up.name), action);
        let one = project().expect("one service is up");
        let compose = one.containers.iter().map(|one| one.compose.as_ref());
        let running: Vec<_> = compose.map(|one| one.map(|one| &*one.service)).collect();
        assert_eq!(running, [Some(service)]);
        run(&source, Some(&up.name), down(true));
        assert!(project().is_none());
    }

    let members = || {
        let project = project().expect("it's up");
        let members = project.containers.into_iter().map(|container| {
            let service = container.compose.as_ref().map(|one| one.service.clone());
            (service.unwrap_or_default(), container)
        });
        members.collect::<BTreeMap<_, _>>()
    };
    let up_with = |options| run(&source, Some(&up.name), ComposeAction::Up(options));
    up_with(UpOptions {
        profiles: ["debug".to_owned()].into(),
        ..UpOptions::default()
    });
    let first = members();
    let names: Vec<_> = first.keys().map(String::as_str).collect();
    assert_eq!(names, ["debug", "idle", "web"]);
    up_with(UpOptions::default());
    // Older versions of Podman give a network's name for its ID. Docker Compose
    // takes that for another network, and recreates the container each time.
    let is_mixed = engine.info().kind == EngineKind::Podman
        && source.started_with == Some(ToolKind::DockerCompose);
    if !is_mixed {
        assert_eq!(members()["web"].id, first["web"].id, "nothing has changed");
    }
    up_with(UpOptions {
        recreate: true,
        ..UpOptions::default()
    });
    assert_ne!(members()["web"].id, first["web"].id);

    // A service that goes from the file leaves its container behind.
    std::fs::write(&file, &text).expect("remove the services");
    let read = configuration();
    for (service, container) in members() {
        assert_eq!(read.is_leftover(&container), service != "web", "{service}");
        if read.is_leftover(&container) {
            let removing = engine.remove_container(&container.id, false);
            sandbox.block_on(removing).expect("remove it");
        }
    }
    up_with(UpOptions::default());
    let members = members();
    assert_eq!(members.len(), 1);
    assert!(members["web"].state.is_running());
    run(&source, Some(&up.name), down(true));
}
