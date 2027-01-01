//! What the app keeps for itself between runs. Unlike the settings, nobody has
//! to know about it, and nothing important is lost without it.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

use jiff::Timestamp;
use schemars::JsonSchema;
use semver::Version;
use serde::de::IntoDeserializer as _;
use serde::de::value::Error as ValueError;
use serde::{Deserialize, Deserializer, Serialize};
use tomis_engine::compose::{Project, Source};

use crate::schema;
use crate::settings::write;

/// What Tomis keeps for itself between runs. It writes this file anew whenever
/// something changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(title = "Tomis state")]
pub struct State {
    pub panel: PanelState,
    pub sidebar: SidebarState,
    pub containers: ContainersState,
    pub images: ImagesState,
    pub update_check: UpdateCheck,
    /// The Compose projects that were used, with all engines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    projects: Vec<KnownProject>,
}

/// A Compose project that stays listed when it has no containers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
struct KnownProject {
    /// The address of the engine it was used with.
    engine: String,
    name: String,
    #[serde(flatten)]
    source: Source,
}

impl State {
    pub fn projects_of(&self, engine: &str) -> Vec<Project> {
        let projects = self.projects.iter();
        let projects = projects.filter(|project| project.engine == engine);
        let projects = projects.map(|project| Project {
            name: project.name.clone(),
            source: Some(project.source.clone()),
            containers: Vec::new(),
        });
        projects.collect()
    }

