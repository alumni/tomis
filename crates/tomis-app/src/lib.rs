//! Tomis, a container manager for Docker and Podman.

mod activation;
pub mod appearance;
mod assets;
mod fonts;
mod format;
mod instance;
mod login;
mod runtime;
mod schema;
mod settings;
mod state;
mod stores;
mod tray;
mod views;

use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::component::input::Paste;
use gpui_kit::component::{TitleBar, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    ActivationPolicy, AnyWindowHandle, App, Entity, Global, KeyBinding, QuitMode, Task,
    TitlebarOptions, WeakEntity, WindowBounds, WindowDecorations, WindowOptions, actions, px, size,
};
use tomis_engine::Environment;

pub use assets::Assets;
pub use settings::SettingsFile;

const APP_NAME: &str = "Tomis";
/// Linux desktops find the window's icon through `tomis.desktop`, by this name.
const APP_ID: &str = "tomis";

const PASTE: &str = if cfg!(target_os = "macos") {
    "cmd-v"
} else {
    "ctrl-v"
};

actions!(tomis, [Quit, ToggleTerminal]);

/// The windows' contents, for what's asked of the app as a whole.
#[derive(Default)]
struct Workspaces(Vec<(AnyWindowHandle, WeakEntity<views::Workspace>)>);

impl Global for Workspaces {}

/// What goes on while there's no window.
struct Session {
    store: Entity<stores::EngineStore>,
    updates: Entity<stores::Updates>,
    settings: SettingsFile,
    /// What a window that's on its way is for.
    opening: Option<(Goal, activation::Token)>,
    /// What went wrong while there was no window to say so.
    missed: Vec<stores::Notice>,
}

impl Global for Session {}

/// What a window is opened for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Goal {
    Look,
    ChangeSettings,
}

/// How long to wait for the desktop's tray when there's no window. It can start
/// later than Tomis when the user logs in.
const TRAY_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs the app until the user quits.
pub fn run() {
    let is_hidden = std::env::args_os().any(|argument| argument == login::HIDDEN);
    // GPUI takes it out of the environment.
    let token = activation::token();
    let app = gpui_kit::application().with_assets(Assets);
    // Before it runs, or its icon would be in the Dock for a moment.
    #[cfg(target_os = "macos")]
    let app = if is_hidden {
        app.with_windowing(gpui_kit::WindowingRequest::Headless)
    } else {
        app
    };
    // Only macOS asks for this.
    app.on_reopen(|cx| show_window(Goal::Look, None, cx));
    app.run(move |cx| {
        init(cx);
        // Key bindings need a window, but the menu bar's shortcuts don't.
        #[cfg(target_os = "macos")]
        cx.set_menus([gpui_kit::Menu::new(APP_NAME)
            .items([gpui_kit::MenuItem::action(format!("Quit {APP_NAME}"), Quit)])]);
        cx.set_quit_mode(QuitMode::Explicit);
        cx.on_window_closed(|cx, _| {
            if !cx.windows().is_empty() {
                return;
            }
            if tray::keeps_running(cx) {
                show_in_dock(false, cx);
            } else {
                cx.quit();
            }
        })
        .detach();
        let claiming = instance::claim(!is_hidden, token, cx);
        cx.spawn(async move |cx| {
            let mut starts = match claiming.await {
                instance::Claim::First(starts) => starts,
                // It may be an older copy, so what starts at login stays.
                instance::Claim::Running => return cx.update(|cx| cx.quit()),
            };
            cx.update(|cx| {
                let tray = start(Environment::current(), SettingsFile::usual(), cx).tray;
                login::renew();
                tray::start(cx.global::<Session>().store.clone(), tray, cx);
                // Without a tray, it opens the window itself.
                if !(is_hidden && tray.show_icon) {
                    show_window(Goal::Look, None, cx);
                }
            });
            while let Some(start) = starts.next().await {
                // On its own, so that a window that opens next has it.
                cx.update(|cx| tell_about_other_version(start.version, cx));
                cx.update(|cx| show_window(Goal::Look, start.token, cx));
            }
        })
        .detach();
    });
}

/// Starting another version only brings up this one, which would look as if
/// that version were no different.
fn tell_about_other_version(other: Option<String>, cx: &mut App) {
    let own = env!("CARGO_PKG_VERSION");
    let Some(other) = other.filter(|other| other != own) else {
        return;
    };
    let notice = stores::Notice::Warning {
        title: format!("Tomis {own} is still running").into(),
        message: format!(
            "Quit it from its tray icon or with Ctrl+Q, and then start version {other} again."
        )
        .into(),
    };
    let store = cx.global::<Session>().store.clone();
    store.update(cx, |_, cx| cx.emit(notice));
}

/// Without a tray, the user would have no way to find Tomis. Waits for one
/// first.
fn show_window_without_tray(cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        let mut was_locked = cx.update(|cx| tray::is_screen_locked(cx)).await;
        loop {
            cx.background_executor().timer(TRAY_TIMEOUT).await;
            if cx.update(|cx| !cx.windows().is_empty() || tray::is_visible(cx)) {
                return;
            }
            // The tray can be gone for as long as the screen is locked, and
            // takes a moment to come back.
            let is_locked = cx.update(|cx| tray::is_screen_locked(cx)).await;
            if !was_locked && !is_locked {
                return cx.update(|cx| show_window(Goal::Look, None, cx));
            }
            was_locked = is_locked;
        }
    })
}

