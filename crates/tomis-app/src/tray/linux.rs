//! Linux panels draw the icon and the menu themselves, and ask for them over
//! D-Bus.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{self, TryRecvError};
use gpui_kit::App;
use ksni::menu::StandardItem;
use ksni::{Category, MenuItem, ToolTip, TrayMethods as _};
use zbus::proxy::MethodFlags;

use super::{Event, Events, OPEN, QUIT, SETTINGS};
use crate::activation::Token;
use crate::{APP_ID, APP_NAME};

/// Panels replace the colour of icons whose names end like this with their own.
const ICON_NAME: &str = "tomis-symbolic";
const ICON: &str = include_str!("../../../../packaging/icons/tomis-symbolic.svg");

/// How long to wait before trying again to make the icon.
const RETRY: Duration = Duration::from_secs(5);

pub struct Icon {
    /// Dropping it takes the icon away.
    statuses: mpsc::UnboundedSender<String>,
}

impl Icon {
    pub fn new(status: &str, events: Events, cx: &App) -> Self {
        let (statuses, mut updates) = mpsc::unbounded();
        let status = status.to_owned();
        // Detached, because it still has to say goodbye to the panel.
        let executor = cx.background_executor().clone();
        cx.background_executor()
            .spawn(async move {
                let mut status = status;
                let mut is_first_try = true;
                let handle = loop {
                    let is_refused = Arc::new(AtomicBool::new(false));
                    let item = Item {
                        status: status.clone(),
                        events: events.clone(),
                        icon_folder: write_icon().ok(),
                        is_refused: is_refused.clone(),
                    };
                    // It's corrected at once if there's no panel. One can also
                    // start later than Tomis, or again. Not on later tries,
                    // which would keep putting off the window.
                    if is_first_try {
                        item.report(Event::Available(true));
                    }
                    if let Ok(handle) = item.assume_sni_available(true).spawn().await {
                        if !is_first_try && !is_refused.load(Ordering::Relaxed) {
                            let _ = events.unbounded_send(Event::Available(true));
                        }
                        break handle;
                    }
                    if is_first_try {
                        let _ = events.unbounded_send(Event::Available(false));
                        is_first_try = false;
                    }
                    executor.timer(RETRY).await;
                    loop {
                        match updates.try_recv() {
                            Ok(newer) => status = newer,
                            Err(TryRecvError::Empty) => break,
                            // The icon isn't wanted any more.
                            Err(TryRecvError::Closed) => return,
                        }
                    }
                };
                // It may be from before the last try.
                handle.update(|item| item.status = status).await;
                while let Some(status) = updates.next().await {
                    handle.update(|item| item.status = status).await;
                }
                handle.shutdown().await;
            })
            .detach();
        Self { statuses }
    }

    pub fn set_status(&self, status: &str) {
        // Fails if there's no D-Bus, and so no icon.
        let _ = self.statuses.unbounded_send(status.to_owned());
    }
}

/// GNOME has no extensions while the screen is locked, and so no tray. Others
/// don't know this name, and keep theirs.
pub async fn is_screen_locked() -> bool {
    async fn ask() -> zbus::Result<Option<bool>> {
        let connection = zbus::Connection::session().await?;
        let name = "org.gnome.ScreenSaver";
        let screen = zbus::Proxy::new(&connection, name, "/org/gnome/ScreenSaver", name).await?;
        let flags = MethodFlags::NO_AUTO_START;
        screen.call_with_flags("GetActive", flags, &()).await
    }
    matches!(ask().await, Ok(Some(true)))
}

/// Puts the icon where the panel can read it. Tomis may not be installed, and
/// the files in an AppImage are only there for Tomis.
fn write_icon() -> io::Result<PathBuf> {
    let folder = dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .ok_or(io::ErrorKind::NotFound)?
        .join(APP_ID)
        .join("icons");
    crate::settings::write(&folder.join(format!("{ICON_NAME}.svg")), ICON)?;
    Ok(folder)
}

struct Item {
    status: String,
    events: Events,
    icon_folder: Option<PathBuf>,
    /// Whether the panel has turned it away.
    is_refused: Arc<AtomicBool>,
}

impl Item {
    fn report(&self, event: Event) {
        // Fails once the icon isn't wanted any more.
        let _ = self.events.unbounded_send(event);
    }

    fn entry(label: &str, event: fn(Token) -> Event) -> MenuItem<Self> {
        StandardItem {
            label: label.to_owned(),
            activate: Box::new(move |item: &mut Self, token| item.report(event(token))),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        APP_ID.to_owned()
    }

    fn title(&self) -> String {
        APP_NAME.to_owned()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn icon_name(&self) -> String {
        // The one in colour is there if Tomis is installed.
        let name = self.icon_folder.as_ref().map_or(APP_ID, |_| ICON_NAME);
        name.to_owned()
    }

    fn icon_theme_path(&self) -> String {
        let folder = self.icon_folder.as_ref();
        folder.map_or_else(String::new, |folder| folder.display().to_string())
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: APP_NAME.to_owned(),
            description: self.status.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _: i32, _: i32, token: Token) {
        self.report(Event::Open(token));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let status = StandardItem {
            label: self.status.clone(),
            enabled: false,
            ..Default::default()
        };
        vec![
            status.into(),
            MenuItem::Separator,
            Self::entry(OPEN, Event::Open),
            Self::entry(SETTINGS, Event::Settings),
            Self::entry(QUIT, |_| Event::Quit),
        ]
    }

    fn tray_available(&self) {
        self.report(Event::Available(true));
    }

    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        self.is_refused.store(true, Ordering::Relaxed);
        self.report(Event::Available(false));
        // Wait for it to come back.
        true
    }
}
