//! Uses the real UI on a real engine and saves what it looks like.
//!
//! `cargo test -p tomis --test tour` writes to `target/tour`. Add `-- ` and the
//! name of a part to run only that: containers, settings, stats, create,
//! projects, project-tabs, terminal-panel, pods, machines, resources or reconnect. The part called readme
//! makes the pictures in `docs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::component::{ActiveTheme as _, ThemeMode};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, App, HeadlessAppContext, MouseButton, QuitMode, Window, px, size};
use tomis::SettingsFile;
use tomis_engine::compose::{ComposeAction, Project, Source, Tools, UpOptions};
use tomis_engine::{EngineKind, Environment, Target};
use tomis_testing::Sandbox;

struct Tour {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    output: PathBuf,
    /// Removed with the tour.
    settings_folder: Option<tempfile::TempDir>,
}

impl Tour {
    /// Starts with the usual settings, whatever the user's own are.
    fn start(environment: Environment) -> Self {
        Self::start_with_projects(environment, serde_json::json!([]))
    }

    /// Starts as if these projects had been opened before. The system's file
    /// dialog, which opens them, can't be used from here.
    fn start_with_projects(environment: Environment, projects: serde_json::Value) -> Self {
        let folder = tempfile::tempdir().expect("create a folder");
        let path = folder.path().join("settings.json");
        Self::remember_update(&path, env!("CARGO_PKG_VERSION"));
        let state = folder.path().join("state.json");
        let text = std::fs::read(&state).expect("read the state");
        let mut kept: serde_json::Value = serde_json::from_slice(&text).expect("it's JSON");
        kept["projects"] = projects;
        std::fs::write(&state, kept.to_string()).expect("write the state");
        let settings = SettingsFile::at(path);
        let mut tour = Self::start_with(environment, settings);
        tour.settings_folder = Some(folder);
        tour
    }

    /// Starts the app as if it had just looked for updates and found this one,
    /// so that it doesn't ask GitHub.
    fn remember_update(settings: &Path, version: &str) {
        let folder = settings.parent().expect("a folder");
        std::fs::create_dir_all(folder).expect("create the folder");
        let now = jiff::Timestamp::now();
        let state = format!(
            r#"{{"update_check": {{"checked_at": "{now}", "latest_version": "{version}"}}}}"#
        );
        std::fs::write(folder.join("state.json"), state).expect("write the state");
    }

    fn start_with(environment: Environment, settings: SettingsFile) -> Self {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(tomis::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(tomis::init);
        let opening = cx.update(|cx| {
            tomis::start(environment, settings, cx);
            tomis::open_window(cx)
        });
        let window = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open the window");
        let output = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../tour");
        std::fs::create_dir_all(&output).expect("create the output folder");
        Self {
            cx,
            window,
            output,
            settings_folder: None,
        }
    }

    /// Closes the window and opens another, as the tray icon does.
    fn reopen(&mut self) {
        self.cx.update(|cx| cx.set_quit_mode(QuitMode::Explicit));
        self.update(|window, _| window.remove_window());
        for _ in 0..10 {
            self.step();
        }
        let opening = self.cx.update(tomis::open_window);
        self.window = self
            .cx
            .foreground_executor()
            .block_test(opening)
            .expect("open the window again");
    }

    /// Lets real time pass for the engine and the app alike.
    fn step(&mut self) {
        const STEP: Duration = Duration::from_millis(20);
        self.cx.run_until_parked();
        std::thread::sleep(STEP);
        self.cx.advance_clock(STEP);
        self.cx.run_until_parked();
    }

    fn update<R>(&mut self, action: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                action(window, cx)
            })
            .expect("the window is open")
    }

    fn wait_for(&mut self, what: &str, mut condition: impl FnMut(&Window, &mut App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !self.update(|window, cx| condition(window, cx)) {
            if Instant::now() > deadline {
                let picture = format!("failed-{}", std::process::id());
                self.save(&picture);
                panic!("waited too long for {what}; see {picture}.png");
            }
            self.step();
        }
    }

    fn wait_for_label(&mut self, label: &str) {
        self.wait_for(label, |window, _| {
            !window.find_all_by_label(label).is_empty()
        });
    }

    /// Clicks the first thing with this label once it's there.
    fn click_label(&mut self, label: &str) {
        self.wait_for_label(label);
        self.update(|window, cx| {
            let target = window.find_all_by_label(label)[0].bounds().center();
            window.pointer_down(target, MouseButton::Left, cx);
            window.pointer_up(target, MouseButton::Left, cx);
        });
        self.step();
    }

    fn click(&mut self, id: &'static str) {
        self.wait_for(id, |window, _| {
            window
                .try_find(id)
                .is_some_and(|element| element.disabled() != Some(true))
        });
        self.update(|window, cx| window.click(id, cx));
        self.step();
    }

    /// Clicks the button that closes a dialog, and waits until it has faded.
    /// Until then it takes the clicks meant for what's below it.
    fn close_dialog(&mut self, button: &'static str) {
        self.click(button);
        self.wait_for("the dialog to close", |window, _| {
            window.try_find(button).is_none()
        });
    }

    /// Replaces what's in the input with this label.
    fn fill(&mut self, label: &str, text: &str) {
        self.click_label(label);
        self.retype(text);
    }

    /// Replaces what's in the focused input.
    fn retype(&mut self, text: &str) {
        let all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        self.update(|window, cx| {
            window.press(all, cx);
            window.input(text, cx);
        });
        self.step();
    }

    /// Filters the images, as a long list only draws those in sight.
    fn click_image(&mut self, name: &str) {
        self.click("filter-images");
        self.retype(name);
        self.click_label(name);
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.update(|window, cx| {
            window.resize(size(px(width), px(height)));
            // Nobody else says so when there's no screen.
            window.bounds_changed(cx);
        });
        self.step();
    }

    /// Lets something settle that can't be seen from outside.
    fn pause(&mut self) {
        for _ in 0..50 {
            self.step();
        }
    }

    fn save(&mut self, name: &str) {
        self.update(|_, _| ());
        let image = self
            .cx
            .capture_screenshot(self.window)
            .expect("draw the window");
        let path = self.output.join(format!("{name}.png"));
        image.save(&path).expect("save the screenshot");
        println!("saved {}", path.display());
    }
}

/// Passes connections on to the engine, so the tour can cut them without
/// stopping the engine itself.
#[cfg(unix)]
mod relay {
    use std::io;
    use std::net::Shutdown;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::thread;

    pub struct Relay {
        path: PathBuf,
        /// `None` once it's stopped.
        open: Arc<Mutex<Option<Vec<UnixStream>>>>,
    }

    impl Relay {
        pub fn start(path: &Path, engine: &Path) -> Self {
            // Left behind by a run that didn't finish.
            let _ = std::fs::remove_file(path);
            let listener = UnixListener::bind(path).expect("listen for the app");
            let open = Arc::new(Mutex::new(Some(Vec::new())));
            let (engine, streams) = (engine.to_owned(), open.clone());
            thread::spawn(move || {
                for app in listener.incoming() {
                    let app = app.expect("accept");
                    let engine = UnixStream::connect(&engine).expect("reach the engine");
                    let mut streams = streams.lock().expect("lock");
                    let Some(streams) = streams.as_mut() else {
                        return;
                    };
                    streams.extend([copy(&app), copy(&engine)]);
                    pass_on(copy(&app), copy(&engine));
                    pass_on(engine, app);
                }
            });
            Self {
                path: path.to_owned(),
                open,
            }
        }

