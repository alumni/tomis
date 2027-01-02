//! What the app remembers, in a file that people can edit as well.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::schema;
use crate::state::StateFile;

/// JSON with comments and trailing commas, and nothing else that editors would
/// complain about.
const FORMAT: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

// The comments of all these types are also what editors show about the file.

/// The settings of Tomis. Anything that isn't mentioned is as usual.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
// VS Code knows these two.
#[schemars(title = "Tomis settings", extend("allowComments" = true, "allowTrailingCommas" = true))]
pub struct Settings {
    /// Whether to look for a newer version once a day. The button in the
    /// settings does it at any time.
    pub check_for_updates: bool,
    pub fonts: FontSettings,
    pub sidebar: SidebarSettings,
    /// Whether the app is light or dark.
    pub theme_mode: ThemeModeChoice,
    pub tray: TraySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            fonts: FontSettings::default(),
            sidebar: SidebarSettings::default(),
            theme_mode: ThemeModeChoice::default(),
            tray: TraySettings::default(),
        }
    }
}

/// Names of font families. Without one, the usual font is used.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct FontSettings {
    /// For everything that the other one isn't for.
    pub application: Option<String>,
    /// For logs, commands, files and the terminal.
    pub monospace: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SidebarSettings {
    /// Whether the sidebar shows only its icons, without the list next to them.
    pub collapsed: bool,
    /// How big the icons in the sidebar are.
    pub icon_size: IconSize,
}

