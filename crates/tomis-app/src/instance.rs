//! Makes sure that Tomis runs only once. It can be running without a window,
//! and starting it again is how people will look for it.

use std::time::Duration;

use futures::{FutureExt as _, Stream};
use gpui_kit::{App, Task};

use crate::activation::Token;

/// Tomis would rather run twice than not start at all.
const TIMEOUT: Duration = Duration::from_secs(3);

pub enum Claim {
    /// This is the only one. It hears about each later start.
    First(Starts),
    /// There is one already.
    #[cfg_attr(target_os = "macos", expect(dead_code))]
    Running,
}

pub type Starts = std::pin::Pin<Box<dyn Stream<Item = Start> + Send>>;

/// What a later start says.
#[derive(Debug, PartialEq)]
pub struct Start {
    /// Permission to take the focus.
    pub token: Token,
    /// Its version, where it can be told.
    pub version: Option<String>,
}

/// Finds out whether Tomis runs already, and if so, has that one show its
/// window if `show` is set.
pub fn claim(show: bool, token: Token, cx: &App) -> Task<Claim> {
    let claiming = crate::runtime::spawn(cx, system::claim(show, token));
    let timeout = cx.background_executor().timer(TIMEOUT);
    cx.background_executor().spawn(async move {
        let claim = futures::select_biased! {
            claim = claiming.fuse() => claim,
            () = timeout.fuse() => None,
        };
        claim.unwrap_or_else(|| Claim::First(Box::pin(futures::stream::pending())))
    })
}

/// One that's being developed doesn't get in the way of the real one.
#[cfg(any(windows, target_os = "linux"))]
const NAME: &str = if cfg!(debug_assertions) {
    "io.github.alumni.tomis.Devel"
} else {
    "io.github.alumni.tomis"
};

/// The first one owns a name on the session's D-Bus.
#[cfg(target_os = "linux")]
mod system {
    use std::collections::HashMap;

    use futures::StreamExt as _;
    use futures::channel::mpsc;
    use zbus::fdo::{RequestNameFlags, RequestNameReply};
    use zbus::{Connection, Error, OwnedVariant, Variant, connection, interface};

    use super::{Claim, NAME, Start, Token};

    /// The freedesktop.org specification for desktop entries has this.
    const INTERFACE: &str = "org.freedesktop.Application";

    /// The same one names this entry of the platform data.
    const TOKEN: &str = "activation-token";

    /// This one is Tomis's own.
    const VERSION: &str = "version";

    struct Application(mpsc::UnboundedSender<Start>);

    #[interface(name = "org.freedesktop.Application")]
    impl Application {
        fn activate(&self, mut platform_data: HashMap<String, OwnedVariant>) {
            let mut text = |name| {
                let value = platform_data.remove(name);
                value.and_then(|value| String::try_from(value).ok())
            };
            let start = Start {
                token: text(TOKEN),
                version: text(VERSION),
            };
            // Fails only while Tomis quits.
            let _ = self.0.unbounded_send(start);
        }
    }

    /// `None` if there's no D-Bus to ask.
    pub async fn claim(show: bool, token: Token) -> Option<Claim> {
        let version = env!("CARGO_PKG_VERSION");
        claim_name(NAME, show, token, version).await.ok()
    }

    pub(super) async fn claim_name(
        name: &'static str,
        show: bool,
        token: Token,
        version: &str,
    ) -> zbus::Result<Claim> {
        let path = format!("/{}", name.replace('.', "/"));
        let (sender, starts) = mpsc::unbounded();
        let connection = connection::Builder::session()
            .serve_at(path.as_str(), Application(sender))
            .build()
            .await?;
        let flags = RequestNameFlags::DO_NOT_QUEUE;
        match connection.request_name_with_flags(name, flags).await {
            Ok(RequestNameReply::Exists) | Err(Error::NameTaken) => {}
            Ok(_) => {
                // The name goes when the connection does.
                let starts = starts.map(move |start| {
                    let _: &Connection = &connection;
                    start
                });
                return Ok(Claim::First(Box::pin(starts)));
            }
            Err(error) => return Err(error),
        }
        if show {
            let token = token.map(|token| (TOKEN, Variant::from(token)));
            let mut platform_data: HashMap<_, _> = token.into_iter().collect();
            platform_data.insert(VERSION, Variant::from(version.to_owned()));
            connection
                .call_method(
                    Some(name),
                    path.as_str(),
                    Some(INTERFACE),
                    "Activate",
                    &(platform_data,),
                )
                .await?;
        }
        Ok(Claim::Running)
    }
}