        pub fn stop(self) {
            let streams = self.open.lock().expect("lock").take();
            // Wakes the listener, which then sees that it's over.
            let _ = UnixStream::connect(&self.path);
            let _ = std::fs::remove_file(&self.path);
            for stream in streams.into_iter().flatten() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    fn copy(stream: &UnixStream) -> UnixStream {
        stream.try_clone().expect("copy the handle")
    }

    fn pass_on(mut from: UnixStream, mut to: UnixStream) {
        thread::spawn(move || {
            let _ = io::copy(&mut from, &mut to);
            let _ = to.shutdown(Shutdown::Write);
        });
    }
}

/// Loses the connection and gets it back.
#[cfg(unix)]
fn reconnect() {
    let sandbox = Sandbox::new();
    sandbox.create("created", &["true"], None);
    let tomis_engine::Endpoint::Unix(engine) = sandbox.engine().endpoint() else {
        return;
    };
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("relay.sock");
    let relay = relay::Relay::start(&path, engine);
    let mut tour = Tour::start(Environment {
        docker_host: Some(format!("unix://{}", path.display())),
        ..Environment::current()
    });
    let info = sandbox.engine().info();
    let connected = format!("Engine: {} {}", info.kind.label(), info.version);
    let created = sandbox.name("created");
    tour.wait_for_label(&created);
    // Some desktops, such as GNOME, draw no title bar if the app doesn't.
    tour.update(|window, _| {
        assert!(window.find("title-bar").visible());
    });
    tour.click("switch-engine");
    tour.wait_for_label("Look again");
    tour.pause();
    tour.save("engines");
    tour.update(|window, cx| window.press("escape", cx));
    let ticker = sandbox.name("ticker");
    sandbox.run_script("ticker", "while true; do echo tick; sleep 1; done", None);
    tour.click_label(&ticker);
    tour.click_label("Logs");
    tour.pause();

    relay.stop();
    tour.wait_for_label(&format!("{connected}, not answering"));
    tour.save("lost");
    let relay = relay::Relay::start(&path, engine);
    tour.wait_for_label(&connected);
    // The list is live again.
    sandbox.run("after", None);
    tour.wait_for_label(&sandbox.name("after"));
    for _ in 0..4 {
        tour.pause();
    }
    tour.save("reconnected");
    relay.stop();
}

/// Lists an image under its repository, and that under its registry. A click
/// on either collapses it.
fn group_images(tour: &mut Tour, image: &str) {
    let repository = image
        .rsplit_once(':')
        .map_or(image, |(repository, _)| repository);
    let (registry, path) = tomis_engine::resources::split_registry(repository);
    let gone = |tour: &mut Tour, label: &str| {
        let label = label.to_owned();
        tour.wait_for("it to go", move |window, _| {
            window.find_all_by_label(&label).is_empty()
        });
    };
    let pick = |tour: &mut Tour, grouping: &str| {
        tour.click("group");
        tour.click_label(grouping);
    };
    tour.pause();
    tour.save("images-grouped");
    // The others may leave no room for it.
    tour.click("filter-images");
    tour.retype(image);
    tour.wait_for_label(image);
    // That's how they are until something else is picked.
    tour.wait_for_label(repository);
    pick(tour, "By registry");
    tour.wait_for_label(registry);
    gone(tour, repository);
    pick(tour, "By registry and repository");
    tour.wait_for_label(path);
    tour.pause();
    tour.save("images-by-registry");
    tour.click_label(registry);
    gone(tour, path);
    tour.click_label(registry);
    tour.click_label(path);
    gone(tour, image);
    // Whatever the filter finds is in view again.
    tour.click("filter-images");
    tour.retype(repository);
    tour.wait_for_label(image);
    tour.retype(image);
    pick(tour, "By repository");
    tour.wait_for_label(repository);
    tour.pause();
    tour.save("images-by-repository");
    pick(tour, "Not grouped");
    gone(tour, repository);
}

/// Looks at images, volumes and networks, and removes what the tour made.
fn resources() {
    let sandbox = Sandbox::new();
    let volume = sandbox.volume("data");
    let script = "mkdir -p /data/logs/old; seq 9999 > /data/logs/today; seq 99 > /data/notes";
    sandbox.fill("fill", &volume, script);
    let network = sandbox.name("net");
    sandbox.network("net");
    let user = sandbox.create_with("user", &volume, &network);
    let image = sandbox.image("app", &user);
    let mut tour = Tour::start(Environment::current());

    tour.click_label("Images");
    group_images(&mut tour, &image);
    tour.click_image(&image);
    tour.wait_for_label("Remove");
    tour.pause();
    tour.save("images");
    tour.click_label("Layers");
    tour.wait_for("the layers", |window, _| {
        window.try_find(("layer", 0_usize)).is_some()
    });
    tour.update(|window, cx| window.click(("layer", 0_usize), cx));
    tour.wait_for("the whole instruction", |window, _| {
        !window.find_all_by_label("Copy the instruction").is_empty()
    });
    tour.pause();
    tour.save("layers");
    tour.click_label("Show files");
    // Every image has this folder.
    tour.click_label("etc, added");
    tour.wait_for("its files", |window, _| {
        window.find_all_by_label("etc, added")[0].expanded() == Some(true)
    });
    tour.pause();
    tour.save("layer-files");
    // They were read already, so this doesn't ask.
    tour.click_label("Files");
    tour.click_label("etc");
    tour.wait_for("the files of the image", |window, _| {
        window.find_all_by_label("etc")[0].expanded() == Some(true)
    });
    tour.pause();
    tour.save("image-files");
    tour.click("remove-resource");
    tour.close_dialog("ok");
    tour.wait_for("the image to go", |window, _| {
        window.find_all_by_label(&image).is_empty()
    });

    // A download that can't work says why, until it's dismissed.
    tour.click("pull-image");
    tour.pause();
    tour.update(|window, cx| {
        window.input("docker.io/library/busybox:no-such-version", cx);
    });
    tour.save("pull");
    tour.close_dialog("ok");
    tour.click_label("Dismiss");
    tour.wait_for("the failure to go", |window, _| {
        window.find_all_by_label("Dismiss").is_empty()
    });

    // What a container uses can't be removed.
    tour.click_label("Volumes");
    tour.click_label(&volume);
    tour.pause();
    tour.save("volumes");
    tour.click_label("Files");
    tour.click_label("Show files");
    tour.click_label("logs");
    tour.wait_for_label("today");
    tour.pause();
    tour.save("volume-files");
    tour.click_label("Read again");
    tour.wait_for("the folder to be closed again", |window, _| {
        window
            .find_all_by_label("logs")
            .iter()
            .any(|folder| folder.expanded() == Some(false))
    });
    tour.update(|window, _| {
        assert_eq!(window.find("remove-resource").disabled(), Some(true));
    });
    tour.click_label("Networks");
    tour.click_label(&network);
    tour.pause();
    tour.save("networks");
    tour.update(|window, _| {
        assert_eq!(window.find("remove-resource").disabled(), Some(true));
    });
    sandbox
        .block_on(sandbox.engine().remove_container(&user, false))
        .expect("remove the container");
    tour.click("remove-resource");
    tour.close_dialog("ok");
    tour.wait_for("the network to go", |window, _| {
        window.find_all_by_label(&network).is_empty()
    });

    tour.click_label("Volumes");
    tour.click("remove-unused");
    tour.wait_for("the confirmation", |window, _| {
        window.try_find("ok").is_some()
    });
    tour.click("include-named");
    tour.pause();
    tour.save("unused");
    // This removes everything unused, so only where nothing is worth keeping.
    if std::env::var_os("TOMIS_TEST_DISPOSABLE").is_some() {
        tour.close_dialog("ok");
        tour.wait_for("the volume to go", |window, _| {
            window.find_all_by_label(&volume).is_empty()
        });
    } else {
        tour.close_dialog("cancel");
        tour.pause();
        let target = Target::Volume(volume);
        let kept = sandbox.block_on(sandbox.engine().details(&target));
        assert!(kept.is_ok(), "cancelling must not remove anything");
    }
}

/// Has Tomis start at login, in a process where that's not the user's own.
#[cfg(target_os = "linux")]
fn login() {
    let folder = tempfile::tempdir().expect("create a folder");
    let status = std::process::Command::new(std::env::current_exe().expect("this program"))
        .arg("with-own-config")
        .arg(folder.path())
        .env("XDG_CONFIG_HOME", folder.path())
        .status()
        .expect("run this program");
    assert!(status.success(), "the login part failed");
}

#[cfg(target_os = "linux")]
fn with_own_config(folder: &Path) {
    let entry = folder.join("autostart/tomis.desktop");
    let mut tour = Tour::start(Environment::current());
    tour.click_label("Settings");
    tour.click_label("General");
    tour.click("start-at-login");
    let text = std::fs::read_to_string(&entry).expect("read the entry");
    let program = std::env::current_exe().expect("this program");
    let command = format!("Exec=\"{}\" --hidden", program.display());
    assert!(text.lines().any(|line| line == command), "{text}");
    tour.click("start-at-login");
    assert!(!entry.exists());
}

/// Finds everything as it was after the window was closed.
fn reopened() {
    let sandbox = Sandbox::new();
    sandbox.run_script("kept", "exec sleep 600", None);
    let name = sandbox.name("kept");
    let mut tour = Tour::start(Environment::current());
    tour.wait_for_label(&name);
    tour.reopen();
    // At once, because nothing has to be loaded again.
    tour.update(|window, _| assert!(!window.find_all_by_label(&name).is_empty()));
    tour.click_label(&name);
    tour.wait_for_label("Logs");
    // What changes elsewhere doesn't close it.
    sandbox.run_script("other", "exec sleep 600", None);
    tour.wait_for_label(&sandbox.name("other"));
    tour.update(|window, _| assert!(!window.find_all_by_label("Logs").is_empty()));
}

/// Shows a real download, then stops it. The image must not be here yet.
fn pull(image: &str) {
    let mut tour = Tour::start(Environment::current());
    tour.click_label("Images");
    tour.click("pull-image");
    tour.pause();
    tour.update(|window, cx| window.input(image, cx));
    tour.click("ok");
    for _ in 0..4 {
        tour.pause();
    }
    tour.save("pulling");
    // It goes on without the window.
    tour.reopen();
    tour.click_label("Images");
    tour.click_label("Stop");
    tour.wait_for("the download to stop", |window, _| {
        window.find_all_by_label("Stop").is_empty()
    });
}

/// What it looks like without an engine. Only works where there is none.
fn without_engine() {
    let mut tour = Tour::start(Environment::current());
    tour.wait_for_label("Engine: No engine");
    tour.save("no-engine");
}

const LOGS: &str = "
echo 'Listening on port 80'
for i in $(seq 1 60); do echo \"GET /items/$i 200\"; done
echo 'Error: could not reach the database' >&2
exec sleep 600
";

fn main() {
    // A plain shell for the terminals, which leaves their titles alone. Nothing
    // else runs yet that could read the variable meanwhile.
    #[cfg(unix)]
    unsafe {
        std::env::set_var("SHELL", "/bin/sh");
    }
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["without-engine"] => without_engine(),
        ["pull", image] => pull(image),
        ["containers"] => containers(),
        ["reopened"] => reopened(),
        ["settings"] => settings(),
        #[cfg(target_os = "linux")]
        ["login"] => login(),
        #[cfg(target_os = "linux")]
        ["with-own-config", folder] => with_own_config(Path::new(folder)),
        ["stats"] => stats(),
        ["create"] => create(),
        ["projects"] => projects(),
        ["project-tabs"] => project_tabs(),
        ["terminal-panel"] => terminal_panel(),
        ["pods"] => pods(),
        ["readme"] => readme(),
        #[cfg(unix)]
        ["machines"] => machines(),
        #[cfg(unix)]
        ["with-fake-podman", folder] => with_fake_podman(Path::new(folder)),
        ["resources"] => resources(),
        #[cfg(unix)]
        ["reconnect"] => reconnect(),
        [] => {
            containers();
            reopened();
            settings();
            #[cfg(target_os = "linux")]
            login();
            stats();
            create();
            projects();
            project_tabs();
            terminal_panel();
            pods();
            #[cfg(unix)]
            machines();
            resources();
            #[cfg(unix)]
            reconnect();
        }
        ref unknown => panic!("there is no part called {unknown:?}"),
    }
    println!("tour finished");
}

/// Measures a container that has something to do, then one without a shell.
fn stats() {
    let sandbox = Sandbox::new();
    let busy = "while true; do head -c 3000000 /dev/zero > /tmp/x; sync; sleep 0.2; done";
    sandbox.run_script("busy", busy, None);
    sandbox.run_script("bare", "rm /bin/sh; exec sleep 600", None);
    let mut tour = Tour::start(Environment::current());
    tour.click_label(&sandbox.name("busy"));
    tour.click_label("Stats");
    // The scale's middle is only written once there's something to draw, and
    // Podman measures every 5 seconds.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(22) {
        tour.step();
    }
    tour.save("stats");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Dark, cx));
    tour.step();
    tour.save("stats-dark");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Light, cx));
    tour.click_label(&sandbox.name("bare"));
    tour.click_label("Terminal");
    tour.wait_for("the terminal to give up", |window, _| {
        window.try_find("open-shell").is_some()
    });
    tour.pause();
    tour.save("no-shell");
}