/// Without a window, only the tray icon is there. Other systems than macOS go
/// by the windows themselves.
fn show_in_dock(is_shown: bool, cx: &mut App) {
    cx.set_activation_policy(if is_shown {
        ActivationPolicy::Regular
    } else {
        ActivationPolicy::Accessory
    });
}

/// Brings the window to the front, or opens one.
fn show_window(goal: Goal, token: activation::Token, cx: &mut App) {
    // macOS can ask for a window before anything else is there.
    if !cx.has_global::<Session>() {
        return;
    }
    show_in_dock(true, cx);
    cx.activate(true);
    if let Some((window, workspace)) = workspace(cx) {
        // Fails if the window is closing.
        let _ = window.update(cx, |_, window, cx| {
            activation::activate(window, token);
            reach(goal, &workspace, window, cx);
        });
        return;
    }
    let session = cx.global_mut::<Session>();
    if let Some((wanted, permission)) = &mut session.opening {
        if goal == Goal::ChangeSettings {
            *wanted = goal;
        }
        if token.is_some() {
            *permission = token;
        }
        return;
    }
    session.opening = Some((goal, token));
    let opening = open_window(cx);
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| {
            let wanted = cx.global_mut::<Session>().opening.take();
            if let Some((goal, token)) = wanted
                && let Some((window, workspace)) = workspace(cx)
            {
                let _ = window.update(cx, |_, window, cx| {
                    // Without one, GPUI would only mark the window as needing attention.
                    if token.is_some() {
                        activation::activate(window, token);
                    }
                    reach(goal, &workspace, window, cx);
                });
            }
            if opened.is_err() && cx.windows().is_empty() {
                if tray::is_visible(cx) {
                    show_in_dock(false, cx);
                } else {
                    // Nobody could find Tomis, and it would answer for every
                    // later start.
                    cx.quit();
                }
            }
        });
        opened.map(|_| ())
    })
    .detach_and_log_err(cx);
}

fn reach(
    goal: Goal,
    workspace: &WeakEntity<views::Workspace>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    // Whatever is open already may have something in it.
    if goal == Goal::ChangeSettings
        && !window.has_active_dialog(cx)
        && let Some(workspace) = workspace.upgrade()
    {
        views::open_settings(&workspace, window, cx);
    }
}

/// The window that's in use, or any other.
fn workspace(cx: &mut App) -> Option<(AnyWindowHandle, WeakEntity<views::Workspace>)> {
    let active = cx.active_window();
    let workspaces = &mut cx.default_global::<Workspaces>().0;
    workspaces.retain(|(_, workspace)| workspace.is_upgradable());
    let found = workspaces
        .iter()
        .find(|(window, _)| Some(*window) == active);
    found.or(workspaces.first()).cloned()
}

/// Sets up everything windows rely on.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    tomis_terminal::init(cx);
    runtime::init(cx).expect("the system can start threads");
    cx.on_action(|_: &Quit, cx| cx.quit());
    // Not the window's own, which wouldn't hear of it while nothing is focused.
    cx.on_action(|_: &ToggleTerminal, cx| toggle_terminal(cx));
    bind_keys(cx);
}

/// Shows or hides the terminals of the window that's in use.
fn toggle_terminal(cx: &mut App) {
    let Some((window, workspace)) = workspace(cx) else {
        return;
    };
    // Afterwards, because the window is busy with the key that asked for this.
    cx.defer(move |cx| {
        // Fails if the window is closing.
        let _ = window.update(cx, |_, window, cx| {
            let _ = workspace.update(cx, |workspace, cx| workspace.toggle_panel(window, cx));
        });
    });
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        if cfg!(target_os = "macos") {
            KeyBinding::new("cmd-q", Quit, None)
        } else {
            // Programs in the terminal use Ctrl+Q themselves.
            KeyBinding::new("ctrl-q", Quit, Some("!Terminal"))
        },
        KeyBinding::new("ctrl-`", ToggleTerminal, None),
        // The library has it too, but menus show the last one, which was Shift+Insert.
        KeyBinding::new(PASTE, Paste, Some("Input")),
    ]);
}

/// Starts what goes on with and without a window. Returns the settings it
/// started with.
pub fn start(environment: Environment, settings: SettingsFile, cx: &mut App) -> settings::Settings {
    let store = cx.new(|cx| stores::EngineStore::new(environment, settings.state_file(), cx));
    // The window tells about a problem with them.
    let loaded = settings.load().unwrap_or_else(|_| {
        let mut usual = settings::Settings::default();
        // The file may say not to.
        usual.tray.keep_running = false;
        usual
    });
    let is_automatic = loaded.check_for_updates;
    let updates = cx.new(|cx| {
        let mut updates = stores::Updates::new(settings.state_file());
        updates.set_automatic(is_automatic, cx);
        updates
    });
    cx.subscribe(&store, |_, notice, cx| {
        let is_problem = matches!(
            notice,
            stores::Notice::Failed { .. } | stores::Notice::Warning { .. }
        );
        if is_problem && cx.windows().is_empty() {
            cx.global_mut::<Session>().missed.push(notice.clone());
        }
    })
    .detach();
    cx.set_global(Session {
        store,
        updates,
        settings,
        opening: None,
        missed: Vec::new(),
    });
    loaded
}

