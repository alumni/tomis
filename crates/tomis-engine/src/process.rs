//! Finds and runs the engines' command line tools.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures::{Stream, StreamExt as _, stream};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::Command;

use crate::{Error, Result};

/// Where package managers put tools. An app started from the macOS Dock gets a
/// `PATH` without these.
const EXTRA_FOLDERS: &[&str] = if cfg!(target_os = "macos") {
    &["/opt/homebrew/bin", "/usr/local/bin", "/opt/podman/bin"]
} else if cfg!(windows) {
    &[
        r"C:\Program Files\RedHat\Podman",
        r"C:\Program Files\Docker\Docker\resources\bin",
    ]
} else {
    &["/usr/local/bin", "/usr/bin"]
};

pub fn find(program: &str) -> Option<PathBuf> {
    find_in(std::env::var_os("PATH").as_deref(), program)
}

fn find_in(path: Option<&OsStr>, program: &str) -> Option<PathBuf> {
    let file = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    path.into_iter()
        .flat_map(std::env::split_paths)
        .chain(EXTRA_FOLDERS.iter().map(PathBuf::from))
        // An empty or relative entry would run whatever is in the current folder.
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(&file))
        .find(|candidate| candidate.is_file())
}

/// A command that neither opens a console window on Windows nor outlives the
/// work that started it.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).kill_on_drop(true);
    // Tools start others, and look for them in the same places.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders = std::env::split_paths(&path).chain(EXTRA_FOLDERS.iter().map(PathBuf::from));
    if let Ok(path) = std::env::join_paths(folders) {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Runs a command to its end and returns what it printed.
pub async fn output(program: &Path, arguments: &[&str], limit: Duration) -> Result<String> {
    let mut command = command(program);
    command.args(arguments);
    output_of(command, limit).await
}

/// The same for a command that's more than a program and its arguments.
pub async fn output_of(mut command: Command, limit: Duration) -> Result<String> {
    let name = Path::new(command.as_std().get_program())
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| Error::Tool(format!("{name} took too long")))?
        .map_err(|error| Error::Tool(format!("{name} couldn't be started: {error}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(Error::Tool(message.trim().to_owned()))
    }
}

/// Runs a command and yields what it prints, line by line. Ends with an error
/// if it fails. Dropping the stream stops the command.
pub fn lines(command: Command) -> impl Stream<Item = Result<String>> + Send {
    // It can only start on Tokio, so it waits until someone listens there.
    stream::once(async { start(command) }).flatten()
}

fn start(mut command: Command) -> impl Stream<Item = Result<String>> + Send {
    let name = Path::new(command.as_std().get_program())
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            let error = Error::Tool(format!("{name} couldn't be started: {error}"));
            return stream::iter([Err(error)]).left_stream();
        }
    };
    let output = stream::select(
        read_lines(child.stdout.take()),
        read_lines(child.stderr.take()),
    );
    let end = stream::once(async move { child.wait().await }).filter_map(move |status| {
        let problem = match status {
            Ok(status) if status.success() => None,
            Ok(status) => Some(match status.code() {
                Some(code) => format!("{name} failed with code {code}"),
                None => format!("{name} was stopped"),
            }),
            Err(error) => Some(format!("{name} got lost: {error}")),
        };
        futures::future::ready(problem.map(|problem| Err(Error::Tool(problem))))
    });
    output.map(Ok).chain(end).right_stream()
}

fn read_lines(source: Option<impl AsyncRead + Unpin + Send>) -> impl Stream<Item = String> + Send {
    stream::iter(source).flat_map(|source| {
        stream::unfold(BufReader::new(source), |mut source| async move {
            let mut line = Vec::new();
            // Output that can't be read any more is treated like its end.
            let length = source.read_until(b'\n', &mut line).await.unwrap_or(0);
            (length > 0).then(|| (shown(&line), source))
        })
    })
}

/// A line as a terminal would leave it: progress overwrites what was there.
fn shown(line: &[u8]) -> String {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end_matches(['\r', '\n']);
    line.rsplit('\r').next().unwrap_or_default().to_owned()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn tools_are_found_on_the_path_but_not_in_the_current_folder() {
        let folder = tempfile::tempdir().expect("temp dir");
        let tool = folder.path().join("tomis-test-tool");
        std::fs::write(&tool, "").expect("write");
        let path =
            std::env::join_paths([Path::new(""), Path::new("."), folder.path()]).expect("path");
        assert_eq!(find_in(Some(&path), "tomis-test-tool"), Some(tool));
        assert_eq!(find_in(Some(&path), "tomis-missing-tool"), None);
        assert_eq!(find_in(None, "tomis-test-tool"), None);
    }

    #[tokio::test]
    async fn a_failing_tool_reports_its_own_message() {
        let shell = Path::new("/bin/sh");
        let limit = Duration::from_secs(5);
        let output = |script| async move { output(shell, &["-c", script], limit).await };
        assert_eq!(output("echo hello").await.expect("success"), "hello\n");
        let error = output("echo broken >&2; exit 1")
            .await
            .expect_err("failure");
        assert_eq!(error.to_string(), "broken");
    }

    #[tokio::test]
    async fn lines_arrive_from_both_outputs_and_end_with_the_failure() {
        let run = |script: &str| {
            let mut shell = command(Path::new("/bin/sh"));
            shell.args(["-c", script]);
            lines(shell).collect::<Vec<_>>()
        };
        let output = run("echo one; printf '10%%\\r20%%\\n'; echo two >&2; printf three").await;
        let mut output: Vec<_> = output
            .into_iter()
            .map(|line| line.expect("a line"))
            .collect();
        output.sort();
        assert_eq!(output, ["20%", "one", "three", "two"]);
        let output = run("echo oops; exit 3").await;
        assert_eq!(output[0].as_ref().expect("a line"), "oops");
        let error = output[1].as_ref().expect_err("the failure");
        assert_eq!(error.to_string(), "sh failed with code 3");
        assert_eq!(output.len(), 2);
    }

    #[tokio::test]
    async fn a_hanging_tool_is_given_up_on() {
        let limit = Duration::from_millis(50);
        let error = output(Path::new("/bin/sh"), &["-c", "sleep 5"], limit)
            .await
            .expect_err("timeout");
        assert_eq!(error.to_string(), "sh took too long");
    }
}
