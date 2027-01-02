use std::error::Error;
use std::io;
use std::time::Duration;

use gpui_kit::{Context, SharedString, Task};
use jiff::Timestamp;
use semver::Version;
use serde::Deserialize;

use crate::runtime;
use crate::state::{StateFile, UpdateCheck};

/// Leaves out drafts and versions such as 0.3.0-beta.1.
const LATEST_RELEASE: &str = "https://api.github.com/repos/alumni/tomis/releases/latest";
/// The least time between checks that nobody asked for.
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How often to see whether a check is due. Timers can stand still while the
/// computer sleeps, so one for the whole interval could be days late.
const LOOK_AGAIN: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(30);

/// Knows whether there's a newer version of the app.
pub struct Updates {
    file: StateFile,
    record: UpdateCheck,
    address: &'static str,
    /// Why the last check didn't work, if it was in this run.
    problem: Option<SharedString>,
    checking: Option<Task<()>>,
    /// Checks now and then, unless the user doesn't want that.
    schedule: Option<Task<()>>,
}

impl Updates {
    /// Doesn't check anything until it's asked to.
    pub fn new(file: StateFile) -> Self {
        Self::with_address(file, LATEST_RELEASE)
    }

    fn with_address(file: StateFile, address: &'static str) -> Self {
        Self {
            record: file.load().update_check,
            file,
            address,
            problem: None,
            checking: None,
            schedule: None,
        }
    }

    /// Whether to check once a day. A check that's under way still finishes.
    pub fn set_automatic(&mut self, is_automatic: bool, cx: &mut Context<Self>) {
        if is_automatic == self.is_automatic() {
            return;
        }
        self.schedule = is_automatic.then(|| {
            cx.spawn(async move |this, cx| {
                while this.update(cx, Self::check_if_due).is_ok() {
                    cx.background_executor().timer(LOOK_AGAIN).await;
                }
            })
        });
        cx.notify();
    }

    pub fn is_automatic(&self) -> bool {
        self.schedule.is_some()
    }

    /// The latest version, if it's newer than this one.
    pub fn available(&self) -> Option<&Version> {
        let latest = self.record.latest_version.as_ref();
        latest.filter(|latest| **latest > current())
    }

    /// Whether the last check worked and found nothing newer.
    pub fn is_up_to_date(&self) -> bool {
        self.record.latest_version.is_some() && self.available().is_none()
    }

    pub fn is_checking(&self) -> bool {
        self.checking.is_some()
    }

    pub fn checked_at(&self) -> Option<Timestamp> {
        self.record.checked_at
    }

    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    fn check_if_due(&mut self, cx: &mut Context<Self>) {
        // A check that failed is tried again, as there may have been no network
        // yet right after the user has logged in. Only in this run, so that
        // starting the app over and over doesn't ask each time.
        if self.problem.is_some() || is_due(self.checked_at(), Timestamp::now()) {
            self.start(false, cx);
        }
    }

