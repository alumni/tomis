//! What the app keeps for itself between runs. Unlike the settings, nobody has
//! to know about it, and nothing important is lost without it.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

use jiff::Timestamp;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::settings::write;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub sidebar: SidebarState,
    pub update_check: UpdateCheck,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarState {
    /// How wide it is when it's expanded, in pixels.
    pub width: u16,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self { width: 200 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCheck {
    /// When the last one started, whether or not it worked.
    pub checked_at: Option<Timestamp>,
    /// The latest release that's known. `None` if the last check didn't work,
    /// unless an earlier one had already found an update.
    pub latest_version: Option<Version>,
}

pub struct StateFile {
    /// `None` if the system has no place for it.
    path: Option<PathBuf>,
}

impl StateFile {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }

    /// Starts afresh if the file is missing or broken.
    pub fn load(&self) -> State {
        let text = self.path.as_ref().and_then(|path| fs::read(path).ok());
        text.and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    /// Reads the file again first, because each part of the app only knows its
    /// own part of the state.
    pub fn change(&self, change: impl FnOnce(&mut State)) -> io::Result<()> {
        let path = self.path.as_ref().ok_or(ErrorKind::NotFound)?;
        let mut state = self.load();
        change(&mut state);
        let text = serde_json::to_string_pretty(&state)?;
        write(path, &format!("{text}\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_is_kept_and_a_broken_file_replaced() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("tomis").join("state.json");
        let file = StateFile::new(Some(path.clone()));
        assert_eq!(file.load(), State::default());
        let state = State {
            sidebar: SidebarState { width: 240 },
            update_check: UpdateCheck {
                checked_at: Some("2026-12-31T12:00:00Z".parse().expect("a time")),
                latest_version: Some(Version::new(0, 3, 0)),
            },
        };
        // One part at a time, as the app does.
        file.change(|saved| saved.sidebar = state.sidebar)
            .expect("save");
        file.change(|saved| saved.update_check = state.update_check.clone())
            .expect("save");
        assert_eq!(file.load(), state);
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            r#"{
  "sidebar": {
    "width": 240
  },
  "update_check": {
    "checked_at": "2026-12-31T12:00:00Z",
    "latest_version": "0.3.0"
  }
}
"#
        );
        for text in [
            "",
            "{",
            r#"{ "update_check": { "latest_version": "new" } }"#,
        ] {
            fs::write(&path, text).expect("write");
            assert_eq!(file.load(), State::default(), "{text}");
        }
        file.change(|saved| *saved = state.clone()).expect("save");
        assert_eq!(file.load(), state);
    }

    #[test]
    fn what_is_missing_is_as_usual() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("state.json");
        fs::write(
            &path,
            r#"{ "update_check": { "latest_version": "0.3.0" } }"#,
        )
        .expect("write");
        let state = StateFile::new(Some(path)).load();
        assert_eq!(state.sidebar, SidebarState::default());
        assert_eq!(
            state.update_check.latest_version,
            Some(Version::new(0, 3, 0))
        );
    }
}