    pub fn set_projects_of(&mut self, engine: &str, projects: &[Project]) {
        self.projects.retain(|project| project.engine != engine);
        self.projects.extend(projects.iter().filter_map(|project| {
            let source = project.source.as_ref()?;
            // One that can't be written would keep the rest from being saved.
            let paths = [&source.folder].into_iter().chain(&source.files);
            let mut paths = paths.chain(&source.env_files);
            let is_text = paths.all(|path| path.to_str().is_some());
            is_text.then(|| KnownProject {
                engine: engine.to_owned(),
                name: project.name.clone(),
                source: source.clone(),
            })
        }));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PanelState {
    /// How high the panel with the terminals is, in pixels.
    pub height: u16,
}

impl Default for PanelState {
    fn default() -> Self {
        Self { height: 260 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SidebarState {
    /// How wide the sidebar is when it's expanded, in pixels. That's its icons
    /// and the list.
    pub width: u16,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self { width: 300 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ContainersState {
    /// Whether the containers of a Compose project or a pod are listed under it.
    pub is_grouped: bool,
}

impl Default for ContainersState {
    fn default() -> Self {
        Self { is_grouped: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ImagesState {
    /// What the images are listed under, if anything.
    #[serde(deserialize_with = "known_grouping")]
    pub grouping: Option<ImageGrouping>,
}

/// A newer version may have kept one that this doesn't know, which is no reason
/// to start afresh with everything else.
fn known_grouping<'de, D: Deserializer<'de>>(value: D) -> Result<Option<ImageGrouping>, D::Error> {
    let Some(name) = Option::<String>::deserialize(value)? else {
        return Ok(None);
    };
    let known: Result<_, ValueError> = ImageGrouping::deserialize(name.into_deserializer());
    Ok(known.map_or(ImagesState::default().grouping, Some))
}

impl Default for ImagesState {
    fn default() -> Self {
        Self {
            grouping: Some(ImageGrouping::Repository),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageGrouping {
    /// Such as `docker.io/library/alpine`, with its tags below.
    Repository,
    /// Such as `docker.io`, with its images below.
    Registry,
    /// The registry, with its repositories below, and their tags below those.
    RegistryAndRepository,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct UpdateCheck {
    /// When the last check started, whether or not it worked.
    #[schemars(with = "Option<String>", extend("format" = "date-time"))]
    pub checked_at: Option<Timestamp>,
    /// The latest release that's known. Missing if the last check didn't work,
    /// unless an earlier one had already found an update.
    pub latest_version: Option<Version>,
}

/// What's in the file.
#[derive(Serialize)]
struct Contents<'a> {
    #[serde(rename = "$schema")]
    schema: &'static str,
    #[serde(flatten)]
    state: &'a State,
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
        let text = serde_json::to_string_pretty(&Contents {
            schema: schema::STATE,
            state: &state,
        })?;
        write(path, &format!("{text}\n"))
    }
}

#[cfg(test)]
mod tests {
    use tomis_engine::compose::ToolKind;

    use super::*;

    #[test]
    fn state_is_kept_and_a_broken_file_replaced() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("tomis").join("state.json");
        let file = StateFile::new(Some(path.clone()));
        assert_eq!(file.load(), State::default());
        let state = State {
            panel: PanelState { height: 300 },
            sidebar: SidebarState { width: 240 },
            containers: ContainersState { is_grouped: false },
            images: ImagesState {
                grouping: Some(ImageGrouping::Registry),
            },
            update_check: UpdateCheck {
                checked_at: Some("2026-12-31T12:00:00Z".parse().expect("a time")),
                latest_version: Some(Version::new(0, 3, 0)),
            },
            projects: Vec::new(),
        };
        // One part at a time, as the app does.
        file.change(|saved| saved.sidebar = state.sidebar)
            .expect("save");
        file.change(|saved| saved.panel = state.panel)
            .expect("save");
        file.change(|saved| saved.containers = state.containers)
            .expect("save");
        file.change(|saved| saved.images = state.images)
            .expect("save");
        file.change(|saved| saved.update_check = state.update_check.clone())
            .expect("save");
        assert_eq!(file.load(), state);
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            r#"{
  "$schema": "SCHEMA",
  "panel": {
    "height": 300
  },
  "sidebar": {
    "width": 240
  },
  "containers": {
    "is_grouped": false
  },
  "images": {
    "grouping": "registry"
  },
  "update_check": {
    "checked_at": "2026-12-31T12:00:00Z",
    "latest_version": "0.3.0"
  }
}
"#
            .replace("SCHEMA", schema::STATE)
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
    fn projects_are_kept_for_each_engine() {
        let folder = tempfile::tempdir().expect("temp dir");
        let file = StateFile::new(Some(folder.path().join("state.json")));
        let project = |name: &str, started_with| Project {
            name: name.to_owned(),
            source: Some(Source {
                folder: "/srv/shop".into(),
                files: vec!["/srv/shop/compose.yaml".into()],
                env_files: vec!["/srv/shop/.env".into()],
                started_with,
            }),
            containers: Vec::new(),
        };
        let here = [
            project("shop", Some(ToolKind::PodmanCompose)),
            project("blog", None),
        ];
        let there = [project("shop", Some(ToolKind::DockerCompose))];
        let save = |engine: &str, projects: &[Project]| {
            file.change(|state| state.set_projects_of(engine, projects))
                .expect("save");
        };
        save("unix:///here", &here);
        save("unix:///there", &there);
        assert_eq!(file.load().projects_of("unix:///here"), here);
        assert_eq!(file.load().projects_of("unix:///there"), there);
        assert!(file.load().projects_of("unix:///elsewhere").is_empty());
        save("unix:///here", &here[1..]);
        assert_eq!(file.load().projects_of("unix:///here"), here[1..]);
        assert_eq!(file.load().projects_of("unix:///there"), there);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_path_that_is_not_text_does_not_keep_the_rest_from_being_saved() {
        use std::os::unix::ffi::OsStringExt as _;

        let odd = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff]));
        let project = |folder: PathBuf| Project {
            name: "shop".to_owned(),
            source: Some(Source {
                files: vec![folder.join("compose.yaml")],
                folder,
                env_files: Vec::new(),
                started_with: None,
            }),
            containers: Vec::new(),
        };
        let mut state = State::default();
        state.set_projects_of("engine", &[project(odd), project("/srv".into())]);
        assert_eq!(state.projects_of("engine"), [project("/srv".into())]);
        assert!(serde_json::to_string(&state).is_ok());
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
        assert_eq!(state.panel, PanelState::default());
        assert_eq!(
            state.update_check.latest_version,
            Some(Version::new(0, 3, 0))
        );
    }

    #[test]
    fn an_unknown_grouping_leaves_the_rest_of_the_state() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("state.json");
        let text = r#"{"panel": {"height": 300}, "images": {"grouping": "size"}}"#;
        fs::write(&path, text).expect("write");
        let state = StateFile::new(Some(path.clone())).load();
        assert_eq!(state.panel.height, 300);
        assert_eq!(state.images, ImagesState::default());
        fs::write(&path, r#"{"images": {"grouping": null}}"#).expect("write");
        assert_eq!(StateFile::new(Some(path)).load().images.grouping, None);
    }
}
