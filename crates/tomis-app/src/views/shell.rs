//! A shell inside a container, shown in a terminal.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Render, Subscription, Task, Window, div};
use tokio::io::AsyncWriteExt as _;
use tomis_engine::{Engine, Error};
use tomis_terminal::{Appearance, GridSize, Palette, TerminalEvent, TerminalView};

use crate::runtime;

enum Request {
    Input(Vec<u8>),
    Resize(GridSize),
}

pub struct Shell {
    terminal: Entity<TerminalView>,
    ended: bool,
    _session: Task<()>,
    _requests: Subscription,
}

impl Shell {
    pub fn new(engine: Engine, container: String, cx: &mut Context<Self>) -> Self {
        let appearance = appearance(cx);
        let terminal = cx.new(|cx| TerminalView::new(appearance, cx));
        // Unbounded, because it only carries what the user types.
        let (requests, received) = mpsc::unbounded();
        let subscription = cx.subscribe(&terminal, move |_, _, event, _| {
            let request = match event {
                TerminalEvent::Input(bytes) => Request::Input(bytes.clone()),
                TerminalEvent::Resized(size) => Request::Resize(*size),
            };
            // Fails once the shell has ended, when there's nothing to tell.
            let _ = requests.unbounded_send(request);
        });

        let view = terminal.downgrade();
        let session = cx.spawn(async move |this, cx| {
            let result = run(engine, container, received, &view, cx).await;
            let message = match result {
                Ok(()) => "\r\n\x1b[2mThe shell has ended.\x1b[0m\r\n".to_owned(),
                Err(error) => format!("\r\n\x1b[31m{error}\x1b[0m\r\n"),
            };
            view.update(cx, |view, cx| view.feed(message.as_bytes(), cx))
                .ok();
            this.update(cx, |this, cx| {
                this.ended = true;
                cx.notify();
            })
            .ok();
        });
        Self {
            terminal,
            ended: false,
            _session: session,
            _requests: subscription,
        }
    }

    pub fn terminal(&self) -> &Entity<TerminalView> {
        &self.terminal
    }

    pub fn has_ended(&self) -> bool {
        self.ended
    }
}

/// Connects the terminal to a shell until the shell ends.
async fn run(
    engine: Engine,
    container: String,
    mut requests: mpsc::UnboundedReceiver<Request>,
    view: &gpui_kit::WeakEntity<TerminalView>,
    cx: &mut gpui_kit::AsyncApp,
) -> tomis_engine::Result<()> {
    let session = cx
        .update(|cx| runtime::spawn(cx, async move { engine.shell(&container).await }))
        .await?;
    let mut input = session.input;
    let control = session.control.clone();
    let typed = Arc::new(AtomicBool::new(false));
    let has_typed = typed.clone();
    let _writer = cx.update(|cx| {
        runtime::spawn(cx, async move {
            while let Some(request) = requests.next().await {
                match request {
                    Request::Input(bytes) => {
                        typed.store(true, Ordering::Relaxed);
                        if input.write_all(&bytes).await.is_err() || input.flush().await.is_err() {
                            return;
                        }
                    }
                    // Fails when the shell has just ended; the output says so.
                    Request::Resize(size) => {
                        let _ = session.control.resize(size.columns, size.rows).await;
                    }
                }
            }
        })
    });
    let mut output = cx.update(|cx| runtime::stream(cx, 64, session.output));
    while let Some(bytes) = output.next().await {
        let bytes = bytes?;
        if view.update(cx, |view, cx| view.feed(&bytes, cx)).is_err() {
            return Ok(());
        }
    }
    // The code for a program that isn't there. A shell also ends with it after
    // a mistyped command, but not before anything was typed.
    let code = cx
        .update(|cx| runtime::spawn(cx, async move { control.exit_code().await }))
        .await;
    if matches!(code, Ok(Some(126 | 127))) && !has_typed.load(Ordering::Relaxed) {
        return Err(Error::NoShell);
    }
    Ok(())
}

pub(super) fn appearance(cx: &App) -> Appearance {
    let theme = cx.theme();
    let palette = if theme.is_dark() {
        Palette::dark(theme.foreground, theme.background)
    } else {
        Palette::light(theme.foreground, theme.background)
    };
    Appearance {
        palette,
        font_family: theme.mono_font_family.clone(),
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = appearance(cx);
        self.terminal
            .update(cx, |terminal, cx| terminal.set_appearance(appearance, cx));
        div().size_full().child(self.terminal.clone())
    }
}
