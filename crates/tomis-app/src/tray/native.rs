//! Windows and macOS have their own icons and menus.

use std::cell::RefCell;
use std::rc::Rc;
#[cfg(windows)]
use std::rc::Weak;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_kit::{App, AsyncApp, Task};
use image::ImageFormat;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{Event, Events, OPEN, QUIT, SETTINGS};
use crate::APP_NAME;

/// Only how solid it is at each place matters.
const ICON: &[u8] = include_bytes!("../../../../packaging/icons/tomis-symbolic.png");

/// Who hears about clicks. The library takes only one listener for as long as
/// the app runs, but the icon can come and go.
static LISTENER: Mutex<Option<Events>> = Mutex::new(None);

/// How long to wait before trying again to make the icon.
const RETRY: Duration = Duration::from_secs(5);

pub struct Icon {
    made: Rc<RefCell<Made>>,
    _retrying: Task<()>,
}

struct Made {
    status: String,
    /// `None` while the system refuses it.
    shown: Option<Shown>,
}

struct Shown {
    /// The only one that keeps it, so that dropping it takes the icon away.
    tray: Rc<TrayIcon>,
    status: MenuItem,
    #[cfg(windows)]
    _following_taskbar: Task<()>,
}

impl Icon {
    pub fn new(status: &str, events: Events, cx: &App) -> Self {
        listen(events.clone());
        let made = Rc::new(RefCell::new(Made {
            status: status.to_owned(),
            shown: Shown::new(status, cx).ok(),
        }));
        let is_shown = made.borrow().shown.is_some();
        // Fails once the icon isn't wanted any more.
        let _ = events.unbounded_send(Event::Available(is_shown));
        let retrying = if is_shown {
            Task::ready(())
        } else {
            let made = made.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                loop {
                    cx.background_executor().timer(RETRY).await;
                    let is_shown = cx.update(|cx| {
                        let mut made = made.borrow_mut();
                        made.shown = Shown::new(&made.status, cx).ok();
                        made.shown.is_some()
                    });
                    if is_shown {
                        let _ = events.unbounded_send(Event::Available(true));
                        return;
                    }
                }
            })
        };
        Self {
            made,
            _retrying: retrying,
        }
    }

    pub fn set_status(&self, status: &str) {
        let mut made = self.made.borrow_mut();
        status.clone_into(&mut made.status);
        if let Some(shown) = &made.shown {
            shown.status.set_text(status);
            // At worst it's the earlier one.
            let _ = shown.tray.set_tooltip(Some(tooltip(status)));
        }
    }
}

impl Shown {
    fn new(status: &str, cx: &App) -> Result<Self, Box<dyn std::error::Error>> {
        let item = MenuItem::with_id("status", status, false, None);
        let menu = Menu::with_items(&[
            &item,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("open", OPEN, true, None),
            &MenuItem::with_id("settings", SETTINGS, true, None),
            &MenuItem::with_id("quit", QUIT, true, None),
        ])?;
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            // Anywhere but on macOS, that's for the right button.
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .with_tooltip(tooltip(status));
        #[cfg(target_os = "macos")]
        {
            let _ = cx;
            // The menu bar gives it its colour.
            let tray = Rc::new(builder.with_icon_templated(icon(0)?).build()?);
            Ok(Self { tray, status: item })
        }
        #[cfg(windows)]
        {
            let is_light = has_light_taskbar();
            let tray = Rc::new(builder.with_icon(icon(shade(is_light))?).build()?);
            let following = cx.spawn({
                // A task that's cancelled is only dropped while the app runs.
                let tray = Rc::downgrade(&tray);
                async move |cx: &mut AsyncApp| follow_taskbar(tray, is_light, cx).await
            });
            Ok(Self {
                tray,
                status: item,
                _following_taskbar: following,
            })
        }
    }
}

fn tooltip(status: &str) -> String {
    format!("{APP_NAME}\n{status}")
}

fn listen(events: Events) {
    fn report(event: Event) {
        let listener = LISTENER.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(events) = &*listener {
            // Fails once the icon isn't wanted any more.
            let _ = events.unbounded_send(event);
        }
    }
    *LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = Some(events);
    MenuEvent::set_event_handler(Some(Arc::new(|event: MenuEvent| {
        match event.id().as_ref() {
            "open" => report(Event::Open(None)),
            "settings" => report(Event::Settings(None)),
            "quit" => report(Event::Quit),
            _ => {}
        }
    })));
    TrayIconEvent::set_event_handler(Some(|event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
            && !cfg!(target_os = "macos")
        {
            report(Event::Open(None));
        }
    }));
}

/// The icon in a shade of grey.
fn icon(shade: u8) -> Result<tray_icon::Icon, Box<dyn std::error::Error>> {
    let (pixels, width, height) = pixels(shade)?;
    Ok(tray_icon::Icon::from_rgba(pixels, width, height)?)
}

fn pixels(shade: u8) -> image::ImageResult<(Vec<u8>, u32, u32)> {
    let mut icon = image::load_from_memory_with_format(ICON, ImageFormat::Png)?.into_rgba8();
    for pixel in icon.pixels_mut() {
        pixel.0[..3].fill(shade);
    }
    let (width, height) = icon.dimensions();
    Ok((icon.into_raw(), width, height))
}

/// Black on a light taskbar, and white on a dark one.
#[cfg(windows)]
fn shade(is_light: bool) -> u8 {
    if is_light { 0 } else { 255 }
}

/// The taskbar has a setting of its own, apart from that of apps.
#[cfg(windows)]
fn has_light_taskbar() -> bool {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let key = windows_registry::CURRENT_USER.open(KEY);
    // Without the setting, it's dark.
    key.and_then(|key| key.get_u32("SystemUsesLightTheme"))
        .is_ok_and(|is_light| is_light != 0)
}

/// GPUI only knows the setting of apps, and only tells windows about it.
#[cfg(windows)]
async fn follow_taskbar(tray: Weak<TrayIcon>, mut is_light: bool, cx: &mut AsyncApp) {
    const PAUSE: Duration = Duration::from_secs(2);
    loop {
        cx.background_executor().timer(PAUSE).await;
        let Some(tray) = tray.upgrade() else {
            return;
        };
        let now = has_light_taskbar();
        if now != is_light
            && let Ok(icon) = icon(shade(now))
            && tray.set_icon(Some(icon)).is_ok()
        {
            is_light = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_has_one_colour_and_no_background() {
        let (light, width, height) = pixels(255).expect("read the icon");
        let (dark, ..) = pixels(0).expect("read the icon");
        assert_eq!(light.len(), (width * height * 4) as usize);
        let (light, _) = light.as_chunks::<4>();
        let (dark, _) = dark.as_chunks::<4>();
        assert!(light.iter().all(|pixel| pixel[..3] == [255; 3]));
        assert!(dark.iter().all(|pixel| pixel[..3] == [0; 3]));
        assert!(light.iter().zip(dark).all(|(a, b)| a[3] == b[3]));
        assert!(light.iter().any(|pixel| pixel[3] == 0));
        assert!(light.iter().any(|pixel| pixel[3] == 255));
    }
}
