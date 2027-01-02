//! Starting with the user's session. The system keeps track of it, and may let
//! the user change it too, so it isn't in the app's own settings.

use std::env;
use std::path::PathBuf;

use auto_launch::{AutoLaunch, AutoLaunchBuilder, WindowsEnableMode};

use crate::APP_NAME;

/// Starts Tomis without a window.
pub const HIDDEN: &str = "--hidden";

pub fn is_enabled() -> bool {
    entry().is_ok_and(|entry| entry.is_enabled().unwrap_or(false))
}

/// A problem is described for the user.
pub fn set(is_enabled: bool) -> Result<(), String> {
    let entry = entry()?;
    let changed = if is_enabled {
        entry.enable()
    } else {
        entry.disable()
    };
    changed.map_err(|error| error.to_string())
}

fn entry() -> Result<AutoLaunch, String> {
    let program = env::current_exe().map_err(|error| error.to_string())?;
    let program = app_image(&program).unwrap_or(program);
    AutoLaunchBuilder::new()
        .set_app_name(APP_NAME)
        .set_app_path(&program.to_string_lossy())
        .set_args(&[HIDDEN])
        // Not for everyone on the computer, even if the user could do that.
        .set_windows_enable_mode(WindowsEnableMode::CurrentUser)
        .build()
        .map_err(|error| error.to_string())
}

/// The AppImage that the program is in, if any. The program itself is only
/// there while it runs.
fn app_image(program: &std::path::Path) -> Option<PathBuf> {
    // Other apps pass on their variables to what they start.
    let folder = env::var_os("APPDIR")?;
    let image = env::var_os("APPIMAGE")?;
    program.starts_with(folder).then(|| image.into())
}
