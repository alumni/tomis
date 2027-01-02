//! The icon in the system's tray, from which the app can be reached while it has
//! no window.

use futures::channel::mpsc;

pub use system::Tray;

/// What the user wants from the icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Show,
    Quit,
}

pub type Events = mpsc::UnboundedSender<Event>;

const SHOW: &str = "Show Tomis";
const QUIT: &str = "Quit";

/// The app's icon in one colour, which the system replaces with its own.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const SYMBOL: &str = include_str!("../../../packaging/icons/tomis-symbolic.svg");

/// Draws the icon in black, as RGBA, with its width and height.
#[cfg(any(target_os = "macos", test))]
fn symbol(cx: &gpui_kit::App) -> Result<(Vec<u8>, u32, u32), Box<dyn std::error::Error>> {
    // Twice its size, for the screens of Macs.
    let image = cx
        .svg_renderer()
        .render_single_frame(SYMBOL.as_bytes(), 2.)?;
    let size = image.size(0);
    let mut pixels = image.as_bytes(0).ok_or("There's no image.")?.to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[..3].fill(0);
    }
    Ok((pixels, size.width.0.try_into()?, size.height.0.try_into()?))
}

#[cfg(target_os = "linux")]
mod system {
    use std::io::{self, ErrorKind};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use gpui_kit::{App, Task};
    use ksni::menu::StandardItem;
    use ksni::{Category, Error, Handle, Icon, MenuItem, ToolTip, TrayMethods as _};

    use super::{Event, Events, QUIT, SHOW, SYMBOL};

    /// Panels replace the colour of icons whose names end like this.
    const SYMBOL_NAME: &str = "tomis-symbolic";

    /// For panels that don't find the other one. They take the one that they need
    /// to scale the least.
    const ICONS: [&[u8]; 2] = [
        include_bytes!("../../../packaging/icons/32.png"),
        include_bytes!("../../../packaging/icons/128.png"),
    ];

    /// The icon is there until this is dropped.
    pub struct Tray {
        has_started: Arc<AtomicBool>,
        has_desktop: Arc<AtomicBool>,
        _service: Task<()>,
    }

    impl Tray {
        pub fn new(events: Events, cx: &App) -> Self {
            let has_started = Arc::new(AtomicBool::new(false));
            // The item says so if that's wrong.
            let has_desktop = Arc::new(AtomicBool::new(true));
            let item = Item {
                events,
                has_desktop: has_desktop.clone(),
                symbol_folder: write_symbol().ok(),
            };
            let started = has_started.clone();
            let service = cx.background_executor().spawn(async move {
                // The desktop may have no tray yet, or not all the time.
                match item.assume_sni_available(true).spawn().await {
                    Ok(handle) => {
                        let _service = Service(handle);
                        started.store(true, Ordering::SeqCst);
                        std::future::pending().await
                    }
                    Err(error) => eprintln!("Tomis can't be in the tray: {error}"),
                }
            });
            Self {
                has_started,
                has_desktop,
                _service: service,
            }
        }

        /// Whether the user can see it, as far as the desktop says.
        pub fn is_shown(&self) -> bool {
            self.has_started.load(Ordering::SeqCst) && self.has_desktop.load(Ordering::SeqCst)
        }
    }

    struct Service(Handle<Item>);

    impl Drop for Service {
        fn drop(&mut self) {
            drop(self.0.shutdown());
        }
    }

    struct Item {
        events: Events,
        has_desktop: Arc<AtomicBool>,
        symbol_folder: Option<PathBuf>,
    }

    /// Puts the icon where panels can read it, as Tomis may not be installed.
    fn write_symbol() -> io::Result<PathBuf> {
        let folder = dirs::runtime_dir()
            .or_else(dirs::cache_dir)
            .ok_or(ErrorKind::NotFound)?
            .join(crate::APP_ID)
            .join("icons");
        crate::settings::write(&folder.join(format!("{SYMBOL_NAME}.svg")), SYMBOL)?;
        Ok(folder)
    }

    impl Item {
        fn send(&self, event: Event) {
            // Fails if the app is quitting.
            let _ = self.events.unbounded_send(event);
        }
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            crate::APP_ID.into()
        }

        fn title(&self) -> String {
            crate::APP_NAME.into()
        }

        fn category(&self) -> Category {
            Category::ApplicationStatus
        }

        fn icon_name(&self) -> String {
            let name = self.symbol_folder.as_ref().map(|_| SYMBOL_NAME);
            name.unwrap_or_default().into()
        }