/// The first one makes an event that later ones set.
#[cfg(windows)]
mod system {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::ptr;

    use futures::channel::mpsc;
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, INFINITE, SetEvent, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

    use super::{Claim, NAME, Start, Token};

    /// `None` if it can't be found out.
    pub async fn claim(show: bool, _: Token) -> Option<Claim> {
        claim_event(NAME, show)
    }

    pub(super) fn claim_event(name: &str, show: bool) -> Option<Claim> {
        // Other users of the computer can't get at what's local to the session.
        let name: Vec<u16> = format!(r"Local\{name}\0").encode_utf16().collect();
        // SAFETY: the name ends with a zero and outlives the call.
        let (event, error) = unsafe {
            let event = CreateEventW(ptr::null(), 0, 0, name.as_ptr());
            (event, GetLastError())
        };
        if event.is_null() {
            return None;
        }
        // SAFETY: it was just made, and nothing else closes it.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        if error == ERROR_ALREADY_EXISTS {
            // Windows lets only the program that the user just started come to
            // the front, unless that one passes it on.
            // SAFETY: the handle is open.
            let is_told = !show
                || unsafe {
                    AllowSetForegroundWindow(ASFW_ANY);
                    SetEvent(event.as_raw_handle()) != 0
                };
            return is_told.then_some(Claim::Running);
        }
        let (sender, starts) = mpsc::unbounded();
        // It waits for as long as Tomis runs, and ends with it.
        std::thread::spawn(move || {
            // SAFETY: the handle is open until this ends. Waiting resets it.
            while unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
                let start = Start {
                    token: None,
                    version: None,
                };
                if sender.unbounded_send(start).is_err() {
                    return;
                }
            }
        });
        Some(Claim::First(Box::pin(starts)))
    }
}

/// The system starts apps only once, and tells them if they're opened again.
#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    use super::{Claim, Token};

    pub async fn claim(_show: bool, _: Token) -> Option<Claim> {
        None
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use futures::StreamExt as _;

    use super::*;

    #[cfg(target_os = "linux")]
    async fn claim(show: bool, token: Token) -> Option<Claim> {
        // There may be no D-Bus where this runs.
        system::claim_name("io.github.alumni.tomis.Test", show, token, "1.2.3")
            .await
            .ok()
    }

    #[cfg(windows)]
    async fn claim(show: bool, _: Token) -> Option<Claim> {
        system::claim_event(&format!("{NAME}-test-{}", std::process::id()), show)
    }

    #[tokio::test]
    async fn the_first_one_hears_about_later_ones() {
        let Some(Claim::First(mut starts)) = claim(true, None).await else {
            if cfg!(windows) {
                panic!("an event can always be made");
            }
            return;
        };
        for token in [None, Some("focus".to_owned()), None] {
            assert!(matches!(
                claim(true, token.clone()).await,
                Some(Claim::Running)
            ));
            let start = tokio::time::timeout(Duration::from_secs(5), starts.next()).await;
            // Only Wayland needs a token, and only D-Bus can say more.
            let expected = Start {
                token: token.filter(|_| cfg!(target_os = "linux")),
                version: cfg!(target_os = "linux").then(|| "1.2.3".to_owned()),
            };
            assert_eq!(start, Ok(Some(expected)));
        }
        assert!(matches!(claim(false, None).await, Some(Claim::Running)));
        let start = tokio::time::timeout(Duration::from_millis(200), starts.next()).await;
        assert!(start.is_err(), "nobody asked for a window");
    }
}