/// Fills in the form for a new container, with mistakes on the way.
fn create() {
    let sandbox = Sandbox::new();
    let volume = sandbox.volume("data");
    let base = sandbox.create("base", &["true"], None);
    // Containers take over its label, so the sandbox cleans them up.
    let image = sandbox.image("app", &base);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("take a port");
    let address = taken.local_addr().expect("an address").to_string();
    let name = sandbox.name("made");

    let mut tour = Tour::start(Environment::current());
    tour.click_label("Images");
    tour.click_image(&image);
    tour.click("run-image");
    tour.pause();
    tour.save("create-empty");
    // The table behind it has a "Name" as well.
    tour.click("new-name");
    tour.retype("no good name");
    tour.fill("Command", "sleep 600");
    tour.click("add-port");
    tour.fill("Port on this computer", &address);
    tour.click("add-variable");
    tour.fill("Variable", "GREETING");
    tour.fill("Its value", "good day");
    tour.click("add-mount");
    tour.fill("Folder or volume", &volume);
    tour.fill("Path in the container", "data");
    tour.fill("Memory limit", "lots");
    tour.click("create");
    tour.pause();
    tour.save("create-mistakes");

    tour.click("new-name");
    tour.retype(&name);
    tour.fill("Port in the container", "80");
    tour.fill("Path in the container", "/data");
    tour.fill("Memory limit", "64m");
    tour.click("create");
    tour.wait_for("the port to be refused", |window, _| {
        // The form can only be changed when nothing is going on.
        window
            .try_find("add-port")
            .is_some_and(|button| button.disabled() != Some(true))
    });
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Dark, cx));
    tour.save("create-refused");
    drop(taken);
    tour.click("create");
    tour.wait_for("the new container", |window, _| {
        window.try_find("container-stop").is_some()
    });
    tour.pause();
    tour.save("created");
    let containers = sandbox.block_on(sandbox.engine().containers());
    let containers = containers.expect("list the containers");
    assert!(containers.iter().any(|container| container.name == name
        && container.state.is_running()
        && container.volumes == [volume.as_str()]));

    // Closing the window right away doesn't stop it.
    let unseen = sandbox.name("unseen");
    tour.click_label("Images");
    tour.click("run-image");
    tour.pause();
    tour.click("new-name");
    tour.retype(&unseen);
    tour.fill("Command", "sleep 600");
    tour.update(|window, cx| window.click("create", cx));
    tour.reopen();
    tour.wait_for_label(&unseen);

    // Nor does it stop a download, which can still be stopped by hand. This
    // one never gets anywhere.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("take a port");
    let address = silent.local_addr().expect("an address");
    let silent_image = format!("{address}/silent:1");
    let start_download = |tour: &mut Tour| {
        tour.click_image(&image);
        tour.click("run-image");
        tour.pause();
        tour.click("new-image");
        tour.retype(&silent_image);
        tour.click("create");
        // It's in the list behind the form.
        tour.wait_for_label("Stop");
    };
    let wait_for_end = |tour: &mut Tour| {
        tour.wait_for("the download to stop", |window, _| {
            window.find_all_by_label("Stop").is_empty()
        });
    };
    tour.click_label("Images");
    start_download(&mut tour);
    tour.close_dialog("cancel-create");
    wait_for_end(&mut tour);
    start_download(&mut tour);
    tour.reopen();
    tour.click_label("Images");
    tour.wait_for_label("Stop");
    tour.save("create-download");
    tour.click_label("Stop");
    wait_for_end(&mut tour);
}

/// Starts a project that has no containers yet and takes it down again.
fn projects() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let file = sandbox.compose_file("shop");
    let source = Source::open(&file).expect("open the file");
    let name = source.likely_name();
    let tools = sandbox.block_on(Tools::find(engine.info().kind));
    let can_start = tools.problem(Some(&source)).is_none();
    let containers = || {
        let containers = sandbox.block_on(engine.containers()).expect("list");
        let ours = |project: &Project| project.name == name;
        let project = Project::list(&containers).into_iter().find(ours);
        project.map_or(0, |project| project.containers.len())
    };

    let mut opened = serde_json::to_value(&source).expect("it can be saved");
    opened["engine"] = engine.endpoint().to_string().into();
    opened["name"] = name.as_str().into();
    let projects = serde_json::json!([opened]);
    let mut tour = Tour::start_with_projects(Environment::current(), projects);
    tour.click_label("Projects");
    tour.click_label(&name);
    tour.wait_for("the project's panel", |window, _| {
        window.try_find("close-panel").is_some()
    });
    tour.pause();
    tour.save("project-new");
    if !can_start {
        println!("no Compose tool, so the project can't be started");
        return;
    }
    // Its only service, so it does the same as the button for the project.
    tour.click("service-up");
    tour.wait_for("the project to run", |window, _| {
        window.try_find("project-stop").is_some()
            && window
                .try_find("project-down")
                .is_some_and(|button| button.disabled() != Some(true))
    });
    tour.pause();
    tour.save("project-up");
    tour.click("close-output");
    tour.wait_for("the output to close", |window, _| {
        window.try_find("close-output").is_none() && window.try_find("project-down").is_some()
    });
    assert_eq!(containers(), 1);
    tour.click("project-down");
    tour.pause();
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Dark, cx));
    tour.save("project-down");
    tour.click("ok");
    tour.pause();
    tour.wait_for("the project to be down", |window, _| {
        window
            .try_find("project-forget")
            .is_some_and(|button| button.disabled() != Some(true))
    });
    tour.save("project-gone");
    assert_eq!(containers(), 0);
    let volume = Target::Volume(format!("{name}_data"));
    let kept = sandbox.block_on(engine.details(&volume));
    assert!(kept.is_ok(), "the volume must stay unless it's ticked");
}

