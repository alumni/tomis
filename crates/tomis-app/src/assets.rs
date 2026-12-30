//! The icons built into the app.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

// The components bring only the icons they use themselves.
gpui_kit::assets::icon_assets!(
    Extra,
    [
        ArrowDown, ArrowUp, Box, Boxes, Container, Download, FolderOpen, HardDrive, Layers, ListX,
        Monitor, Moon, Network, Plus, Server, Sun, Trash, X, Zap
    ]
);

/// The app's own icon, drawn for 32 pixels.
pub const APP_ICON: &str = "tomis.png";

#[derive(Clone, Copy)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON {
            let icon = include_bytes!("../../../packaging/icons/32.png");
            return Ok(Some(Cow::Borrowed(icon)));
        }
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut found = gpui_kit::assets::Assets.list(path)?;
        found.extend(Extra.list(path)?);
        Ok(found)
    }
}
