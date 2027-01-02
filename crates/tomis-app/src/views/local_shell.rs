//! A shell on this computer, shown in a terminal.

use std::io::{self, Read as _, Write as _};
use std::path::Path;
use std::sync::mpsc as blocking;
use std::thread;

use futures::channel::{mpsc, oneshot};
use futures::{SinkExt as _, StreamExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, Render, Subscription, Task, Window, div};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tomis_terminal::{GridSize, TerminalEvent, TerminalView};

use super::shell::appearance;

/// The shell is over, whatever ended it.
pub struct Ended;

/// Ends the shell when it's let go of.
struct Child(Box<dyn ChildKiller + Send + Sync>);

impl Drop for Child {
    fn drop(&mut self) {
        // Fails if it has ended by itself.
        let _ = self.0.kill();
    }
}

/// A shell that runs, with nothing to show it yet.
pub struct Session {
    child: Child,
    master: Box<dyn MasterPty + Send>,
    output: mpsc::Receiver<Vec<u8>>,
    input: blocking::Sender<Vec<u8>>,
    exit: oneshot::Receiver<()>,
}

impl Session {
    /// Starts the user's own shell in this folder.
    pub fn start(folder: Option<&Path>) -> io::Result<Self> {
        let mut command = CommandBuilder::new_default_prog();
        if let Some(folder) = folder {
            command.cwd(folder);
        }
        Self::run(command)
    }

    fn run(mut command: CommandBuilder) -> io::Result<Self> {
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let pair = native_pty_system()
            .openpty(pty_size(GridSize::default()))
            .map_err(io::Error::other)?;
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(io::Error::other)?;
        let killer = Child(child.clone_killer());
        // The shell has its own handle. While this one is open, the output
        // doesn't end when the shell does.
        drop(pair.slave);
        let master = pair.master;
        let mut reader = master.try_clone_reader().map_err(io::Error::other)?;
        let mut writer = master.take_writer().map_err(io::Error::other)?;

        // At most this many chunks wait for the UI, so a flood of output slows
        // the program down instead of filling memory.
        let (mut chunks, output) = mpsc::channel::<Vec<u8>>(64);
        spawn_thread("tomis-shell-output", move || {
            let mut buffer = [0; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(count) => {
                        let chunk = buffer[..count].to_vec();
                        if futures::executor::block_on(chunks.send(chunk)).is_err() {
                            return;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        })?;
        // A thread, because a program that doesn't read would hold up the UI.
        let (input, typed) = blocking::channel::<Vec<u8>>();
        spawn_thread("tomis-shell-input", move || {
            for bytes in typed {
                if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
                    return;
                }
            }
        })?;
        let (exited, exit) = oneshot::channel();
        spawn_thread("tomis-shell-exit", move || {
            let _ = child.wait();
            let _ = exited.send(());
        })?;
        Ok(Self {
            child: killer,
            master,
            output,
            input,
            exit,
        })
    }
}

pub struct LocalShell {
    terminal: Entity<TerminalView>,
    has_ended: bool,
    _child: Child,
    _output: Task<()>,
    _exit: Task<()>,
    _requests: Subscription,
}

impl EventEmitter<Ended> for LocalShell {}

impl LocalShell {
    pub fn new(session: Session, cx: &mut Context<Self>) -> Self {
        let Session {
            child,
            master,
            mut output,
            input,
            exit,
        } = session;
        let appearance = appearance(cx);
        let terminal = cx.new(|cx| TerminalView::new(appearance, cx));
        let subscription = cx.subscribe(&terminal, move |_, _, event, _| match event {
            // Fails once the shell has ended, when there's nothing to tell.
            TerminalEvent::Input(bytes) => {
                let _ = input.send(bytes.clone());
            }
            TerminalEvent::Resized(size) => {
                let _ = master.resize(pty_size(*size));
            }
        });
        let view = terminal.downgrade();
        let output = cx.spawn(async move |_, cx| {
            while let Some(bytes) = output.next().await {
                if view.update(cx, |view, cx| view.feed(&bytes, cx)).is_err() {
                    return;
                }
            }
        });
        // Not the end of the output: on Windows that only comes once the
        // terminal is closed.
        let exit = cx.spawn(async move |this, cx| {
            let _ = exit.await;
            this.update(cx, |this, cx| {
                this.has_ended = true;
                cx.emit(Ended);
            })
            .ok();
        });
        Self {
            terminal,
            has_ended: false,
            _child: child,
            _output: output,
            _exit: exit,
            _requests: subscription,
        }
    }

    /// For who wasn't there to hear of it.
    pub fn has_ended(&self) -> bool {
        self.has_ended
    }

    pub fn terminal(&self) -> &Entity<TerminalView> {
        &self.terminal
    }
}

fn pty_size(size: GridSize) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.columns,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn spawn_thread(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let thread = thread::Builder::new().name(name.to_owned());
    thread.spawn(work).map(drop)
}

impl Render for LocalShell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = appearance(cx);
        self.terminal
            .update(cx, |terminal, cx| terminal.set_appearance(appearance, cx));
        div().size_full().child(self.terminal.clone())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use gpui_kit::TestAppContext;

    use super::*;

    fn wait_for(
        cx: &mut TestAppContext,
        what: &str,
        mut is_there: impl FnMut(&mut TestAppContext) -> bool,
    ) {
        for _ in 0..500 {
            cx.run_until_parked();
            if is_there(cx) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("waited too long for {what}");
    }

    #[gpui_kit::test]
    async fn a_shell_starts_in_its_folder_and_ends(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let folder = tempfile::tempdir().expect("temp dir");
        let folder = folder.path().canonicalize().expect("its real path");
        let mut command = CommandBuilder::new("sh");
        command.cwd(&folder);
        let session = Session::run(command).expect("start a shell");
        let shell = cx.new(|cx| LocalShell::new(session, cx));
        let ended = Rc::new(Cell::new(false));
        let has_ended = ended.clone();
        let _subscription =
            cx.update(|cx| cx.subscribe(&shell, move |_, _: &Ended, _| has_ended.set(true)));
        let terminal = shell.read_with(cx, |shell, _| shell.terminal().clone());
        let type_in = |text: &str, cx: &mut TestAppContext| {
            terminal.update(cx, |_, cx| {
                cx.emit(TerminalEvent::Input(text.as_bytes().to_vec()));
            });
        };

        // Not the folder itself, which may not fit on a line.
        type_in("basename \"$PWD\" | tr a-z A-Z\n", cx);
        let name = folder.file_name().expect("a name").to_string_lossy();
        let name = name.to_uppercase();
        wait_for(cx, "the folder's name", |cx| {
            let text = terminal.read_with(cx, |view, _| view.emulator().visible_text());
            text.contains(&name)
        });

        assert!(!ended.get());
        type_in("exit\n", cx);
        wait_for(cx, "the shell to end", |_| ended.get());
    }
}
