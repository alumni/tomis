//! Keeps the app running without a window, and brings the window back.

use std::time::Duration;

use futures::channel::mpsc;
use futures::{Stream, StreamExt as _, stream};
use gpui_kit::{App, AsyncApp, Global, Task};

use crate::instance::Request;
use crate::tray::{Event, Events, Tray};

/// Missing where nobody could bring the window back, as in tests.
struct Background {
    events: Events,
    /// Only there if the app should go on without a window.
    tray: Option<Tray>,
}

impl Global for Background {}

/// From here on, the app can have a tray icon. What it's asked to do comes from
/// the receiver.
pub fn init(cx: &mut App) -> mpsc::UnboundedReceiver<Event> {
    let (events, receiver) = mpsc::unbounded();
    cx.set_global(Background { events, tray: None });
    // Windows shows the icon of a process that's gone until the mouse is on it.
    cx.on_app_quit(|cx| {
        set_close_to_tray(false, cx);
        async {}
    })
    .detach();
    receiver
}

/// How long the desktop may take to have a tray after the user has logged in.
const PATIENCE: Duration = Duration::from_secs(30);

/// Goes on without a window from the start. If there's no tray in the end, the
/// window opens after all, or nobody would know that the app runs.
pub fn start_hidden(cx: &mut App) {
    set_close_to_tray(true, cx);
    wait_for_tray(cx);
}

fn wait_for_tray(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PATIENCE).await;
        cx.update(|cx| {
            if cx.windows().is_empty() && !goes_on(cx) {
                ask_to_show(cx);
            }
        });
    })
    .detach();
}

/// Shows the window, as if the icon had been clicked.
pub fn ask_to_show(cx: &mut App) {
    if let Some(background) = cx.try_global::<Background>() {
        // Fails if the app is quitting.
        let _ = background.events.unbounded_send(Event::Show);
    }
}

/// Shows the icon or takes it away. Without it, the app quits with its window.
pub fn set_close_to_tray(is_wanted: bool, cx: &mut App) {
    let Some(background) = cx.try_global::<Background>() else {
        return;
    };
    if is_wanted == background.tray.is_some() {
        return;
    }
    let tray = is_wanted.then(|| Tray::new(background.events.clone(), cx));
    cx.global_mut::<Background>().tray = tray;
}

/// Whether the user could still reach the app without a window.
pub fn goes_on(cx: &App) -> bool {
    let background = cx.try_global::<Background>();
    let tray = background.and_then(|background| background.tray.as_ref());
    tray.is_some_and(Tray::is_shown)
}

/// Shows the window or quits, for whoever asks. `open` is for when there's no
/// window. It's all one after another, so that there's never more than one. Ends
/// if the app quits because nobody could reach it.
pub async fn serve<W: 'static>(
    events: impl Stream<Item = Event>,
    requests: impl Stream<Item = Request>,
    open: impl Fn(&mut App) -> Task<gpui_kit::Result<W>>,
    cx: &mut AsyncApp,
) {
    let events = events.map(|event| (event, None));
    let requests = requests.map(|request| (Event::Show, Some(request)));
    let mut asked = std::pin::pin!(stream::select(events, requests));
    while let Some((event, request)) = asked.next().await {
        match event {
            Event::Show => {
                let shown = cx.update(|cx| show(&open, cx)).await;
                match (shown, request) {
                    (Ok(()), Some(request)) => request.answer(),
                    (Ok(()), None) => {}
                    (Err(error), _) => {
                        eprintln!("Tomis can't show its window: {error:#}");
                        let is_lost = cx.update(|cx| {
                            let is_lost = cx.windows().is_empty() && !goes_on(cx);
                            if is_lost {
                                cx.quit();
                            }
                            is_lost
                        });
                        if is_lost {
                            return;
                        }
                    }
                }
            }
            Event::Quit => cx.update(|cx| cx.quit()),
        }
    }
}

fn show<W: 'static>(
    open: impl Fn(&mut App) -> Task<gpui_kit::Result<W>>,
    cx: &mut App,
) -> Task<gpui_kit::Result<()>> {
    cx.activate(true);
    let windows = cx.windows();
    if windows.is_empty() {
        let opening = open(cx);
        return cx.spawn(async move |_| opening.await.map(drop));
    }
    // Fails for one that's closing.
    let shown = windows
        .into_iter()
        .try_for_each(|window| window.update(cx, |_, window, _| window.activate_window()));
    Task::ready(shown)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use futures::channel::mpsc;
    use gpui_kit::prelude::*;
    use gpui_kit::{Context, Empty, Render, TestAppContext, Window, WindowOptions};

    use super::*;

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[gpui_kit::test]
    fn there_is_one_window_however_often_it_is_asked_for(cx: &mut TestAppContext) {
        let (events, received) = mpsc::unbounded();
        let opened = Rc::new(Cell::new(0));
        let count = opened.clone();
        let open = move |cx: &mut App| {
            count.set(count.get() + 1);
            cx.spawn(async move |cx| {
                // Real ones take a moment too.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                let options = WindowOptions::default();
                cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| Page)))
                    .await
            })
        };
        cx.update(|cx| {
            cx.spawn(async move |cx| serve(received, stream::empty(), open, cx).await)
                .detach();
        });
        let ask = |cx: &mut TestAppContext| {
            for _ in 0..3 {
                events.unbounded_send(Event::Show).expect("it listens");
            }
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(100));
            cx.run_until_parked();
        };
        ask(cx);
        assert_eq!((opened.get(), cx.windows().len()), (1, 1));

        let window = cx.windows()[0];
        cx.update(|cx| window.update(cx, |_, window, _| window.remove_window()))
            .expect("close it");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        ask(cx);
        assert_eq!((opened.get(), cx.windows().len()), (2, 1));
    }

    #[gpui_kit::test]
    fn it_ends_if_nobody_could_reach_it(cx: &mut TestAppContext) {
        let (events, received) = mpsc::unbounded();
        let open = |_: &mut App| Task::ready(Err::<(), _>(std::fmt::Error.into()));
        let serving = cx.update(|cx| {
            cx.spawn(async move |cx| serve(received, stream::empty(), open, cx).await)
        });
        cx.run_until_parked();
        assert!(!serving.is_ready());
        events.unbounded_send(Event::Show).expect("it listens");
        cx.run_until_parked();
        assert!(serving.is_ready());
    }

    #[gpui_kit::test]
    fn without_a_tray_it_does_not_stay_hidden(cx: &mut TestAppContext) {
        let mut asked = cx.update(|cx| {
            let (events, asked) = mpsc::unbounded();
            // The app's own icon would be next to the user's.
            cx.set_global(Background { events, tray: None });
            wait_for_tray(cx);
            asked
        });
        cx.executor().advance_clock(PATIENCE / 2);
        cx.run_until_parked();
        assert!(asked.try_recv().is_err(), "it may still come");
        cx.executor().advance_clock(PATIENCE);
        cx.run_until_parked();
        assert_eq!(asked.try_recv(), Ok(Event::Show));
    }

    #[gpui_kit::test]
    fn without_an_icon_it_quits_with_the_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(!goes_on(cx));
            // Nothing is listening, so there mustn't be an icon.
            set_close_to_tray(true, cx);
            assert!(!goes_on(cx));
        });
    }
}