/// Opens terminals on this computer, by themselves and in a project's folder.
fn terminal_panel() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let file = sandbox.compose_file("desk");
    let source = Source::open(&file).expect("open the file");
    let name = source.likely_name();
    let folder = source.folder.clone();
    let mut opened = serde_json::to_value(&source).expect("it can be saved");
    opened["engine"] = engine.endpoint().to_string().into();
    opened["name"] = name.as_str().into();
    let projects = serde_json::json!([opened]);
    let mut tour = Tour::start_with_projects(Environment::current(), projects);
    let tabs = |tour: &mut Tour, label: &str| {
        tour.update(|window, _| window.find_all_by_label(label).len())
    };
    let is_open = |window: &Window| window.try_find("bottom-panel").is_some();

    let home = dirs::home_dir().expect("a home folder");
    let home = home.file_name().expect("a name").to_string_lossy();
    let at_home = format!("Terminal in {home}");
    tour.click("toggle-panel");
    tour.wait_for_label(&at_home);
    // The shell must be up before typing, or the first keys could be lost.
    tour.pause();
    tour.update(|window, cx| {
        window.input("pwd", cx);
        window.press("enter", cx);
    });
    tour.pause();
    tour.save("panel");

    // Tab is for the program, not for moving on to the next button.
    let typed = tempfile::NamedTempFile::new().expect("a file");
    let command = format!("cat > '{}'", typed.path().display());
    tour.update(|window, cx| {
        window.input(&command, cx);
        window.press("enter", cx);
    });
    tour.pause();
    tour.update(|window, cx| {
        window.input("a", cx);
        window.press("tab", cx);
        window.input("b", cx);
        window.press("enter", cx);
        window.press("ctrl-d", cx);
    });
    tour.wait_for("what was typed", |_, _| {
        std::fs::read(typed.path()).is_ok_and(|text| text == b"a\tb\n")
    });

    // The tab takes the name that a program gives the terminal.
    tour.update(|window, cx| {
        window.input("printf '\\033]0;named by the tour\\007'", cx);
        window.press("enter", cx);
    });
    tour.wait_for_label("Terminal: named by the tour");
    tour.save("panel-title");
    tour.update(|window, cx| {
        window.input("printf '\\033]0;\\007'", cx);
        window.press("enter", cx);
    });
    tour.wait_for_label(&at_home);

    // A program that asks for the mouse is told where it's pressed and let go.
    let clicked = tempfile::NamedTempFile::new().expect("a file");
    let command = format!(
        "printf '\\033[?1000h\\033[?1006h'; cat > '{}'; printf '\\033[?1000l'",
        clicked.path().display()
    );
    tour.update(|window, cx| {
        window.input(&command, cx);
        window.press("enter", cx);
    });
    tour.pause();
    tour.update(|window, cx| {
        let area = window.find("terminal").bounds();
        let place = area.origin + gpui_kit::point(px(40.), px(30.));
        window.pointer_down(place, MouseButton::Left, cx);
        window.pointer_up(place, MouseButton::Left, cx);
        window.press("enter", cx);
        window.press("ctrl-d", cx);
    });
    tour.wait_for("what was clicked", |_, _| {
        std::fs::read(clicked.path()).is_ok_and(|text| text == b"\x1b[<0;5;2M\x1b[<0;5;2m\n")
    });
    tour.pause();

    // The height it's dragged to is kept for the next time.
    let kept = tour.settings_folder.as_ref().expect("a folder");
    let state = kept.path().join("state.json");
    let saved_height = || {
        let text = std::fs::read(&state).expect("read the state");
        let state: serde_json::Value = serde_json::from_slice(&text).expect("it's JSON");
        state["panel"]["height"].as_u64()
    };
    assert_eq!(saved_height(), None, "nothing is kept before it's dragged");
    let edge = tour.update(|window, cx| {
        let panel = window.find("bottom-panel").bounds();
        let edge = gpui_kit::point(panel.center().x, panel.top());
        window.pointer_down(edge, MouseButton::Left, cx);
        edge
    });
    let mut to = edge;
    // The first move only starts it.
    for up in [5., 60.] {
        to = edge - gpui_kit::point(px(0.), px(up));
        tour.update(|window, cx| window.pointer_move(to, Some(MouseButton::Left), cx));
        tour.step();
    }
    tour.update(|window, cx| window.pointer_up(to, MouseButton::Left, cx));
    tour.pause();
    assert_eq!(saved_height(), Some(320));

    // The corner where it meets the sidebar resizes both.
    let width = sidebar_width(&mut tour);
    let corner = tour.update(|window, cx| {
        let corner = window.find("resize-both").bounds().center();
        window.pointer_down(corner, MouseButton::Left, cx);
        corner
    });
    for (right, up) in [(5., 5.), (40., 30.)] {
        to = corner + gpui_kit::point(px(right), px(-up));
        tour.update(|window, cx| window.pointer_move(to, Some(MouseButton::Left), cx));
        tour.step();
    }
    tour.pause();
    tour.save("panel-corner");
    tour.update(|window, _| {
        for edge in ["sidebar-edge-mark", "panel-edge-mark"] {
            assert!(window.try_find(edge).is_some(), "{edge} while dragging");
        }
    });
    tour.update(|window, cx| {
        window.pointer_up(to, MouseButton::Left, cx);
        window.pointer_move(to + gpui_kit::point(px(100.), px(-100.)), None, cx);
    });
    tour.pause();
    tour.update(|window, _| {
        for edge in ["sidebar-edge-mark", "panel-edge-mark"] {
            assert!(window.try_find(edge).is_none(), "{edge} afterwards");
        }
    });
    assert_eq!(saved_height(), Some(350));
    let wider = sidebar_width(&mut tour) - width;
    assert!((wider - px(40.)).abs() <= px(2.), "{wider:?}");
    tour.update(|window, _| {
        let panel = window.find("bottom-panel").bounds();
        let corner = window.find("resize-both").bounds().center();
        assert_eq!(corner.y, panel.top(), "the corner follows");
    });

    // The key hides it and brings back what was in it.
    tour.update(|window, cx| window.press("ctrl-`", cx));
    tour.wait_for("the panel to hide", |window, _| !is_open(window));
    tour.update(|window, cx| window.press("ctrl-`", cx));
    tour.wait_for_label(&at_home);
    assert_eq!(tabs(&mut tour, &at_home), 1);

    // Another one starts where the selected project is.
    tour.click_label("Projects");
    tour.click_label(&name);
    tour.wait_for("the project's panel", |window, _| {
        window.try_find("close-panel").is_some()
    });
    let folder_name = folder.file_name().expect("a name").to_string_lossy();
    let in_project = format!("Terminal in {folder_name}");
    tour.click("new-terminal");
    tour.wait_for_label(&in_project);
    tour.pause();
    tour.update(|window, cx| {
        window.input("touch made-here", cx);
        window.press("enter", cx);
    });
    let made = folder.join("made-here");
    tour.wait_for("the shell to work in the folder", |_, _| made.exists());

    // So does the one the project offers, while the panel is hidden.
    tour.click("hide-panel");
    tour.wait_for("the panel to hide", |window, _| !is_open(window));
    tour.click("project-more");
    tour.click_label("Open a terminal in its folder");
    tour.wait_for("the project's terminal", |window, _| {
        window.find_all_by_label(&in_project).len() == 2
    });
    tour.pause();
    tour.save("panel-project");

    // The middle button closes a tab, and the one before it takes over.
    tour.update(|window, cx| {
        let tab = window.find_all_by_label(&in_project)[1].bounds().center();
        window.pointer_down(tab, MouseButton::Middle, cx);
        window.pointer_up(tab, MouseButton::Middle, cx);
    });
    tour.wait_for("the tab to close", |window, _| {
        window.find_all_by_label(&in_project).len() == 1
    });
    tour.click("project-more");
    tour.click_label("Open a terminal in its folder");
    tour.wait_for("the project's terminal", |window, _| {
        window.find_all_by_label(&in_project).len() == 2
    });
    tour.pause();

    // A shell that ends takes its tab along.
    tour.update(|window, cx| {
        window.input("exit", cx);
        window.press("enter", cx);
    });
    tour.wait_for("the tab to close", |window, _| {
        window.find_all_by_label(&in_project).len() == 1
    });
    assert_eq!(tabs(&mut tour, &at_home), 1);

    // The next time, the panel opens as high as it was left.
    let kept = tour.settings_folder.take().expect("a folder");
    drop(tour);
    let settings = SettingsFile::at(kept.path().join("settings.json"));
    let mut tour = Tour::start_with(Environment::current(), settings);
    tour.click("toggle-panel");
    tour.wait_for_label(&at_home);
    let height = tour.update(|window, _| window.find("bottom-panel").bounds().size.height);
    assert_eq!(height, px(350.));
}

