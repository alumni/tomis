//! What the app keeps for itself between runs. Unlike the settings, nobody has
//! to know about it, and nothing is lost without it.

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
    pub update_check: UpdateCheck,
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

    pub fn save(&self, state: &State) -> io::Result<()> {
        let path = self.path.as_ref().ok_or(ErrorKind::NotFound)?;
        let text = serde_json::to_string_pretty(state)?;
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
            update_check: UpdateCheck {
                checked_at: Some("2026-12-31T12:00:00Z".parse().expect("a time")),
                latest_version: Some(Version::new(0, 3, 0)),
            },
        };
        file.save(&state).expect("save");
        assert_eq!(file.load(), state);
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            r#"{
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
        file.save(&state).expect("save");
        assert_eq!(file.load(), state);
    }
}