        fn icon_theme_path(&self) -> String {
            let folder = self.symbol_folder.as_ref();
            folder.map_or_else(String::new, |folder| folder.display().to_string())
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            ICONS.iter().copied().filter_map(icon).collect()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                title: crate::APP_NAME.into(),
                ..ToolTip::default()
            }
        }

        fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
            self.send(Event::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let item = |label: &str, event| {
                let item = StandardItem {
                    label: label.into(),
                    activate: Box::new(move |this: &mut Self, _| this.send(event)),
                    ..StandardItem::default()
                };
                item.into()
            };
            vec![
                item(SHOW, Event::Show),
                MenuItem::Separator,
                item(QUIT, Event::Quit),
            ]
        }

        // GNOME does this whenever the screen is locked.
        fn tray_unavailable(&self, _: Error) -> bool {
            self.has_desktop.store(false, Ordering::SeqCst);
            true
        }

        fn tray_available(&self) {
            self.has_desktop.store(true, Ordering::SeqCst);
        }
    }

    fn icon(png: &[u8]) -> Option<Icon> {
        let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
        let image = image.into_rgba8();
        let (width, height) = image.dimensions();
        let mut data = image.into_raw();
        for pixel in data.as_chunks_mut::<4>().0 {
            // From RGBA to ARGB.
            pixel.rotate_right(1);
        }
        Some(Icon {
            width: width.try_into().ok()?,
            height: height.try_into().ok()?,
            data,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[gpui_kit::test]
        fn the_symbol_can_be_drawn(cx: &mut gpui_kit::TestAppContext) {
            let (pixels, width, height) =
                cx.update(|cx| super::super::symbol(cx).expect("draw it"));
            assert_eq!(pixels.len() as u32, width * height * 4);
            assert!(width == height && width >= 32, "{width}");
            let solid = pixels.as_chunks::<4>().0.iter();
            let solid = solid.filter(|pixel| **pixel == [0, 0, 0, 255]).count();
            assert!(solid > 100 && solid < pixels.len() / 8, "{solid}");
        }

        #[test]
        fn the_icons_can_be_read() {
            let icons: Vec<_> = ICONS.iter().filter_map(|png| icon(png)).collect();
            let sizes: Vec<_> = icons.iter().map(|icon| (icon.width, icon.height)).collect();
            assert_eq!(sizes, [(32, 32), (128, 128)]);
            // The middle is solid, so its first byte is the one for that.
            let middle = (16 * 32 + 16) * 4;
            assert_eq!(icons[0].data[middle], 255);
        }

        #[test]
        fn the_menu_sends_what_was_picked() {
            let (events, mut received) = futures::channel::mpsc::unbounded();
            let mut item = Item {
                events,
                has_desktop: Arc::new(AtomicBool::new(true)),
                symbol_folder: None,
            };
            for entry in ksni::Tray::menu(&item) {
                if let MenuItem::Standard(entry) = entry {
                    (entry.activate)(&mut item, None);
                }
            }
            assert_eq!(received.try_recv(), Ok(Event::Show));
            assert_eq!(received.try_recv(), Ok(Event::Quit));
        }

        #[test]
        fn it_is_shown_only_while_the_desktop_has_a_tray() {
            let item = Item {
                events: futures::channel::mpsc::unbounded().0,
                has_desktop: Arc::new(AtomicBool::new(true)),
                symbol_folder: None,
            };
            let tray = Tray {
                has_started: Arc::new(AtomicBool::new(false)),
                has_desktop: item.has_desktop.clone(),
                _service: Task::ready(()),
            };
            assert!(!tray.is_shown());
            tray.has_started.store(true, Ordering::SeqCst);
            assert!(tray.is_shown());
            assert!(ksni::Tray::tray_unavailable(&item, Error::NoWatcher));
            assert!(!tray.is_shown());
            ksni::Tray::tray_available(&item);
            assert!(tray.is_shown());
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod system {
    use std::sync::Arc;

    use gpui_kit::App;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use super::{Event, Events, QUIT, SHOW};

    /// The icon is there until this is dropped.
    pub struct Tray(Option<TrayIcon>);

    impl Tray {
        /// Only for the main thread, which the system asks for. All icons of a
        /// process have to use the same channel.
        pub fn new(events: Events, cx: &App) -> Self {
            let icon = build(events, cx);
            if let Err(error) = &icon {
                eprintln!("Tomis can't be in the tray: {error}");
            }
            Self(icon.ok())
        }

        /// Whether the user can see it, as far as the system says.
        pub fn is_shown(&self) -> bool {
            self.0.is_some()
        }
    }

    fn build(events: Events, cx: &App) -> Result<TrayIcon, Box<dyn std::error::Error>> {
        let show = MenuItem::new(SHOW, true, None);
        let quit = MenuItem::new(QUIT, true, None);
        let menu = Menu::new();
        menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit])?;
        let (show, quit) = (show.id().clone(), quit.id().clone());
        let picked = events.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let event = if event.id == show {
                Event::Show
            } else if event.id == quit {
                Event::Quit
            } else {
                return;
            };
            // Fails if the app is quitting.
            let _ = picked.unbounded_send(event);
        })));
        // On macOS, a click opens the menu, as with other icons there.
        if cfg!(windows) {
            // Only the first of these is used, which is why the channel is the same.
            TrayIconEvent::set_event_handler(Some(move |event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    let _ = events.unbounded_send(Event::Show);
                }
            }));
        }
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .with_tooltip(crate::APP_NAME);
        // The menu bar gives it its colour.
        #[cfg(target_os = "macos")]
        let builder = {
            let (pixels, width, height) = super::symbol(cx)?;
            builder.with_icon_templated(Icon::from_rgba(pixels, width, height)?)
        };
        // The one that `tomis.rc` adds to the executable. The taskbar leaves icons
        // as they are, whether it's light or dark.
        #[cfg(windows)]
        let builder = {
            let _ = cx;
            builder.with_icon(Icon::from_resource(1, None)?)
        };
        Ok(builder.build()?)
    }
}
