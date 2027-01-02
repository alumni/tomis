//! Brings a window to the front.
//!
//! Wayland only allows that with a token from the program the user was in, such
//! as the panel. GPUI takes one when it starts, but not later.

use gpui_kit::Window;

/// The permission to take the focus.
pub type Token = Option<String>;

/// The one Tomis was started with.
pub fn token() -> Token {
    std::env::var("XDG_ACTIVATION_TOKEN").ok()
}

pub fn activate(window: &Window, token: Token) {
    #[cfg(target_os = "linux")]
    if let Some(token) = token
        && wayland::activate(window, token).is_some()
    {
        return;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = token;
    window.activate_window();
}

#[cfg(target_os = "linux")]
mod wayland {
    use std::sync::OnceLock;

    use gpui_kit::Window;
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    /// Made once, because the compositor keeps something for each connection
    /// that looks for it. `None` if it has no such tokens.
    static ACTIVATION: OnceLock<Option<(Connection, XdgActivationV1)>> = OnceLock::new();

    /// `None` if this isn't Wayland, or it has no such tokens.
    pub fn activate(window: &Window, token: String) -> Option<()> {
        let display = HasDisplayHandle::display_handle(window).ok()?.as_raw();
        let surface = HasWindowHandle::window_handle(window).ok()?.as_raw();
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
            (display, surface)
        else {
            return None;
        };
        let (connection, activation) = ACTIVATION
            .get_or_init(|| {
                // SAFETY: GPUI has one display, and keeps it until Tomis ends.
                let backend =
                    unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
                bind(Connection::from_backend(backend))
            })
            .as_ref()?;
        // SAFETY: it's GPUI's, which keeps it for as long as the window is there.
        let surface = unsafe {
            ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()).ok()?
        };
        let surface = WlSurface::from_id(connection, surface).ok()?;
        activation.activate(token, &surface);
        connection.flush().ok()
    }

    fn bind(connection: Connection) -> Option<(Connection, XdgActivationV1)> {
        // With a queue of its own, so that GPUI misses nothing.
        let (globals, queue) = registry_queue_init::<Ignore>(&connection).ok()?;
        let activation = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
        Some((connection, activation))
    }

    /// Nothing that's said here needs an answer.
    struct Ignore;

    impl Dispatch<WlRegistry, GlobalListContents> for Ignore {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(Ignore: ignore XdgActivationV1);
}