impl Default for SidebarSettings {
    fn default() -> Self {
        Self {
            collapsed: false,
            icon_size: IconSize::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IconSize {
    Small,
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThemeModeChoice {
    Light,
    Dark,
    /// Whichever the system uses at the time.
    #[default]
    System,
}

/// The icon next to the system's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TraySettings {
    /// Whether there's an icon.
    pub show_icon: bool,
    /// Whether Tomis keeps running when its window is closed. It needs the
    /// icon for that, and a desktop that shows it.
    pub keep_running: bool,
}

impl Default for TraySettings {
    fn default() -> Self {
        Self {
            show_icon: true,
            keep_running: true,
        }
    }
}

/// Where the settings are. Problems with it are described for the user.
#[derive(Clone)]
pub struct SettingsFile {
    /// `None` if the system has no place for it.
    path: Option<PathBuf>,
}

impl SettingsFile {
    /// Where the system keeps the settings of its apps.
    pub fn usual() -> Self {
        let folder = if cfg!(any(windows, target_os = "macos")) {
            crate::APP_NAME
        } else {
            crate::APP_ID
        };
        Self {
            path: dirs::config_dir().map(|config| config.join(folder).join("settings.json")),
        }
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    /// What the app keeps for itself is next to the settings.
    pub(crate) fn state_file(&self) -> StateFile {
        let path = self.path.as_ref();
        StateFile::new(path.map(|path| path.with_file_name("state.json")))
    }

    /// The usual settings if there's no file.
    pub(crate) fn load(&self) -> Result<Settings, String> {
        let Some(path) = &self.path else {
            return Ok(Settings::default());
        };
        let text = read(path).map_err(|error| describe(path, error))?;
        // There's no value at all in a file that's empty.
        jsonc_parser::parse_to_serde_value::<Option<Settings>>(&text, &FORMAT)
            .map(Option::unwrap_or_default)
            .map_err(|error| describe(path, error))
    }

    /// Changes only what's different, so that comments and settings of other
    /// versions stay. A file that isn't JSON is left alone.
    pub(crate) fn save(&self, settings: &Settings) -> Result<(), String> {
        self.merge_into_file(|_| values(settings))
    }

    /// Leaves what the file says about the tray as it is, unless that's what
    /// can't be read.
    pub(crate) fn save_without_tray(&self, settings: &Settings) -> Result<(), String> {
        self.merge_into_file(|file| {
            let tray = file.get("tray").and_then(|tray| tray.to_serde_value());
            let is_readable = tray.is_none_or(|tray| TraySettings::deserialize(tray).is_ok());
            let mut values = values(&Settings {
                tray: TraySettings::default(),
                ..settings.clone()
            });
            if is_readable {
                values.remove("tray");
            }
            values
        })
    }

    fn merge_into_file(
        &self,
        values: impl FnOnce(&CstObject) -> Map<String, Value>,
    ) -> Result<(), String> {
        let path = self
            .path
            .as_ref()
            .ok_or("There's no folder for settings on this system.")?;
        let before = read(path).map_err(|error| describe(path, error))?;
        let document =
            CstRootNode::parse(&before, &FORMAT).map_err(|error| describe(path, error))?;
        let object = document.object_value_or_set();
        link_schema(&object);
        let values = values(&object);
        merge(&object, values);
        let after = document.to_string();
        if after == before {
            return Ok(());
        }
        write(path, &after).map_err(|error| describe(path, error))
    }
}

fn values(settings: &Settings) -> Map<String, Value> {
    let Ok(Value::Object(values)) = serde_json::to_value(settings) else {
        unreachable!("settings can be written as JSON");
    };
    values
}

fn describe(path: &Path, problem: impl std::fmt::Display) -> String {
    format!("{}: {problem}", path.display())
}

fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

/// Never leaves half a file behind.
pub(crate) fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // It may be a link to a file that's kept with others.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let new = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::write(&new, text).and_then(|()| fs::rename(&new, &path));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

/// Tells editors what can be in the file. A link to anything else is the
/// user's own.
fn link_schema(settings: &CstObject) {
    const NAME: &str = "$schema";
    let Some(link) = settings.get(NAME) else {
        settings.insert(0, NAME, CstInputValue::String(schema::SETTINGS.into()));
        return;
    };
    let address = link.to_serde_value();
    let address = address.as_ref().and_then(Value::as_str);
    if address
        .is_some_and(|address| address != schema::SETTINGS && schema::is_for_settings(address))
    {
        link.set_value(CstInputValue::String(schema::SETTINGS.into()));
    }
}

fn merge(old: &CstObject, new: Map<String, Value>) {
    for (name, new) in new {
        match (old.get(&name), new) {
            (_, Value::Object(new)) => merge(&old.object_value_or_set(&name), new),
            (Some(old), new) if old.to_serde_value().as_ref() == Some(&new) => {}
            (Some(old), new) => old.set_value(input(new)),
            (None, new) => {
                old.append(&name, input(new));
            }
        }
    }
}

fn input(value: Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(value),
        Value::Number(value) => CstInputValue::Number(value.to_string()),
        Value::String(value) => CstInputValue::String(value),
        Value::Array(values) => CstInputValue::Array(values.into_iter().map(input).collect()),
        Value::Object(values) => {
            let values = values.into_iter();
            CstInputValue::Object(values.map(|(name, value)| (name, input(value))).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed() -> Settings {
        Settings {
            check_for_updates: false,
            fonts: FontSettings {
                application: Some("Lato".into()),
                monospace: None,
            },
            sidebar: SidebarSettings {
                collapsed: true,
                icon_size: IconSize::Small,
            },
            theme_mode: ThemeModeChoice::Dark,
            tray: TraySettings {
                show_icon: true,
                keep_running: false,
            },
        }
    }

    fn file(text: &str) -> (tempfile::TempDir, PathBuf, SettingsFile) {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("settings.json");
        fs::write(&path, text).expect("write");
        let file = SettingsFile::at(&path);
        (folder, path, file)
    }

    #[test]
    fn a_missing_file_is_made_with_its_folder() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("tomis").join("settings.json");
        let file = SettingsFile::at(&path);
        assert_eq!(file.load(), Ok(Settings::default()));
        assert!(!path.exists());

        file.save(&changed()).expect("save");
        assert_eq!(file.load(), Ok(changed()));
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            r#"{
  "$schema": "SCHEMA",
  "check_for_updates": false,
  "fonts": {
    "application": "Lato",
    "monospace": null
  },
  "sidebar": {
    "collapsed": true,
    "icon_size": "small"
  },
  "theme_mode": "dark",
  "tray": {
    "show_icon": true,
    "keep_running": false
  }
}
"#
            .replace("SCHEMA", schema::SETTINGS)
        );
        let files = fs::read_dir(folder.path().join("tomis")).expect("list");
        assert_eq!(files.count(), 1, "nothing else may stay behind");
    }

    #[test]
    fn what_is_missing_is_as_usual() {
        let (_folder, _, file) = file(r#"{ "sidebar": { "collapsed": true } }"#);
        let settings = file.load().expect("load");
        assert!(settings.sidebar.collapsed);
        assert_eq!(settings.sidebar.icon_size, IconSize::Normal);
        assert!(settings.check_for_updates);
    }

    #[test]
    fn saving_keeps_what_others_wrote() {
        let text = r#"// Mine
{
    "later": 1, /* not yet */
    "sidebar": {
        // Tiny
        "icon_size": "normal", // for now
        "other": [1, 2,], // last
    },
}
"#;
        let (_folder, path, file) = file(text);
        assert_eq!(file.load(), Ok(Settings::default()));
        file.save(&changed()).expect("save");
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            r#"// Mine
{
    "$schema": "SCHEMA",
    "later": 1, /* not yet */
    "sidebar": {
        // Tiny
        "icon_size": "small", // for now
        "other": [1, 2,], // last
        "collapsed": true,
    },
    "check_for_updates": false,
    "fonts": {
        "application": "Lato",
        "monospace": null,
    },
    "theme_mode": "dark",
    "tray": {
        "show_icon": true,
        "keep_running": false,
    },
}
"#
            .replace("SCHEMA", schema::SETTINGS)
        );
        assert_eq!(file.load(), Ok(changed()));
    }

    #[test]
    fn the_schema_is_that_of_this_version_unless_the_user_chose_one() {
        let old = schema::SETTINGS.replace(env!("CARGO_PKG_VERSION"), "0.0.1");
        for (before, after) in [
            (old.as_str(), schema::SETTINGS),
            (schema::SETTINGS, schema::SETTINGS),
            ("./mine.json", "./mine.json"),
        ] {
            let text = |link| {
                format!(
                    "{{\n  // Mine\n  \"theme_mode\": \"dark\",\n  \"$schema\": \"{link}\" // here\n}}\n"
                )
            };
            let (_folder, path, file) = file(&text(before));
            let settings = file.load().expect("load");
            file.save(&settings).expect("save");
            let saved = fs::read_to_string(&path).expect("read");
            let start = text(after);
            let start = start.split(" // here").next().expect("a start");
            assert!(saved.starts_with(start), "{saved}");
            assert_eq!(saved.matches("$schema").count(), 1, "{saved}");
        }
    }

    #[test]
    fn the_schema_comes_before_comments_about_settings() {
        let (_folder, path, file) = file("{\n  // Mine\n  \"theme_mode\": \"dark\"\n}\n");
        file.save(&changed()).expect("save");
        let saved = fs::read_to_string(&path).expect("read");
        let start = format!(
            "{{\n  \"$schema\": \"{}\",\n  // Mine\n  \"theme_mode\": \"dark\",\n",
            schema::SETTINGS
        );
        assert!(saved.starts_with(&start), "{saved}");
    }

    #[test]
    fn a_broken_file_is_left_alone() {
        for text in [
            r#"{ "sidebar": { "collapsed": true }"#,
            "{ sidebar: {} }",
            "{ 'sidebar': {} }",
        ] {
            let (_folder, path, file) = file(text);
            assert!(file.load().is_err(), "{text}");
            assert!(file.save(&changed()).is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).expect("read"), text);
        }
    }

    #[test]
    fn a_file_without_settings_is_as_usual() {
        for text in ["", "\n", "// Nothing yet\n", "{}", "\u{feff}{}"] {
            let (_folder, path, file) = file(text);
            assert_eq!(file.load(), Ok(Settings::default()), "{text:?}");
            file.save(&changed()).expect("save");
            let saved = fs::read_to_string(&path).expect("read");
            assert!(
                saved.contains(text.trim_matches(['{', '}', '\n'])),
                "{saved}"
            );
            assert_eq!(file.load(), Ok(changed()), "{saved}");
        }
    }

    #[test]
    fn a_wrong_value_is_reported_and_then_replaced() {
        for text in [
            r#"{ "sidebar": 5 }"#,
            r#"{ "sidebar": { "icon_size": "tiny" } }"#,
        ] {
            let (_folder, _, file) = file(text);
            assert!(file.load().is_err());
            file.save(&changed()).expect("save");
            assert_eq!(file.load(), Ok(changed()));
        }
    }

    #[test]
    fn a_tray_that_was_not_chosen_is_not_saved() {
        let usual = TraySettings::default();
        let hidden = TraySettings {
            show_icon: false,
            ..usual
        };
        for (text, is_mentioned, tray) in [
            (r#"{ "sidebar": 5 }"#, false, usual),
            (
                r#"{ "sidebar": 5, "tray": { "show_icon": false } }"#,
                true,
                hidden,
            ),
            // Or the file could never be read again.
            (r#"{ "tray": { "show_icon": 5 } }"#, true, usual),
        ] {
            let (_folder, path, file) = file(text);
            file.save_without_tray(&changed()).expect("save");
            let saved = fs::read_to_string(&path).expect("read");
            assert_eq!(saved.contains("\"tray\""), is_mentioned, "{saved}");
            let expected = Settings { tray, ..changed() };
            assert_eq!(file.load(), Ok(expected), "{saved}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link() {
        let (folder, path, _) = file("");
        let link = folder.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).expect("link");
        let file = SettingsFile::at(&link);
        file.save(&changed()).expect("save");
        assert!(link.is_symlink());
        assert_eq!(SettingsFile::at(&path).load(), Ok(changed()));
    }
}