/// Looks at everything there is about a project with several services, and
/// brings it up in another way after its file has changed.
fn project_tabs() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let file = sandbox.compose_file("store");
    let source = Source::open(&file).expect("open the file");
    let name = source.likely_name();
    let tools = sandbox.block_on(Tools::find(engine.info().kind));
    if tools.problem(Some(&source)).is_some() {
        println!("no Compose tool, so there's no project to look at");
        return;
    }
    let image = std::env::var("TOMIS_TEST_IMAGE").expect("TOMIS_TEST_IMAGE is set");
    let (label, id) = sandbox.label();
    let write = |services: &[(&str, &str)]| {
        let text = std::fs::read_to_string(&file).expect("read the file");
        let rest = &text[text.find("\nvolumes:").expect("there are volumes")..];
        let services = services.iter().map(|(service, more)| {
            let script = format!("while true; do echo {service} is at work; sleep 1; done");
            format!(
                "  {service}:
    image: {image}
    command: [sh, -c, '{script}']
    stop_grace_period: 0s
    labels: {{ {label}: \"{id}\" }}
    {more}
"
            )
        });
        let services: String = services.collect();
        std::fs::write(&file, format!("services:\n{services}{rest}")).expect("write the file");
    };
    let web = ("web", "ports: ['80', '443']");
    let worker = ("worker", "volumes: ['data:/data']");
    let debug = ("debug", "profiles: [debug]");
    write(&[web, worker, debug, ("old", "")]);
    let up = ComposeAction::Up(UpOptions::default());
    let output = tools.run(&source, None, up, engine.endpoint());
    let output: Vec<_> = sandbox.block_on(output.collect());
    assert!(output.iter().all(Result::is_ok), "{output:#?}");
    let services = || {
        let containers = sandbox.block_on(engine.containers()).expect("list");
        let containers = containers.into_iter();
        let services = containers.filter_map(|container| {
            let compose = container.compose.filter(|one| one.project == name)?;
            let state = container.state.is_running();
            Some((compose.service, (container.id, state)))
        });
        services.collect::<BTreeMap<_, _>>()
    };
    let before = services();
    assert_eq!(before.keys().collect::<Vec<_>>(), ["old", "web", "worker"]);

    let mut tour = Tour::start(Environment::current());
    tour.click_label("Projects");
    tour.click_label(&name);
    tour.wait_for("the services", |window, _| {
        let label = "Up: create and start it, and what it depends on";
        window.find_all_by_label(label).len() == 4
    });
    tour.pause();
    tour.save("project-services");
    tour.resize(720., 480.);
    tour.pause();
    tour.save("project-services-least");
    // Even the last button of a row fits, whatever else the row has.
    tour.update(|window, _| {
        let buttons = window.find_all_by_label("Open a terminal in it");
        assert!(!buttons.is_empty());
        for button in buttons {
            let right = button.bounds().right();
            assert!(right < px(705.), "a button ends at {right:?}");
        }
    });
    tour.click_label("Stats");
    tour.pause();
    tour.save("project-stats-least");
    tour.resize(1100., 720.);

    tour.click_label("Logs");
    tour.pause();
    tour.save("project-logs");
    tour.click("log-services");
    tour.pause();
    tour.save("project-logs-menu");
    // The first is the choice in the menu, which is drawn last.
    tour.update(|window, cx| {
        let found = window.find_all_by_label("worker");
        let target = found.last().expect("it's in the menu").bounds().center();
        window.pointer_down(target, MouseButton::Left, cx);
        window.pointer_up(target, MouseButton::Left, cx);
    });
    tour.pause();
    tour.save("project-logs-one");

    tour.click_label("Stats");
    let start = Instant::now();
    // Podman measures every 5 seconds, and rates need two measurements.
    while start.elapsed() < Duration::from_secs(12) {
        tour.step();
    }
    tour.save("project-stats");
    tour.click_label("Resources");
    tour.pause();
    tour.save("project-resources");
    tour.click_label("Configuration");
    tour.pause();
    tour.save("project-configuration");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Dark, cx));
    tour.click_label("Logs");
    tour.pause();
    tour.save("project-logs-dark");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Light, cx));

    tour.click_label("Resources");
    tour.click_label(&format!("{name}_data"));
    tour.wait_for("the volume's panel", |window, _| {
        window.try_find("remove-resource").is_some()
    });
    tour.pause();
    tour.save("project-volume");

    write(&[web, worker, debug]);
    tour.click_label("Projects");
    tour.click("project-more");
    tour.pause();
    tour.save("project-more");
    tour.click_label("Up with options…");
    tour.click("up-recreate");
    tour.click("up-leftovers");
    tour.click("profile-debug");
    tour.pause();
    tour.save("project-options");
    tour.close_dialog("ok");
    tour.wait_for("the project to be up", |window, _| {
        window
            .try_find("project-down")
            .is_some_and(|button| button.disabled() != Some(true))
    });
    let after = services();
    assert_eq!(after.keys().collect::<Vec<_>>(), ["debug", "web", "worker"]);
    assert!(after.values().all(|(_, is_running)| *is_running));
    assert_ne!(after["web"].0, before["web"].0, "it must be another one");
    tour.click_label("Services");
    tour.pause();
    tour.save("project-recreated");

    tour.click_label("Show its logs");
    tour.wait_for("the container's logs", |window, _| {
        window.try_find("container-more").is_some() && window.try_find("search-logs").is_some()
    });
    tour.pause();
    tour.save("project-to-logs");
    tour.click_label("Projects");
    tour.click("project-down");
    tour.close_dialog("ok");
    tour.wait_for("the project to be down", |window, _| {
        window
            .try_find("project-forget")
            .is_some_and(|button| button.disabled() != Some(true))
    });

    // It's still there the next time.
    let folder = tour.settings_folder.take().expect("it has its own");
    drop(tour);
    let settings = || SettingsFile::at(folder.path().join("settings.json"));
    let mut tour = Tour::start_with(Environment::current(), settings());
    tour.click_label("Projects");
    tour.click_label(&name);
    tour.click("project-forget");
    tour.pause();
    tour.save("project-forgotten");
    drop(tour);
    let mut tour = Tour::start_with(Environment::current(), settings());
    tour.click_label("Projects");
    tour.pause();
    tour.update(|window, _| {
        assert!(window.find_all_by_label(&name).is_empty());
    });
}

