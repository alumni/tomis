//! The icon next to the system's own, which lets Tomis run without a window.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, target_os = "macos"))]
mod native;

#[cfg(target_os = "linux")]
use linux::Icon;
#[cfg(any(windows, target_os = "macos"))]
use native::Icon;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Global, Subscription, Task};

use crate::activation::Token;
use crate::settings::TraySettings;
use crate::stores::{Connection, EngineStore};
use crate::views::engine_name;

const OPEN: &str = "Open Tomis";
const SETTINGS: &str = "Settings";
const QUIT: &str = "Quit";

/// What the icon reports.
enum Event {
    Open(Token),
    Settings(Token),
    Quit,
    /// Whether the desktop has a place for icons.
    Available(bool),
}

type Events = mpsc::UnboundedSender<Event>;

struct Shown {
    icon: Icon,
    _listening: Task<()>,
}

pub struct Tray {
    settings: TraySettings,
    /// What the menu says about the engine.
    status: String,
    shown: Option<Shown>,
    /// `None` until it's known.
    is_available: Option<bool>,
    /// Opens a window if there's no place for the icon any more.
    _replacing: Task<()>,
    _store_changed: Subscription,
    _quitting: Subscription,
}

struct Current(Entity<Tray>);

impl Global for Current {}

/// Shows the icon if the settings say so. Only the app itself does this; tests
/// would put theirs next to the user's.
pub fn start(store: Entity<EngineStore>, settings: TraySettings, cx: &mut App) {
    let tray = cx.new(|cx| {
        let mut tray = Tray {
            status: status(store.read(cx)),
            settings,
            shown: None,
            is_available: None,
            _replacing: Task::ready(()),
            _store_changed: cx.observe(&store, |this: &mut Tray, store, cx| {
                let status = status(store.read(cx));
                if this.status != status {
                    if let Some(shown) = &this.shown {
                        shown.icon.set_status(&status);
                    }
                    this.status = status;
                }
            }),
            // Windows would keep showing the icon of an app that's gone.
            _quitting: cx.on_app_quit(|this: &mut Tray, _| {
                this.shown = None;
                async {}
            }),
        };
        tray.show_or_hide(cx);
        tray
    });
    cx.set_global(Current(tray));
}

/// Takes over what was changed in the settings.
pub fn apply(settings: TraySettings, cx: &mut App) {
    if let Some(tray) = current(cx) {
        tray.update(cx, |tray, cx| {
            tray.settings = settings;
            tray.show_or_hide(cx);
        });
    }
}

/// What the icon goes by.
pub fn settings(cx: &App) -> Option<TraySettings> {
    current(cx).map(|tray| tray.read(cx).settings)
}

/// Whether the user can see the icon.
pub fn is_visible(cx: &App) -> bool {
    current(cx).is_some_and(|tray| tray.read(cx).is_visible())
}

/// Whether Tomis goes on when its last window is closed.
pub fn keeps_running(cx: &App) -> bool {
    current(cx).is_some_and(|tray| {
        let tray = tray.read(cx);
        goes_on(tray.settings, tray.is_visible())
    })
}

/// Whether there's no place for the icon, though it's wanted.
pub fn is_missing(cx: &App) -> bool {
    current(cx).is_some_and(|tray| {
        let tray = tray.read(cx);
        tray.settings.show_icon && tray.is_available == Some(false)
    })
}

/// There's none in tests.
pub fn current(cx: &App) -> Option<Entity<Tray>> {
    Some(cx.try_global::<Current>()?.0.clone())
}

/// Whether the user can't see the tray because the screen is locked.
pub fn is_screen_locked(cx: &App) -> Task<bool> {
    #[cfg(target_os = "linux")]
    return crate::runtime::spawn(cx, linux::is_screen_locked());
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        Task::ready(false)
    }
}

fn goes_on(settings: TraySettings, is_visible: bool) -> bool {
    settings.show_icon && settings.keep_running && is_visible
}

impl Tray {
    fn is_visible(&self) -> bool {
        self.shown.is_some() && self.is_available == Some(true)
    }

    fn show_or_hide(&mut self, cx: &mut Context<Self>) {
        if self.settings.show_icon == self.shown.is_some() {
            return;
        }
        self.is_available = None;
        // Dropping it takes it away.
        self.shown = None;
        if self.settings.show_icon {
            let (sender, mut events) = mpsc::unbounded();
            let listening = cx.spawn(async move |this, cx| {
                while let Some(event) = events.next().await {
                    match event {
                        Event::Open(token) => {
                            cx.update(|cx| crate::show_window(crate::Goal::Look, token, cx));
                        }
                        Event::Settings(token) => cx.update(|cx| {
                            crate::show_window(crate::Goal::ChangeSettings, token, cx);
                        }),
                        Event::Quit => cx.update(|cx| cx.quit()),
                        Event::Available(is_available) => {
                            let updated = this.update(cx, |this, cx| {
                                this.is_available = Some(is_available);
                                this._replacing = if is_available {
                                    Task::ready(())
                                } else {
                                    crate::show_window_without_tray(cx)
                                };
                                cx.notify();
                            });
                            if updated.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
            self.shown = Some(Shown {
                icon: Icon::new(&self.status, sender, cx),
                _listening: listening,
            });
        }
        cx.notify();
    }
}

/// What the menu says about the engine.
fn status(store: &EngineStore) -> String {
    match store.connection() {
        Connection::Searching => "Looking for an engine…".to_owned(),
        Connection::Unavailable(_) => "No container engine is running".to_owned(),
        Connection::Lost(engine) => format!("{} – not answering", engine_name(engine)),
        Connection::Connected(engine) => {
            let containers = store.containers().iter();
            let running = containers.filter(|container| container.state.is_running());
            let running = store.is_loaded().then(|| running.count());
            with_count(&engine_name(engine), running)
        }
    }
}

fn with_count(engine: &str, running: Option<usize>) -> String {
    match running {
        // The lists are still on their way.
        None => engine.to_owned(),
        Some(0) => format!("{engine} – none running"),
        Some(running) => format!("{engine} – {running} running"),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use tomis_engine::Environment;

    use super::*;
    use crate::state::StateFile;

    #[test]
    fn it_goes_on_only_where_it_can_be_found_again() {
        for (show_icon, keep_running, is_visible, expected) in [
            (true, true, true, true),
            (true, true, false, false),
            (true, false, true, false),
            (false, true, true, false),
            (false, false, false, false),
        ] {
            let settings = TraySettings {
                show_icon,
                keep_running,
            };
            assert_eq!(goes_on(settings, is_visible), expected, "{settings:?}");
        }
    }

    #[test]
    fn the_status_counts_what_runs() {
        assert_eq!(with_count("Podman 5.7.1", None), "Podman 5.7.1");
        assert_eq!(
            with_count("Podman 5.7.1", Some(0)),
            "Podman 5.7.1 – none running"
        );
        assert_eq!(
            with_count("Podman 5.7.1", Some(2)),
            "Podman 5.7.1 – 2 running"
        );
    }

    #[gpui_kit::test]
    fn without_an_icon_closing_quits(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::runtime::init(cx).expect("runtime");
            assert!(!keeps_running(cx));
            let store =
                cx.new(|cx| EngineStore::new(Environment::default(), StateFile::new(None), cx));
            assert_eq!(status(store.read(cx)), "Looking for an engine…");
            let settings = TraySettings {
                show_icon: false,
                keep_running: true,
            };
            start(store, settings, cx);
            assert!(!is_visible(cx));
            assert!(!is_missing(cx));
            assert!(!keeps_running(cx));
        });
    }
}
