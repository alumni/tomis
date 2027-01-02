//! Starting with the user's session. The system keeps track of it, and may let
//! the user change it too, so it isn't in the app's own settings.

/// Starts Tomis without a window.
pub const HIDDEN: &str = "--hidden";

pub use system::is_enabled;

/// A problem is described for the user.
pub fn set(is_enabled: bool) -> Result<(), String> {
    system::set(is_enabled).map_err(|error| error.to_string())
}

/// Has the system start this program if it would start another one, which may be
/// gone: the user can have moved it, and each version of the AppImage is a file
/// of its own.
pub fn renew() {
    // One that's being developed leaves the real one's entry alone.
    if !cfg!(debug_assertions) {
        // If it fails, the earlier entry is still there.
        let _ = system::renew();
    }
}

/// Desktops start whatever has an entry in a folder.
#[cfg(target_os = "linux")]
mod system {
    use std::fs;
    use std::io::{self, ErrorKind};
    use std::path::{Path, PathBuf};

    use super::HIDDEN;
    use crate::{APP_ID, APP_NAME};

    pub fn is_enabled() -> bool {
        path()
            .and_then(fs::read_to_string)
            .is_ok_and(|entry| !is_switched_off(&entry))
    }

    pub fn set(is_enabled: bool) -> io::Result<()> {
        let path = path()?;
        if is_enabled {
            let program = program()?;
            let entry = match fs::read_to_string(&path) {
                // The desktop has switched it off, and may have more in it.
                Ok(current) => enabling(&current, &program)?,
                Err(_) => entry(&program)?,
            };
            return crate::settings::write(&path, &entry);
        }
        match fs::remove_file(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub fn renew() -> io::Result<()> {
        let path = path()?;
        let current = fs::read_to_string(&path)?;
        let renewed = renewed(&current, &program()?)?;
        if renewed == current {
            return Ok(());
        }
        crate::settings::write(&path, &renewed)
    }

    /// The entry with this program in place of another. Whatever the user has
    /// changed in it stays.
    fn renewed(current: &str, program: &Path) -> io::Result<String> {
        let command = command(program)?;
        let lines = current.split('\n');
        let lines = lines.map(|line| if is_own(line) { &command } else { line });
        Ok(lines.collect::<Vec<_>>().join("\n"))
    }

    fn enabling(current: &str, program: &Path) -> io::Result<String> {
        let current = switched_on(current);
        if current.lines().any(is_own) {
            return renewed(&current, program);
        }
        // A command of the user's own.
        for line in current.lines() {
            if starts(line, program)? {
                return Ok(current);
            }
        }
        entry(program)
    }

    /// Whether the line's command has the program in it.
    fn starts(line: &str, program: &Path) -> io::Result<bool> {
        let Some(command) = line.strip_prefix("Exec=") else {
            return Ok(false);
        };
        let quoted = quote(program.to_str().ok_or(ErrorKind::InvalidFilename)?);
        let mut words = command.split(' ');
        Ok(command.contains(&quoted) || words.any(|word| Path::new(word) == program))
    }

    /// Whether a line is as [`command`] makes them.
    fn is_own(line: &str) -> bool {
        let program = line.strip_prefix("Exec=\"");
        let program = program.and_then(|rest| rest.strip_suffix(HIDDEN)?.strip_suffix("\" "));
        // With another quote in it, there's more than a program.
        program.is_some_and(|program| !program.replace(r#"\""#, "").contains('"'))
    }

    fn path() -> io::Result<PathBuf> {
        let config = dirs::config_dir().ok_or(ErrorKind::NotFound)?;
        Ok(config.join("autostart").join(format!("{APP_ID}.desktop")))
    }

    /// Desktops may leave the entry there when the user doesn't want it.
    fn is_switched_off(entry: &str) -> bool {
        entry.lines().any(is_switch_off)
    }

    fn is_switch_off(line: &str) -> bool {
        let entry = line.split_once('=');
        matches!(
            entry.map(|(key, value)| (key.trim(), value.trim())),
            Some(("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false"))
        )
    }

    /// The entry without what says that the user doesn't want it.
    fn switched_on(entry: &str) -> String {
        let lines = entry.split('\n');
        let lines = lines.filter(|line| !is_switch_off(line));
        lines.collect::<Vec<_>>().join("\n")
    }

    fn entry(program: &Path) -> io::Result<String> {
        let command = command(program)?;
        Ok(format!(
            "[Desktop Entry]
Type=Application
Name={APP_NAME}
{command}
Icon={APP_ID}
Terminal=false
"
        ))
    }

    /// The entry's line that says what to start.
    fn command(program: &Path) -> io::Result<String> {
        let program = program.to_str().ok_or(ErrorKind::InvalidFilename)?;
        Ok(format!("Exec={} {HIDDEN}", quote(program)))
    }

    /// Quotes a part of a command, and then escapes that as any other text.
    fn quote(part: &str) -> String {
        let mut quoted = String::from('"');
        for letter in part.chars() {
            match letter {
                '"' | '`' | '$' => quoted.extend([r"\\", &letter.to_string()]),
                '\\' => quoted.push_str(r"\\\\"),
                '%' => quoted.push_str("%%"),
                '\n' => quoted.push_str(r"\n"),
                _ => quoted.push(letter),
            }
        }
        quoted.push('"');
        quoted
    }

    fn program() -> io::Result<PathBuf> {
        let program = std::env::current_exe()?;
        Ok(app_image(&program).unwrap_or_else(|| installed(program)))
    }

    /// Linux marks the path once an update has replaced the program. The new
    /// one is where the old one was.
    fn installed(program: PathBuf) -> PathBuf {
        let path = program.to_str();
        let path = path.and_then(|path| path.strip_suffix(" (deleted)"));
        path.map(PathBuf::from).unwrap_or(program)
    }

    /// The AppImage that the program is in, if any. The program itself is only
    /// there while it runs.
    fn app_image(program: &Path) -> Option<PathBuf> {
        // Other apps pass on their variables to what they start.
        let folder = std::env::var_os("APPDIR")?;
        let image = std::env::var_os("APPIMAGE")?;
        program.starts_with(folder).then(|| image.into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_entry_starts_it_without_a_window() {
            let text = entry(Path::new("/opt/My apps/tomis")).expect("an entry");
            assert!(text.contains("\nExec=\"/opt/My apps/tomis\" --hidden\n"));
            assert!(!is_switched_off(&text));
            assert!(is_switched_off(&format!("{text}Hidden=true\n")));
            assert!(is_switched_off(&format!("{text}Hidden = true\n")));
            assert!(is_switched_off(&format!(
                "{text}X-GNOME-Autostart-enabled=false\n"
            )));
        }

        #[test]
        fn the_entry_follows_the_program() {
            let (old, new) = (Path::new("/apps/tomis_1"), Path::new("/apps/tomis_2"));
            let old = entry(old).expect("an entry");
            let new_entry = entry(new).expect("an entry");
            assert_eq!(renewed(&old, new).expect("renew it"), new_entry);
            assert_eq!(renewed(&new_entry, new).expect("renew it"), new_entry);
            // What the user added stays.
            let added = "X-GNOME-Autostart-Delay=5\nHidden=true\n";
            let text = renewed(&format!("{old}{added}"), new).expect("renew it");
            assert_eq!(text, format!("{new_entry}{added}"));
            // So do commands of their own.
            for command in [
                r#"Exec=env DOCKER_HOST=tcp://box "/apps/tomis_1" --hidden"#,
                r#"Exec="/usr/bin/env" "/apps/tomis_1" --hidden"#,
                r#"Exec="/apps/tomis_1""#,
            ] {
                assert_eq!(renewed(command, new).expect("renew it"), command);
            }
        }

        #[test]
        fn switching_it_on_again_keeps_the_rest() {
            let text = entry(Path::new("/apps/tomis")).expect("an entry");
            let delay = "X-GNOME-Autostart-Delay=5\n";
            for off in ["Hidden=true\n", "X-GNOME-Autostart-enabled=false\n"] {
                let on = switched_on(&format!("{text}{off}{delay}"));
                assert_eq!(on, format!("{text}{delay}"));
                let enabled = enabling(&format!("{text}{off}{delay}"), Path::new("/apps/tomis"))
                    .expect("enable");
                assert_eq!(enabled, format!("{text}{delay}"));
            }
        }

        #[test]
        fn switching_it_on_again_keeps_a_command_of_the_users_own() {
            let program = Path::new("/apps/tomis");
            for command in [
                r#"Exec=env DOCKER_HOST=tcp://box "/apps/tomis" --hidden"#,
                "Exec=/apps/tomis",
            ] {
                let text = format!("[Desktop Entry]\n{command}\n");
                let off = format!("{text}Hidden=true\n");
                assert_eq!(enabling(&off, program).expect("enable"), text);
            }
        }

        #[test]
        fn enabling_replaces_an_unrelated_entry() {
            let text = "[Desktop Entry]\nExec=/usr/bin/other --hidden\nHidden=true\n";
            let expected = entry(Path::new("/apps/tomis")).expect("an entry");
            assert_eq!(
                enabling(text, Path::new("/apps/tomis")).expect("enable"),
                expected
            );
        }

        #[test]
        fn an_odd_path_is_renewed_too() {
            let odd = entry(Path::new(r#"/a"b\c$d%e"#)).expect("an entry");
            let new = Path::new("/apps/tomis_2");
            let expected = entry(new).expect("an entry");
            assert_eq!(renewed(&odd, new).expect("renew it"), expected);
        }

        #[test]
        fn an_update_leaves_the_program_where_it_was() {
            for path in ["/usr/bin/tomis", "/usr/bin/tomis (deleted)"] {
                assert_eq!(installed(path.into()), Path::new("/usr/bin/tomis"));
            }
        }

        #[test]
        fn a_path_can_have_anything_in_it() {
            assert_eq!(quote(r#"/a"b"#), r#""/a\\"b""#);
            assert_eq!(quote(r"/a\b"), r#""/a\\\\b""#);
            assert_eq!(quote("/a$b%c"), r#""/a\\$b%%c""#);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use std::error::Error;

    use auto_launch::{AutoLaunch, AutoLaunchBuilder, WindowsEnableMode};

    use super::HIDDEN;
    use crate::APP_NAME;

    pub fn is_enabled() -> bool {
        entry().is_ok_and(|entry| entry.is_enabled().unwrap_or(false))
    }

    pub fn set(is_enabled: bool) -> Result<(), Box<dyn Error>> {
        let entry = entry()?;
        if is_enabled {
            if !is_lasting(entry.get_app_path()) {
                return Err("Move Tomis to the Applications folder first. Until then, \
                    macOS runs it from a place that's gone afterwards."
                    .into());
            }
            entry.enable()?;
        } else {
            entry.disable()?;
        }
        Ok(())
    }

    pub fn renew() -> Result<(), Box<dyn Error>> {
        let entry = entry()?;
        let program = entry.get_app_path();
        let is_registered = registered()?.contains(&as_registered(program));
        if is_lasting(program) && entry.is_enabled()? && !is_registered {
            entry.enable()?;
        }
        Ok(())
    }

    /// macOS runs downloaded apps from a folder that's gone afterwards.
    fn is_lasting(program: &str) -> bool {
        !program.contains("/AppTranslocation/")
    }

    /// The path as the system's entry has it, with what's around it, so that a
    /// longer path that ends the same isn't taken for it.
    fn as_registered(program: &str) -> String {
        if cfg!(target_os = "macos") {
            // As `auto-launch` writes text in XML.
            let program = program.replace('&', "&amp;");
            let program = program.replace('<', "&lt;").replace('>', "&gt;");
            format!("<string>{program}</string>")
        } else {
            format!("\"{program}\"")
        }
    }

    /// What the system has on starting Tomis, with its path somewhere in it.
    #[cfg(windows)]
    fn registered() -> Result<String, Box<dyn Error>> {
        const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
        let key = windows_registry::CURRENT_USER.open(KEY)?;
        Ok(key.get_string(APP_NAME)?)
    }

    /// What the system has on starting Tomis, with its path somewhere in it.
    #[cfg(target_os = "macos")]
    fn registered() -> Result<String, Box<dyn Error>> {
        let home = dirs::home_dir().ok_or("There's no home folder.")?;
        let agent = format!("Library/LaunchAgents/{APP_NAME}.plist");
        Ok(std::fs::read_to_string(home.join(agent))?)
    }

    fn entry() -> Result<AutoLaunch, Box<dyn Error>> {
        let program = std::env::current_exe()?;
        let program = program
            .to_str()
            .ok_or("The path of Tomis isn't valid text.")?;
        Ok(AutoLaunchBuilder::new()
            .set_app_name(APP_NAME)
            .set_app_path(program)
            .set_args(&[HIDDEN])
            // For everyone would need an administrator.
            .set_windows_enable_mode(WindowsEnableMode::CurrentUser)
            .build()?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_downloaded_copy_is_not_where_it_stays() {
            let temporary = "/private/var/folders/x/T/AppTranslocation/1/d/Tomis.app";
            assert!(!is_lasting(temporary));
            assert!(is_lasting("/Applications/Tomis.app/Contents/MacOS/tomis"));
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn an_odd_path_is_found_in_the_entry() {
            let expected = "<string>/R&amp;D/&lt;a&gt;</string>";
            assert_eq!(as_registered("/R&D/<a>"), expected);
        }

        #[test]
        fn a_longer_path_is_another_one() {
            let old = as_registered("/Users/me/Applications/Tomis");
            assert!(!old.contains(&as_registered("/Applications/Tomis")));
        }
    }
}
