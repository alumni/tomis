//! Tomis, a container manager for Docker and Podman.

pub mod appearance;
mod assets;
mod background;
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

use futures::future::Either;
use futures::stream;
use gpui_kit::component::TitleBar;
use gpui_kit::component::input::Paste;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, Entity, Global, KeyBinding, QuitMode, Task, TitlebarOptions, WeakEntity,
    WindowBounds, WindowDecorations, WindowOptions, actions, px, size,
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

/// What stays when the window is closed, and is there again in the next one.
#[derive(Clone)]
struct Lasting {
    store: Entity<stores::EngineStore>,
    updates: Entity<stores::Updates>,
    panel: Entity<views::BottomPanel>,
    settings: SettingsFile,
}

impl Global for Lasting {}

/// The windows' contents, for what's asked of the app as a whole.
#[derive(Default)]
struct Workspaces(Vec<(AnyWindowHandle, WeakEntity<views::Workspace>)>);

impl Global for Workspaces {}

/// Runs the app until the user quits. If it's already running, that one shows
/// its window instead.
pub fn run() {
    let settings = SettingsFile::usual();
    let folder = dirs::runtime_dir().or_else(|| settings.folder().map(Into::into));
    let requests = match folder.map(|folder| instance::claim(&folder)) {
        Some(Ok(None)) => {
            // It keeps its own environment, such as `DOCKER_HOST`.
            eprintln!("Tomis is already running, so this showed its window.");
            return;
        }
        Some(Ok(Some(instance))) => Some(instance.requests()),
        // Two windows are better than none.
        Some(Err(_)) | None => None,
    };
    let application = gpui_kit::application().with_assets(Assets);
    // macOS does this for a click in the Dock while there's no window.
    application.on_reopen(background::ask_to_show);
    application.run(|cx| {
        init(cx);
        // Otherwise it quits with the last window wherever that's usual.
        cx.set_quit_mode(QuitMode::Explicit);
        let asked = background::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() && !background::goes_on(cx) {
                cx.quit();
            }
        })
        .detach();
        let goes_to_tray = settings.load().unwrap_or_default().close_to_tray;
        let is_hidden = std::env::args_os().any(|argument| argument == login::HIDDEN);
        start(Environment::current(), settings, cx);
        login::renew();
        let opening = if is_hidden && goes_to_tray {
            background::start_hidden(cx);
            None
        } else {
            Some(reopen_window(cx))
        };
        if opening.is_some() {
            cx.activate(true);
        }
        cx.spawn(async move |cx| {
            if let Some(opening) = opening
                && let Err(error) = opening.await
            {
                // Without a window, nobody could quit it or start another.
                eprintln!("Tomis can't open its window: {error:#}");
                cx.update(|cx| cx.quit());
                return;
            }
            let requests = match requests {
                Some(requests) => Either::Left(requests),
                None => Either::Right(stream::empty()),
            };
            background::serve(asked, requests, reopen_window, cx).await;
        })
        .detach();
    });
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
    let active = cx.active_window();
    let workspaces = &mut cx.default_global::<Workspaces>().0;
    workspaces.retain(|(_, workspace)| workspace.is_upgradable());
    let found = workspaces
        .iter()
        .find(|(window, _)| Some(*window) == active);
    let Some((window, workspace)) = found.or(workspaces.first()).cloned() else {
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

/// Opens the first window.
pub fn open_window(
    environment: Environment,
    settings: SettingsFile,
    cx: &mut App,
) -> Task<gpui_kit::Result<AnyWindowHandle>> {
    start(environment, settings, cx);
    reopen_window(cx)
}

/// Starts what goes on with and without a window.
fn start(environment: Environment, settings: SettingsFile, cx: &mut App) {
    let store = cx.new(|cx| stores::EngineStore::new(environment, settings.state_file(), cx));
    let lasting = Lasting {
        store,
        updates: cx.new(|_| stores::Updates::new(settings.state_file())),
        panel: cx.new(|_| views::BottomPanel::default()),
        settings,
    };
    cx.set_global(lasting);
}

/// Opens a window on what was started, after the one before was closed.
pub fn reopen_window(cx: &mut App) -> Task<gpui_kit::Result<AnyWindowHandle>> {
    let Lasting {
        store,
        updates,
        panel,
        settings,
    } = cx.global::<Lasting>().clone();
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
        let workspace =
            cx.new(|cx| views::Workspace::new(store, updates, panel, settings, window, cx));
        let known = (window.window_handle(), workspace.downgrade());
        let workspaces = &mut cx.default_global::<Workspaces>().0;
        workspaces.retain(|(_, workspace)| workspace.is_upgradable());
        workspaces.push(known);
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
    use gpui_kit::{Keystroke, TestAppContext};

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

    #[cfg(target_os = "linux")]
    #[test]
    fn the_window_icon_can_be_read() {
        assert!(super::window_icon().is_some());
    }
}
