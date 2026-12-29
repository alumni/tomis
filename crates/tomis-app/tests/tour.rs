//! Uses the real UI on a real engine and saves what it looks like.
//!
//! `cargo test -p tomis --test tour` writes to `target/tour`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::ThemeMode;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, App, HeadlessAppContext, MouseButton, Window};
use tomis_engine::Environment;
use tomis_testing::Sandbox;

struct Tour {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    output: PathBuf,
}

impl Tour {
    fn start() -> Self {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(gpui_kit::assets::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(tomis::init);
        let opening = cx.update(|cx| tomis::open_window(Environment::current(), cx));
        let window = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open the window");
        let output = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../tour");
        std::fs::create_dir_all(&output).expect("create the output folder");
        Self { cx, window, output }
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
                self.save("failed");
                panic!("waited too long for {what}; see failed.png");
            }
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

fn main() {
    let sandbox = Sandbox::new();
    let web = sandbox.run("web", Some(80));
    sandbox.create("created", &["true"], None);
    let web_name = sandbox.name("web");

    let mut tour = Tour::start();
    let label = web_name.clone();
    tour.wait_for("the container to be listed", move |window, _| {
        !window.find_all_by_label(&label).is_empty()
    });
    tour.save("containers");

    // A container started while the app is open shows up by itself.
    sandbox.run("late", None);
    let label = sandbox.name("late");
    tour.wait_for("the new container to appear", move |window, _| {
        !window.find_all_by_label(&label).is_empty()
    });

    tour.update(|window, cx| {
        let row = window.find_all_by_label(&web_name)[0].bounds().center();
        window.pointer_down(row, MouseButton::Left, cx);
        window.pointer_up(row, MouseButton::Left, cx);
    });
    tour.wait_for("a terminal to be offered", |window, _| {
        window.find("open-shell").disabled() != Some(true)
    });
    tour.update(|window, cx| window.click("open-shell", cx));
    // The shell must be up before typing, or the first keys could be lost.
    for _ in 0..50 {
        tour.step();
    }
    tour.update(|window, cx| {
        window.input(
            "printf '\\033[1;31mred \\033[42;30mgreen\\033[0m café \\n'; ls --color /; stty size | tee /tmp/size",
            cx,
        );
        window.press("enter", cx);
    });
    for _ in 0..50 {
        tour.step();
    }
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

    tour.cx
        .update(|cx| tomis::theme::apply(ThemeMode::Dark, cx));
    tour.step();
    tour.save("terminal-dark");
    println!("tour finished");
}