/// Opens a window on what was started.
pub fn open_window(cx: &mut App) -> Task<gpui_kit::Result<AnyWindowHandle>> {
    let session = cx.global::<Session>();
    let store = session.store.clone();
    let updates = session.updates.clone();
    let settings = session.settings.clone();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(1100.), px(720.)), cx)),
        window_min_size: Some(size(px(720.), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: Some(APP_NAME.into()),
            ..TitleBar::title_bar_options()
        }),
        // The app draws its title bar everywhere, so that it looks the same.
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some(APP_ID.into()),
        #[cfg(target_os = "linux")]
        icon: window_icon(),
        ..TitleBar::window_options()
    };
    let opening = gpui_kit::open_window(options, cx, |window, cx| {
        // Only now, so that they're still there if no window can be opened.
        let missed = std::mem::take(&mut cx.global_mut::<Session>().missed);
        let workspace = cx.new(|cx| {
            // The window can't show anything yet.
            cx.defer_in(
                window,
                move |workspace: &mut views::Workspace, window, cx| {
                    for notice in &missed {
                        workspace.hear(notice, window, cx);
                    }
                },
            );
            views::Workspace::new(store, updates, settings, window, cx)
        });
        let known = (window.window_handle(), workspace.downgrade());
        cx.default_global::<Workspaces>().0.push(known);
        workspace
    });
    cx.spawn(async move |_| Ok(opening.await?.0))
}

/// The icon X11 shows for the window. It's needed when `tomis.desktop` isn't
/// installed, as with the AppImage. Wayland has only the desktop file.
#[cfg(target_os = "linux")]
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let png = include_bytes!("../../../packaging/icons/128.png");
    let icon = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    Some(std::sync::Arc::new(icon.into_rgba8()))
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Keystroke, TestAppContext};
    use tomis_engine::Environment;

    use crate::stores::Notice;

    #[gpui_kit::test]
    fn key_bindings_are_valid(cx: &mut TestAppContext) {
        cx.update(super::bind_keys);
    }

    #[gpui_kit::test]
    fn menus_show_the_usual_key_for_paste(cx: &mut TestAppContext) {
        cx.update(|cx| {
            super::init(cx);
            let keys = cx.key_bindings();
            let keys = keys.borrow();
            let shown = keys.bindings_for_action(&super::Paste).next_back();
            let pressed = Keystroke::parse(super::PASTE).expect("a valid key");
            let matched = shown.and_then(|binding| binding.match_keystrokes(&[pressed]));
            assert_eq!(matched, Some(false));
        });
    }

    #[gpui_kit::test]
    async fn a_window_tells_what_went_wrong_without_one(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().expect("create a folder");
        let settings = super::SettingsFile::at(folder.path().join("settings.json"));
        std::fs::write(
            folder.path().join("settings.json"),
            r#"{"check_for_updates": false}"#,
        )
        .expect("write the settings");
        let store = cx.update(|cx| {
            super::init(cx);
            super::start(Environment::default(), settings, cx);
            cx.global::<super::Session>().store.clone()
        });
        store.update(cx, |_, cx| {
            cx.emit(Notice::Done("Pulled it".into()));
            cx.emit(Notice::Failed {
                title: "Couldn't pull it".into(),
                message: "no space left".into(),
            });
        });
        for expected in [1, 0] {
            let opening = cx.update(super::open_window);
            let window = opening.await.expect("open a window");
            cx.run_until_parked();
            let shown = window.update(cx, |_, window, cx| window.notifications(cx).len());
            assert_eq!(shown.expect("the window is open"), expected);
            let closed = window.update(cx, |_, window, _| window.remove_window());
            closed.expect("close the window");
            cx.run_until_parked();
        }
    }

    #[gpui_kit::test]
    async fn a_window_on_its_way_hears_what_else_is_wanted(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().expect("create a folder");
        let path = folder.path().join("settings.json");
        std::fs::write(&path, r#"{"check_for_updates": false}"#).expect("write the settings");
        cx.update(|cx| {
            super::init(cx);
            super::start(Environment::default(), super::SettingsFile::at(path), cx);
            super::show_window(super::Goal::Look, None, cx);
            super::show_window(super::Goal::ChangeSettings, None, cx);
            super::show_window(super::Goal::Look, None, cx);
        });
        cx.run_until_parked();
        let windows = cx.windows();
        assert_eq!(windows.len(), 1);
        let has_settings = windows[0].update(cx, |_, window, cx| window.has_active_dialog(cx));
        assert!(has_settings.expect("the window is open"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_window_icon_can_be_read() {
        assert!(super::window_icon().is_some());
    }
}