    /// Checks now, however recent the last check was.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.start(true, cx);
    }

    fn save(&self) -> io::Result<()> {
        self.file
            .change(|state| state.update_check = self.record.clone())
    }

    fn start(&mut self, is_asked_for: bool, cx: &mut Context<Self>) {
        if self.is_checking() {
            return;
        }
        // Written down first, so that quitting halfway doesn't lead to another
        // check at the next start.
        self.record.checked_at = Some(Timestamp::now());
        // An update that was found is still there, whatever happens now.
        self.record
            .latest_version
            .take_if(|latest| *latest <= current());
        self.problem = None;
        // Without a record every start would check again.
        if self.save().is_err() && !is_asked_for {
            return;
        }
        let latest = runtime::spawn(cx, latest_version(self.address));
        self.checking = Some(cx.spawn(async move |this, cx| {
            let latest = latest.await;
            let _ = this.update(cx, |this, cx| {
                match latest {
                    Ok(latest) => {
                        this.record.latest_version = Some(latest);
                        // At worst the version is unknown at the next start.
                        let _ = this.save();
                    }
                    Err(problem) => {
                        this.problem = Some(problem.into());
                    }
                }
                this.checking = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn current() -> Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .expect("Cargo only takes valid versions")
}

fn is_due(last: Option<Timestamp>, now: Timestamp) -> bool {
    // A time in the future comes from a clock that was wrong.
    last.is_none_or(|last| last > now || now.duration_since(last).unsigned_abs() >= INTERVAL)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

async fn latest_version(address: &str) -> Result<Version, String> {
    let release = latest_release(address)
        .await
        .map_err(|error| cause(&error.without_url()))?;
    let version = release.tag_name.trim_start_matches('v');
    version
        .parse()
        .map_err(|_| format!("{} isn't a version", release.tag_name))
}

async fn latest_release(address: &str) -> reqwest::Result<Release> {
    let client = reqwest::Client::builder()
        // GitHub refuses requests without one.
        .user_agent(crate::APP_NAME)
        .timeout(TIMEOUT)
        .build()?;
    let response = client.get(address).send().await?;
    response.error_for_status()?.json().await
}

/// The error itself only says that a request failed.
fn cause(error: &reqwest::Error) -> String {
    let mut cause: &dyn Error = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui_kit::{AppContext as _, Entity, TestAppContext};

    use super::*;

    /// Gives everyone the same answer, and counts them.
    fn serve(status: &'static str, body: &'static str) -> (&'static str, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
        let address = format!("http://{}/", listener.local_addr().expect("an address"));
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.expect("accept");
                count.fetch_add(1, Ordering::SeqCst);
                let _ = stream.read(&mut [0; 4096]);
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                );
            }
        });
        (address.leak(), requests)
    }

    fn file(folder: &Path) -> StateFile {
        StateFile::new(Some(folder.join("state.json")))
    }

    fn remember(folder: &Path, checked_at: Timestamp, latest_version: Version) {
        let check = UpdateCheck {
            checked_at: Some(checked_at),
            latest_version: Some(latest_version),
        };
        file(folder)
            .change(|state| state.update_check = check)
            .expect("save");
    }

    fn start(folder: &Path, address: &'static str, cx: &mut TestAppContext) -> Entity<Updates> {
        let updates = start_quietly(file(folder), address, cx);
        set_automatic(&updates, true, cx);
        updates
    }

    /// Without the checks that nobody asked for.
    fn start_quietly(
        file: StateFile,
        address: &'static str,
        cx: &mut TestAppContext,
    ) -> Entity<Updates> {
        cx.executor().allow_parking();
        cx.update(|cx| runtime::init(cx).expect("runtime"));
        let updates = cx.new(|_| Updates::with_address(file, address));
        cx.run_until_parked();
        updates
    }

    fn set_automatic(updates: &Entity<Updates>, is_automatic: bool, cx: &mut TestAppContext) {
        updates.update(cx, |updates, cx| updates.set_automatic(is_automatic, cx));
        cx.run_until_parked();
    }

    fn finish(updates: &Entity<Updates>, cx: &mut TestAppContext) {
        for _ in 0..1000 {
            cx.run_until_parked();
            if !updates.read_with(cx, |updates, _| updates.is_checking()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the check never ended");
    }

    #[test]
    fn a_check_is_due_after_a_day() {
        let now: Timestamp = "2026-12-31T12:00:00Z".parse().expect("a time");
        let due = |last: &str| is_due(Some(last.parse().expect("a time")), now);
        assert!(is_due(None, now));
        assert!(!due("2026-12-31T12:00:00Z"));
        assert!(!due("2026-12-30T12:00:01Z"));
        assert!(due("2026-12-30T12:00:00Z"));
        assert!(due("2027-01-01T12:00:00Z"));
    }

    #[gpui_kit::test]
    fn an_update_is_found_and_remembered(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("temp dir");
        let (address, requests) = serve("200 OK", r#"{"tag_name": "v999.0.0", "id": 1}"#);
        let updates = start(folder.path(), address, cx);
        finish(&updates, cx);
        let newer = Version::new(999, 0, 0);
        updates.read_with(cx, |updates, _| {
            assert_eq!(updates.available(), Some(&newer));
            assert_eq!(updates.problem(), None);
        });
        let saved = file(folder.path()).load().update_check;
        assert_eq!(saved.latest_version, Some(newer));
        assert!(saved.checked_at.is_some());
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[gpui_kit::test]
    fn a_check_keeps_the_rest_of_the_state(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("temp dir");
        remember(folder.path(), Timestamp::now(), Version::new(0, 0, 1));
        let (address, _) = serve("200 OK", r#"{"tag_name": "v999.0.0"}"#);
        let updates = start(folder.path(), address, cx);
        // Something else changes after the start.
        file(folder.path())
            .change(|state| state.sidebar.width = 321)
            .expect("save");
        updates.update(cx, |updates, cx| updates.check(cx));
        finish(&updates, cx);
        let saved = file(folder.path()).load();
        assert_eq!(saved.sidebar.width, 321);
        assert_eq!(
            saved.update_check.latest_version,
            Some(Version::new(999, 0, 0))
        );
    }

    #[gpui_kit::test]
    fn only_the_user_can_check_again_within_a_day(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("temp dir");
        remember(folder.path(), Timestamp::now(), Version::new(999, 0, 0));
        let (address, requests) = serve("200 OK", r#"{"tag_name": "v0.0.1"}"#);
        let updates = start(folder.path(), address, cx);
        updates.read_with(cx, |updates, _| {
            assert!(!updates.is_checking());
            assert!(updates.available().is_some());
        });
        assert_eq!(requests.load(Ordering::SeqCst), 0);

        updates.update(cx, |updates, cx| updates.check(cx));
        finish(&updates, cx);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert!(updates.read_with(cx, |updates, _| updates.is_up_to_date()));
    }

    #[gpui_kit::test]
    fn a_failed_check_counts_but_keeps_a_known_update(cx: &mut TestAppContext) {
        let (address, _) = serve("403 Forbidden", "");
        for (known, is_kept) in [
            (Version::new(999, 0, 0), true),
            (Version::new(0, 0, 1), false),
        ] {
            let folder = tempfile::tempdir().expect("temp dir");
            remember(folder.path(), Timestamp::UNIX_EPOCH, known);
            let updates = start(folder.path(), address, cx);
            finish(&updates, cx);
            updates.read_with(cx, |updates, _| {
                assert!(updates.problem().is_some_and(|text| text.contains("403")));
                assert_eq!(updates.available().is_some(), is_kept);
                assert!(!updates.is_up_to_date());
            });
            let saved = file(folder.path()).load().update_check;
            assert!(!is_due(saved.checked_at, Timestamp::now()));
            assert_eq!(saved.latest_version.is_some(), is_kept);
        }
    }

    #[gpui_kit::test]
    fn a_failed_check_is_tried_again_in_the_same_run(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("temp dir");
        let (address, requests) = serve("403 Forbidden", "");
        let updates = start(folder.path(), address, cx);
        finish(&updates, cx);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        cx.executor().advance_clock(LOOK_AGAIN);
        finish(&updates, cx);
        assert_eq!(requests.load(Ordering::SeqCst), 2);
    }

    #[gpui_kit::test]
    fn only_the_user_can_check_when_its_turned_off(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("temp dir");
        remember(
            folder.path(),
            Timestamp::UNIX_EPOCH,
            Version::new(999, 0, 0),
        );
        let (address, requests) = serve("200 OK", r#"{"tag_name": "v999.0.1"}"#);
        let updates = start_quietly(file(folder.path()), address, cx);
        // The check is due, but it's turned off before it can start.
        updates.update(cx, |updates, cx| {
            updates.set_automatic(true, cx);
            updates.set_automatic(false, cx);
        });
        cx.executor().advance_clock(LOOK_AGAIN * 2);
        cx.run_until_parked();
        updates.read_with(cx, |updates, _| {
            assert!(!updates.is_checking());
            assert_eq!(updates.available(), Some(&Version::new(999, 0, 0)));
        });
        assert_eq!(requests.load(Ordering::SeqCst), 0);

        updates.update(cx, |updates, cx| updates.check(cx));
        finish(&updates, cx);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        updates.read_with(cx, |updates, _| {
            assert_eq!(updates.available(), Some(&Version::new(999, 0, 1)));
        });
    }

    #[gpui_kit::test]
    fn turning_it_on_checks_if_its_due(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("temp dir");
        let (address, requests) = serve("200 OK", r#"{"tag_name": "v0.0.1"}"#);
        let updates = start_quietly(file(folder.path()), address, cx);
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        // It isn't due any more after the first time.
        for is_automatic in [true, true, false, true] {
            set_automatic(&updates, is_automatic, cx);
            finish(&updates, cx);
            assert_eq!(requests.load(Ordering::SeqCst), 1);
        }
    }

    #[gpui_kit::test]
    fn without_a_record_only_the_user_can_check(cx: &mut TestAppContext) {
        let (address, requests) = serve("200 OK", r#"{"tag_name": "v0.0.1"}"#);
        let updates = start_quietly(StateFile::new(None), address, cx);
        set_automatic(&updates, true, cx);
        assert!(!updates.read_with(cx, |updates, _| updates.is_checking()));
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        updates.update(cx, |updates, cx| updates.check(cx));
        finish(&updates, cx);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }
}
