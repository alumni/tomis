//! Finds and runs the engines' command line tools.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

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
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Runs a command to its end and returns what it printed.
pub async fn output(program: &Path, arguments: &[&str], limit: Duration) -> Result<String> {
    let name = program.file_stem().unwrap_or_default().to_string_lossy();
    let work = command(program).args(arguments).output();
    let output = tokio::time::timeout(limit, work)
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
    async fn a_hanging_tool_is_given_up_on() {
        let limit = Duration::from_millis(50);
        let error = output(Path::new("/bin/sh"), &["-c", "sleep 5"], limit)
            .await
            .expect_err("timeout");
        assert_eq!(error.to_string(), "sh took too long");
    }
}
