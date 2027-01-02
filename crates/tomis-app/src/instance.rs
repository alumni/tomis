//! Keeps the app to one process. Whoever starts it again gets the window that's
//! already open.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{io, thread};

use futures::channel::{mpsc, oneshot};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::runtime::Runtime;
use tokio::time::timeout;

use system::Listener;

/// Builds for development are apart, so that they open next to the installed app.
const NAME: &str = if cfg!(debug_assertions) {
    "tomis-dev"
} else {
    "tomis"
};

/// How long the other process may take to start, quit or show its window. After
/// that it's taken to be stuck.
const PATIENCE: Duration = Duration::from_secs(10);

/// The right to be the one that runs. It lasts until this is dropped.
pub struct Instance {
    // Before the runtime, which it needs.
    listener: Listener,
    runtime: Runtime,
    /// Says who runs. What the listener uses can outlive its process, or be
    /// taken by another user.
    lock: File,
}

/// Another process that was started and waits for an answer. Without one it
/// tries to run itself.
pub struct Request(oneshot::Sender<()>);

impl Request {
    /// Says that the window was shown.
    pub fn answer(self) {
        // Fails if the other one has given up.
        let _ = self.0.send(());
    }
}

/// `None` if the app already runs with this folder. If the window is wanted,
/// that one has shown it.
pub fn claim(folder: &Path, wants_window: bool) -> io::Result<Option<Instance>> {
    claim_within(PATIENCE, folder, wants_window)
}

fn claim_within(
    patience: Duration,
    folder: &Path,
    wants_window: bool,
) -> io::Result<Option<Instance>> {
    fs::create_dir_all(folder)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let started = Instant::now();
    loop {
        if let Some(lock) = lock(folder)? {
            let listener = {
                let _context = runtime.enter();
                Listener::new(folder)?
            };
            return Ok(Some(Instance {
                listener,
                runtime,
                lock,
            }));
        }
        if !wants_window {
            return Ok(None);
        }
        let left = patience.saturating_sub(started.elapsed());
        match runtime.block_on(async { timeout(left, tell(folder)).await }) {
            Ok(Ok(())) => return Ok(None),
            // It's only just starting, or about to be gone.
            Ok(Err(_)) => thread::sleep(Duration::from_millis(50)),
            Err(stuck) => return Err(stuck.into()),
        }
    }
}

/// `None` if another process has it.
fn lock(folder: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join(format!("{NAME}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Asks the process that runs to show its window, and waits until it has.
async fn tell(folder: &Path) -> io::Result<()> {
    system::connect(folder).await?.read_u8().await.map(drop)
}

impl Instance {
    /// Has an item for each time the app is started again. From here on, the
    /// claim lasts as long as the process.
    pub fn requests(self) -> mpsc::UnboundedReceiver<Request> {
        let (sender, receiver) = mpsc::unbounded();
        thread::spawn(move || {
            let Self {
                mut listener,
                runtime,
                lock: _lock,
            } = self;
            loop {
                if runtime.block_on(pass_on(&mut listener, &sender)).is_err() {
                    // Such as too many open files, which may pass.
                    thread::sleep(Duration::from_secs(1));
                }
            }
        });
        receiver
    }
}

async fn pass_on(
    listener: &mut Listener,
    sender: &mpsc::UnboundedSender<Request>,
) -> io::Result<()> {
    let mut connection = listener.next().await?;
    let (answer, answered) = oneshot::channel();
    // Fails if the app is quitting, and then there's no answer either.
    let _ = sender.unbounded_send(Request(answer));
    if answered.await.is_ok() && connection.write_u8(1).await.is_ok() {
        // The other one hangs up once it has read the answer.
        let _ = timeout(Duration::from_secs(1), connection.read_u8()).await;
    }
    Ok(())
}

#[cfg(unix)]
mod system {
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use std::{fs, io};

    use tokio::net::{UnixListener, UnixStream};

    use super::NAME;

    pub struct Listener(UnixListener);

    impl Listener {
        /// Only for who has the lock, because it replaces what's there.
        pub fn new(folder: &Path) -> io::Result<Self> {
            let socket = socket(folder);
            match fs::remove_file(&socket) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            UnixListener::bind(socket).map(Self)
        }

        pub async fn next(&mut self) -> io::Result<UnixStream> {
            Ok(self.0.accept().await?.0)
        }
    }

    pub async fn connect(folder: &Path) -> io::Result<UnixStream> {
        UnixStream::connect(socket(folder)).await
    }

    fn socket(folder: &Path) -> PathBuf {
        folder.join(format!("{NAME}.sock"))
    }
}

#[cfg(windows)]
mod system {
    use std::path::Path;
    use std::{io, mem};

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    use super::NAME;

    pub struct Listener {
        name: String,
        pipe: NamedPipeServer,
    }

    impl Listener {
        pub fn new(folder: &Path) -> io::Result<Self> {
            let name = name(folder);
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&name)?;
            Ok(Self { name, pipe })
        }

        pub async fn next(&mut self) -> io::Result<NamedPipeServer> {
            self.pipe.connect().await?;
            // A pipe is for one connection, so the next one needs its own.
            let next = ServerOptions::new().create(&self.name)?;
            Ok(mem::replace(&mut self.pipe, next))
        }
    }

    pub async fn connect(folder: &Path) -> io::Result<NamedPipeClient> {
        ClientOptions::new().open(name(folder))
    }

    /// All users share the names, so the folder is part of it.
    fn name(folder: &Path) -> String {
        let folder = folder.to_string_lossy().replace('\\', "/");
        format!(r"\\.\pipe\{NAME}:{folder}")
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::thread;
    use std::time::Duration;

    use futures::StreamExt as _;
    use futures::executor::block_on;

    use super::{claim, claim_within};

    #[test]
    fn whoever_comes_later_tells_the_first() {
        let folder = tempfile::tempdir().expect("a folder");
        let first = claim(folder.path(), true)
            .expect("a claim")
            .expect("the first");
        let mut requests = first.requests();
        let window = thread::spawn(move || {
            for _ in 0..3 {
                block_on(requests.next()).expect("a request").answer();
            }
        });
        for _ in 0..3 {
            assert!(claim(folder.path(), true).expect("an answer").is_none());
        }
        window.join().expect("three requests");
    }

    #[test]
    fn whoever_comes_while_the_first_quits_runs_instead() {
        let folder = tempfile::tempdir().expect("a folder");
        let first = claim(folder.path(), true)
            .expect("a claim")
            .expect("the first");
        let quitting = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(first);
        });
        assert!(claim(folder.path(), true).expect("a claim").is_some());
        quitting.join().expect("the first is gone");
    }

    #[test]
    fn whoever_wants_no_window_leaves_the_first_alone() {
        let folder = tempfile::tempdir().expect("a folder");
        let first = claim(folder.path(), false).expect("a claim");
        let mut requests = first.expect("the first").requests();
        assert!(claim(folder.path(), false).expect("no wait").is_none());
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn nobody_waits_forever_for_one_that_is_stuck() {
        let folder = tempfile::tempdir().expect("a folder");
        let first = claim(folder.path(), true)
            .expect("a claim")
            .expect("the first");
        let _unanswered = first.requests();
        let second = claim_within(Duration::from_millis(200), folder.path(), true);
        let error = second.err().expect("no answer");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn folders_are_apart_and_made_if_missing() {
        let folder = tempfile::tempdir().expect("a folder");
        let one = claim(&folder.path().join("one"), true).expect("a claim");
        let other = claim(&folder.path().join("other"), true).expect("a claim");
        assert!(one.is_some() && other.is_some());
    }
}