/// Takes the pictures for the README. Only shows what it made itself, and the
/// names are plain; it fails if they're taken.
fn readme() {
    let sandbox = Sandbox::new();
    let engine = sandbox.engine();
    let (label, id) = sandbox.label();
    let folder = std::env::temp_dir()
        .join(sandbox.name("readme"))
        .join("shop");
    std::fs::create_dir_all(&folder).expect("create the project's folder");
    let image = std::env::var("TOMIS_TEST_IMAGE").expect("TOMIS_TEST_IMAGE is set");
    let mut text = "services:\n".to_owned();
    for (service, port, script) in [
        (
            "web",
            "8080:80",
            "while true; do head -c 400000000 /dev/zero | md5sum > /tmp/x; sleep 0.3; done",
        ),
        ("api", "3000:3000", "sleep 600"),
        ("worker", "", "sleep 600"),
        ("cache", "6379:6379", "sleep 600"),
    ] {
        text += &format!(
            "  {service}:
    image: {image}
    container_name: shop-{service}
    command: [sh, -c, '{script}']
    stop_grace_period: 0s
    labels: {{ {label}: \"{id}\" }}
"
        );
        if !port.is_empty() {
            text += &format!("    ports: ['127.0.0.1:{port}']\n");
        }
    }
    text += &format!(
        "networks:
  default:
    labels: {{ {label}: \"{id}\" }}
x-podman:
  in_pod: false
"
    );
    let file = folder.join("compose.yaml");
    std::fs::write(&file, text).expect("write the Compose file");
    let source = Source::open(&file).expect("open the file");
    let tools = sandbox.block_on(Tools::find(engine.info().kind));
    let output = tools.run(
        &source,
        None,
        ComposeAction::Up(UpOptions::default()),
        engine.endpoint(),
    );
    let output: Vec<_> = sandbox.block_on(output.collect());
    assert!(output.iter().all(Result::is_ok), "{output:#?}");

    let mut tour = Tour::start(Environment::current());
    tour.output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    std::fs::create_dir_all(&tour.output).expect("create the folder");
    // Whatever else there is, is nobody's business.
    tour.click("filter-containers");
    tour.retype("shop-");
    tour.click_label("shop-web");
    tour.click_label("Stats");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(40) {
        tour.step();
    }
    tour.save("containers");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Dark, cx));
    tour.step();
    tour.save("containers-dark");
    drop(tour);
    let _ = std::fs::remove_dir_all(folder.parent().expect("a parent"));
}

/// A container is under what it's in, which a click collapses, until the list
/// is no longer grouped.
fn group(tour: &mut Tour, group: &str, member: &str) {
    let gone = |tour: &mut Tour, label: &str| {
        let label = label.to_owned();
        tour.wait_for("it to go", move |window, _| {
            window.find_all_by_label(&label).is_empty()
        });
    };
    tour.wait_for_label(member);
    tour.wait_for_label(group);
    tour.save("grouped");
    tour.click_label(group);
    gone(tour, member);
    tour.save("collapsed");
    // Selecting it from elsewhere would show it again, as this does.
    tour.click_label(group);
    tour.wait_for_label(member);
    tour.click("group");
    gone(tour, group);
    tour.click("group");
    tour.wait_for_label(group);
}

fn pods() {
    let sandbox = Sandbox::new();
    if sandbox.engine().info().kind != EngineKind::Podman {
        println!("only Podman has pods");
        return;
    }
    let pod = sandbox.pod("group");
    let mut tour = Tour::start(Environment::current());
    group(
        &mut tour,
        &format!("{pod} (pod)"),
        &sandbox.name("group-member"),
    );
    tour.click_label("Pods");
    tour.click_label(&pod);
    tour.pause();
    tour.save("pod");
    tour.click("pod-pause");
    tour.click("pod-resume");
    tour.click("pod-remove");
    tour.pause();
    tour.save("pod-remove");
    tour.close_dialog("ok");
    tour.wait_for("the pod to go", |window, _| {
        window.find_all_by_label(&pod).is_empty()
    });
    let pods = sandbox.block_on(sandbox.engine().pods()).expect("list");
    assert!(pods.iter().all(|other| other.name != pod));
}

/// Runs this program again where a script is found in place of Podman.
#[cfg(unix)]
fn machines() {
    let folder = std::env::temp_dir().join(format!("tomis-test-podman-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("create a folder");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-podman.sh");
    std::fs::copy(script, folder.join("podman")).expect("copy the script");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = [folder.clone()]
        .into_iter()
        .chain(std::env::split_paths(&path));
    let status = std::process::Command::new(std::env::current_exe().expect("this program"))
        .arg("with-fake-podman")
        .arg(&folder)
        .env("PATH", std::env::join_paths(path).expect("a path"))
        .status()
        .expect("run this program");
    let _ = std::fs::remove_dir_all(&folder);
    assert!(status.success(), "the machines part failed");
}

#[cfg(unix)]
fn with_fake_podman(folder: &Path) {
    let mut tour = Tour::start(Environment::current());
    tour.click_label("Machines");
    tour.click("new-machine");
    tour.pause();
    tour.retype("work");
    tour.click("machine-cpus");
    tour.retype("none");
    tour.click("machine-memory");
    tour.retype("4g");
    tour.click("ok");
    tour.pause();
    tour.save("machine-new");
    tour.click("machine-cpus");
    tour.retype("4");
    tour.close_dialog("ok");
    tour.pause();
    tour.click("machine-start");
    tour.click("machine-stop");
    tour.wait_for("the machine to stop", |window, _| {
        window.try_find("machine-start").is_some()
    });
    tour.pause();
    tour.save("machine");
    tour.click("machine-remove");
    tour.pause();
    tour.save("machine-remove");
    tour.close_dialog("ok");
    tour.wait_for("the machine to go", |window, _| {
        window.find_all_by_label("work").is_empty()
    });
    let commands = std::fs::read_to_string(folder.join("commands")).expect("read the commands");
    assert_eq!(
        commands.lines().collect::<Vec<_>>(),
        [
            "machine init --cpus 4 --memory 4096 work",
            "machine start work",
            "machine stop work",
            "machine rm --force work",
        ]
    );
}

fn sidebar_width(tour: &mut Tour) -> gpui_kit::Pixels {
    tour.update(|window, _| window.find("resize-sidebar").bounds().right())
}

/// Goes to each of these places in turn, counted from where the edge was.
fn drag_sidebar(tour: &mut Tour, places: &[f32]) {
    let from = tour.update(|window, cx| {
        let from = window.find("resize-sidebar").bounds().center();
        window.pointer_down(from, MouseButton::Left, cx);
        from
    });
    let mut to = from;
    // The first move only starts it.
    for place in [&[5.], places].concat() {
        to = from + gpui_kit::point(gpui_kit::px(place), gpui_kit::px(0.));
        tour.update(|window, cx| window.pointer_move(to, Some(MouseButton::Left), cx));
        tour.step();
    }
    tour.update(|window, cx| window.pointer_up(to, MouseButton::Left, cx));
    tour.pause();
}

/// Picks from the menu of the sidebar's icons, opened this far down from their
/// top.
fn pick_icon_size(tour: &mut Tour, down: f32, label: &str) {
    tour.update(|window, cx| {
        let icons = window.find("sidebar-icons").bounds();
        let place = gpui_kit::point(icons.center().x, icons.top() + gpui_kit::px(down));
        window.pointer_down(place, MouseButton::Right, cx);
        window.pointer_up(place, MouseButton::Right, cx);
    });
    tour.wait_for_label(label);
    tour.pause();
    tour.save("sidebar-menu");
    tour.click_label(label);
    tour.pause();
}

/// Picks a font by its name.
fn pick_font(tour: &mut Tour, list: &'static str, name: &str) {
    tour.click(list);
    tour.pause();
    tour.save(&format!("settings-{list}"));
    tour.update(|window, cx| window.input(name, cx));
    tour.pause();
    tour.update(|window, cx| window.press("enter", cx));
    tour.pause();
}

/// Starts the app again to see whether everything is as it was left.
fn settings() {
    let folder = tempfile::tempdir().expect("create a folder");
    let path = folder.path().join("settings.json");
    Tour::remember_update(&path, env!("CARGO_PKG_VERSION"));
    let start = || {
        let mut tour = Tour::start_with(Environment::current(), SettingsFile::at(&path));
        tour.wait_for_label("Containers");
        tour.pause();
        tour
    };
    let saved = || std::fs::read_to_string(&path).expect("read the settings");

    let mut tour = start();
    let usual = sidebar_width(&mut tour);
    assert!(!path.exists(), "nothing has changed yet");
    drag_sidebar(&mut tour, &[30.]);
    assert!(sidebar_width(&mut tour) > usual);
    assert!(!path.exists(), "the width isn't a setting");
    tour.click_label("Containers");
    tour.pause();
    let normal = sidebar_width(&mut tour);
    assert!(saved().contains("\"collapsed\": true"), "{}", saved());
    pick_icon_size(&mut tour, 400., "Small icons");
    let small = sidebar_width(&mut tour);
    assert!(small < normal);
    tour.save("sidebar-small-icons");
    assert!(saved().contains("\"icon_size\": \"small\""), "{}", saved());

    // The icons stay small, wherever the edge goes.
    drag_sidebar(&mut tour, &[20., 300.]);
    let wide = sidebar_width(&mut tour);
    assert!(wide > usual);
    let expanded = saved();
    assert!(expanded.contains("\"collapsed\": false"), "{expanded}");
    assert!(expanded.contains("\"icon_size\": \"small\""), "{expanded}");
    drop(tour);

    let mut tour = start();
    assert_eq!(sidebar_width(&mut tour), wide);
    for expected in [small, wide, small] {
        tour.click_label("Containers");
        tour.pause();
        assert_eq!(sidebar_width(&mut tour), expected);
    }
    // The menu is there on an icon and below them, with and without the list.
    pick_icon_size(&mut tour, 30., "Normal icons");
    assert_eq!(sidebar_width(&mut tour), normal);
    assert!(saved().contains("\"icon_size\": \"normal\""), "{}", saved());
    tour.click_label("Containers");
    tour.pause();
    for (label, size) in [("Small icons", "small"), ("Normal icons", "normal")] {
        pick_icon_size(&mut tour, 400., label);
        assert_eq!(sidebar_width(&mut tour), wide);
        let expected = format!("\"icon_size\": \"{size}\"");
        assert!(saved().contains(&expected), "{}", saved());
    }
    tour.click_label("Containers");
    pick_icon_size(&mut tour, 400., "Small icons");
    assert_eq!(sidebar_width(&mut tour), small);
    drop(tour);

    let mut tour = start();
    assert_eq!(sidebar_width(&mut tour), small);
    assert!(
        saved().contains("\"theme_mode\": \"system\""),
        "{}",
        saved()
    );
    tour.click_label("Settings");
    tour.pause();
    tour.save("settings-light");
    tour.click("theme-mode-dark");
    tour.pause();
    assert!(saved().contains("\"theme_mode\": \"dark\""), "{}", saved());
    // The system has it, or the tour couldn't draw anything.
    let font = tour.update(|_, cx| cx.theme().mono_font_family.to_string());
    pick_font(&mut tour, "application-font", &font);
    pick_font(&mut tour, "monospace-font", &font);
    let picked = format!("\"application\": \"{font}\"");
    assert!(saved().contains(&picked), "{}", saved());
    let picked = format!("\"monospace\": \"{font}\"");
    assert!(saved().contains(&picked), "{}", saved());
    assert_eq!(
        tour.update(|_, cx| cx.theme().font_family.to_string()),
        font
    );
    tour.save("settings-dark");
    tour.click_label("General");
    tour.pause();
    tour.save("settings-general");
    for (click, show_icon, keep_running) in [
        ("keep-running", true, false),
        ("show-tray-icon", false, false),
    ] {
        tour.click(click);
        tour.pause();
        let text = saved();
        let (_, tray) = text.split_once("\"tray\": ").expect("it's saved");
        for (name, value) in [("show_icon", show_icon), ("keep_running", keep_running)] {
            assert!(tray.contains(&format!("\"{name}\": {value}")), "{text}");
        }
    }
    // It needs the icon.
    tour.update(|window, _| {
        assert_eq!(window.find("keep-running").disabled(), Some(true));
    });
    // Only one section shows at a time.
    tour.click_label("About");
    tour.wait_for_label(concat!("Version ", env!("CARGO_PKG_VERSION")));
    tour.wait_for_label("Tomis is up to date");
    tour.pause();
    tour.save("settings-about");
    assert!(
        saved().contains("\"check_for_updates\": true"),
        "{}",
        saved()
    );
    tour.click("check-automatically");
    tour.pause();
    assert!(
        saved().contains("\"check_for_updates\": false"),
        "{}",
        saved()
    );
    tour.update(|window, _| assert!(window.try_find("application-font").is_none()));
    tour.close_dialog("close");
    drop(tour);

    // The system is light here.
    Tour::remember_update(&path, "999.0.0");
    let mut tour = start();
    assert!(tour.update(|_, cx| cx.theme().mode.is_dark()));
    tour.wait_for_label("Tomis 999.0.0 is available");
    tour.save("update");
    tour.resize(720., 480.);
    tour.save("update-least");
    tour.resize(1100., 720.);
    tour.click_label("Settings");
    tour.click_label("About");
    tour.wait_for("the new version", |window, _| {
        window.try_find("open-latest-release").is_some()
    });
    tour.pause();
    // It was left off, which doesn't hide an update that's known.
    tour.save("settings-update");
    tour.click("check-automatically");
    tour.pause();
    assert!(
        saved().contains("\"check_for_updates\": true"),
        "{}",
        saved()
    );
    tour.close_dialog("close");
    assert_eq!(
        tour.update(|_, cx| cx.theme().font_family.to_string()),
        font
    );
    tour.click_label("Settings");
    tour.click("theme-mode-system");
    pick_font(&mut tour, "application-font", "Default");
    assert!(!tour.update(|_, cx| cx.theme().mode.is_dark()));
    assert_ne!(
        tour.update(|_, cx| cx.theme().font_family.to_string()),
        font
    );
    drop(tour);

    // A font that's gone is remembered, but the usual one takes its place.
    let gone = saved().replace(&format!("\"{font}\""), "\"No such font\"");
    std::fs::write(&path, &gone).expect("write the settings");
    let mut tour = start();
    assert_eq!(
        tour.update(|_, cx| cx.theme().mono_font_family.to_string()),
        font
    );
    tour.click_label("Settings");
    tour.pause();
    tour.save("settings-font-gone");
    assert_eq!(saved(), gone);
    drop(tour);

    // A wrong value is replaced, but nothing is said about the tray.
    std::fs::write(&path, "{ \"check_for_updates\": 5 }").expect("write the settings");
    let mut tour = start();
    tour.click_label("Settings");
    tour.click("theme-mode-dark");
    tour.pause();
    assert!(saved().contains("\"theme_mode\": \"dark\""), "{}", saved());
    assert!(!saved().contains("\"tray\""), "{}", saved());
    tour.click_label("General");
    tour.click("keep-running");
    tour.pause();
    assert!(saved().contains("\"keep_running\": false"), "{}", saved());
    drop(tour);

    // A mistake in the file is reported, and the file left alone.
    std::fs::write(&path, "{ \"sidebar\": \n").expect("write the settings");
    let mut tour = start();
    assert_eq!(sidebar_width(&mut tour), usual);
    tour.save("settings-unreadable");
    tour.click_label("Containers");
    tour.pause();
    assert_eq!(sidebar_width(&mut tour), normal);
    tour.save("settings-not-saved");
    assert_eq!(saved(), "{ \"sidebar\": \n");
}

/// Resizes the sidebar and leaves only its icons, with its edge or one of them.
fn sidebar(tour: &mut Tour) {
    let width = sidebar_width;
    let drag = drag_sidebar;
    let first = width(tour);
    drag(tour, &[1000.]);
    let widest = width(tour);
    assert!(widest > first);
    tour.save("sidebar-wide");
    drag(tour, &[-350.]);
    let least = width(tour);
    assert!(least < first && least > first / 2.);
    tour.save("sidebar-least");
    drag(tour, &[60.]);
    let wide = width(tour);
    assert!(wide > least && wide < widest);

    // Near the window's edge only the icons are left, which keep their size.
    drag(tour, &[-200.]);
    let narrow = width(tour);
    assert!(narrow < least / 2.);
    tour.save("sidebar-icons");
    drag(tour, &[-40.]);
    assert_eq!(width(tour), narrow);
    // The section's icon brings back what there was.
    for expected in [wide, narrow] {
        tour.click_label("Containers");
        tour.pause();
        assert_eq!(width(tour), expected);
    }
    // So does a double click on the edge, but not a single one.
    for expected in [wide, narrow] {
        tour.click("resize-sidebar");
        tour.pause();
        assert_ne!(width(tour), expected);
        tour.update(|window, cx| window.double_click("resize-sidebar", cx));
        tour.pause();
        assert_eq!(width(tour), expected);
    }
    // The same way back.
    drag(tour, &[130.]);
    assert_eq!(width(tour), least);
    // It can change its mind.
    drag(tour, &[-1000., 0.]);
    assert!((width(tour) - least).abs() < gpui_kit::px(5.));

    tour.click_label("Containers");
    tour.pause();
    assert_eq!(width(tour), narrow);

    // An icon brings the list back, and the same one again hides it.
    for (icon, expected) in [
        ("Images", least),
        ("Containers", least),
        ("Containers", narrow),
        ("Containers", least),
    ] {
        tour.click_label(icon);
        tour.pause();
        assert_eq!(width(tour), expected);
        tour.update(|window, _| {
            let has_list = window.try_find("sidebar-list").is_some();
            assert_eq!(has_list, expected == least);
            let has_images = window.try_find("pull-image").is_some();
            assert_eq!(has_images, icon == "Images");
        });
    }
}

/// Sorts the list with one of these selected, which stays selected.
fn sort(tour: &mut Tour, first: &str, last: &str) {
    let top = |tour: &mut Tour, name: &str| {
        tour.update(|window, _| window.find_all_by_label(name)[0].bounds().top())
    };
    tour.update(|window, _| {
        let hint = "Select a container to see its details";
        assert_eq!(window.find_all_by_label(hint).len(), 1);
    });
    tour.click_label(last);
    tour.wait_for_label("Copy the full ID");
    for (choice, is_reversed) in [("Name", false), ("Name", true), ("Usual order", false)] {
        tour.click("sort");
        tour.pause();
        tour.save("sort");
        tour.click_label(choice);
        tour.pause();
        if choice == "Name" {
            assert_eq!(top(tour, first) > top(tour, last), is_reversed);
        }
        tour.update(|window, _| {
            assert_eq!(window.find_all_by_label(last)[0].selected(), Some(true));
            assert_eq!(window.find_all_by_label(first)[0].selected(), Some(false));
        });
    }
    // Neither does Escape change what's selected, but the arrow keys do.
    tour.click_label(last);
    for (key, is_selected) in [("escape", true), ("down", false), ("up", true)] {
        tour.update(|window, cx| window.press(key, cx));
        tour.pause();
        tour.update(|window, _| {
            let row = &window.find_all_by_label(last)[0];
            assert_eq!(row.selected(), Some(is_selected), "after {key}");
        });
    }
    // The other mouse button leads to what can be done with any of them.
    tour.update(|window, cx| {
        let row = window.find_all_by_label(first)[0].bounds().center();
        window.pointer_down(row, MouseButton::Right, cx);
        window.pointer_up(row, MouseButton::Right, cx);
    });
    // It was never started, unlike the one that's selected.
    tour.wait_for_label("Start");
    tour.save("row-menu");
    tour.update(|window, cx| window.press("escape", cx));
    tour.pause();
    tour.click("close-panel");
    tour.wait_for("the hint", |window, _| window.try_find("hint").is_some());
    tour.update(|window, _| {
        assert_eq!(window.find_all_by_label(last)[0].selected(), Some(false));
    });
}

fn containers() {
    let sandbox = Sandbox::new();
    let web = sandbox.run_script("web", LOGS, Some(80));
    let created = sandbox.create("created", &["true"], None);
    let web_name = sandbox.name("web");
    let created_name = sandbox.name("created");

    let mut tour = Tour::start(Environment::current());
    tour.wait_for_label(&web_name);
    tour.wait_for_label(concat!("Tomis ", env!("CARGO_PKG_VERSION")));
    tour.save("containers");
    sidebar(&mut tour);

    // A container started while the app is open shows up by itself.
    sandbox.run("late", None);
    tour.wait_for_label(&sandbox.name("late"));
    sort(&mut tour, &created_name, &web_name);

    // The filter leaves only what matches.
    tour.click("filter-containers");
    tour.update(|window, cx| window.input(&web_name, cx));
    tour.wait_for("the others to be filtered out", |window, _| {
        window.find_all_by_label(&created_name).is_empty()
    });
    tour.click_label(&web_name);
    tour.wait_for_label("Copy the full ID");
    tour.save("overview");

    // A program in a terminal that says when it's interrupted.
    let interrupted = tempfile::NamedTempFile::new().expect("a file");
    let is_interrupted = || std::fs::read(interrupted.path()).is_ok_and(|text| text == b"yes\n");
    let command = format!(
        "sh -c 'trap \"echo yes > {}; exit\" INT; while :; do sleep 0.1; done'",
        interrupted.path().display()
    );
    tour.click("toggle-panel");
    tour.wait_for("the terminal", |window, _| {
        window.try_find("terminal").is_some()
    });
    tour.pause();
    tour.update(|window, cx| {
        window.input(&command, cx);
        window.press("enter", cx);
    });
    tour.pause();

    // The facts can be selected: the ID is just before its button.
    let (from, to) = tour.update(|window, cx| {
        let button = window.find("copy-id").bounds();
        let to = gpui_kit::point(button.left() - px(2.), button.center().y);
        let from = to - gpui_kit::point(px(60.), px(0.));
        window.pointer_down(from, MouseButton::Left, cx);
        (from, to)
    });
    for place in [from + gpui_kit::point(px(5.), px(0.)), to] {
        tour.update(|window, cx| window.pointer_move(place, Some(MouseButton::Left), cx));
        tour.step();
    }
    tour.update(|window, cx| window.pointer_up(to, MouseButton::Left, cx));
    tour.pause();
    let selected =
        tour.update(|window, cx| gpui_kit::base::TextSelection::selected_text(window, cx));
    assert!(
        selected.len() > 3,
        "some of the ID is selected: {selected:?}"
    );
    // The terminal still has the focus, and its key copies it.
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-shift-c"
    };
    tour.update(|window, cx| window.press(copy, cx));
    tour.pause();
    let copied = tour.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_ref(), Some(&selected));
    assert!(!is_interrupted(), "the program isn't interrupted");
    tour.save("selected");

    // Ctrl+C interrupts the program, whatever is selected.
    tour.update(|window, cx| window.press("ctrl-c", cx));
    tour.wait_for("the interrupt", |_, _| is_interrupted());
    // A click in the terminal clears what's selected elsewhere.
    tour.update(|window, cx| window.click("terminal", cx));
    tour.step();
    let selected =
        tour.update(|window, cx| gpui_kit::base::TextSelection::selected_text(window, cx));
    assert_eq!(selected, "");
    tour.update(|window, cx| window.press("ctrl-`", cx));
    tour.pause();

    tour.click_label("Logs");
    tour.pause();
    tour.save("logs");
    tour.click("search-logs");
    tour.update(|window, cx| window.input("error", cx));
    tour.pause();
    tour.save("logs-search");

    tour.click_label("Terminal");
    // The shell must be up before typing, or the first keys could be lost.
    tour.pause();
    tour.update(|window, cx| {
        window.input(
            "printf '\\033[1;31mred \\033[42;30mgreen\\033[0m café \\n'; ls --color /; stty size | tee /tmp/size",
            cx,
        );
        window.press("enter", cx);
    });
    tour.pause();
    tour.save("terminal");
    let size = sandbox.exec(&web, "cat /tmp/size");
    let size: Vec<u16> = size
        .split_whitespace()
        .map(|number| number.parse().expect("a number"))
        .collect();
    assert!(
        matches!(size[..], [rows, columns] if rows != 24 && columns > 80),
        "the shell should know the size of the view, not {size:?}"
    );

    // Earlier output can be scrolled to and selected.
    tour.update(|window, cx| {
        window.input("seq 100", cx);
        window.press("enter", cx);
    });
    tour.pause();
    let area = tour.update(|window, _| window.find("terminal").bounds());
    tour.update(|window, cx| {
        window.scroll(
            "terminal",
            gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., 20.)),
            cx,
        );
        let start = area.origin + gpui_kit::point(gpui_kit::px(9.), gpui_kit::px(40.));
        window.pointer_down(start, MouseButton::Left, cx);
        let end = start + gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(72.));
        window.pointer_move(end, Some(MouseButton::Left), cx);
        window.pointer_up(end, MouseButton::Left, cx);
        let copy = if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-shift-c"
        };
        window.press(copy, cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("52\n53\n54\n55\n56"));
    });

    // The shell wrote a file there.
    tour.click_label("Files");
    tour.click_label("Show files");
    tour.click_label("tmp, changed");
    tour.wait_for_label("size, added");
    tour.pause();
    tour.save("container-files");
    tour.click_label("Terminal");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Dark, cx));
    tour.step();
    tour.save("terminal-dark");
    tour.click_label("Inspect");
    tour.pause();
    tour.save("inspect-dark");
    tour.update(|window, cx| {
        let label = "Everything the engine knows about the container";
        let text = window.find_all_by_label(label)[0].bounds().center();
        window.pointer_down(text, MouseButton::Right, cx);
        window.pointer_up(text, MouseButton::Right, cx);
    });
    tour.wait_for_label("Select All");
    tour.save("inspect-menu");
    tour.update(|window, cx| {
        for label in ["Go to Definition", "Show Code Actions"] {
            assert!(window.find_all_by_label(label).is_empty(), "{label}");
        }
        window.press("escape", cx);
    });
    tour.pause();
    tour.click_label("Logs");
    tour.pause();
    tour.save("logs-dark");
    tour.cx
        .update(|cx| tomis::appearance::apply(ThemeMode::Light, cx));

    // Stopping changes what's offered.
    tour.click("container-stop");
    tour.wait_for("the container to stop", |window, _| {
        window.try_find("container-start").is_some()
    });

    // Removing takes a confirmation, and cancelling keeps the container.
    tour.click("container-more");
    tour.click_label("Remove…");
    tour.wait_for_label("Also delete its unnamed volumes");
    tour.pause();
    tour.save("remove");
    tour.close_dialog("cancel");
    tour.pause();
    assert!(sandbox.exists(&web), "cancelling must not remove anything");
    tour.click("container-more");
    tour.click_label("Remove…");
    tour.close_dialog("ok");
    tour.wait_for("the container to go", |window, _| {
        window.find_all_by_label(&web_name).is_empty()
    });
    tour.save("removed");
    assert!(!sandbox.exists(&web), "the container should be removed");
    assert!(sandbox.exists(&created), "others must stay");
}
