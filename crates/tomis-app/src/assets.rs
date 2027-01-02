//! The icons built into the app.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

// The components bring only the icons they use themselves.
gpui_kit::assets::icon_assets!(
    Extra,
    [
        ArrowDown,
        ArrowUp,
        ArrowUpDown,
        Box,
        Boxes,
        BrushCleaning,
        CircleArrowUp,
        Container,
        Download,
        FileText,
        FolderOpen,
        HardDrive,
        Layers,
        ListFilter,
        ListTree,
        ListX,
        Monitor,
        Moon,
        Network,
        Plus,
        ScrollText,
        Server,
        SlidersHorizontal,
        SquareTerminal,
        Sun,
        Trash,
        X,
        Zap
    ]
);

/// The app's icon in one colour, drawn for 16 pixels. It takes the colour it's
/// given.
pub const SYMBOL_ICON: &str = "tomis-symbolic.svg";

/// The app's own icon, for 64 pixels on screens with twice as many.
pub const LARGE_APP_ICON: &str = "tomis-large.png";

#[derive(Clone, Copy)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let app_icon: Option<&[u8]> = match path {
            SYMBOL_ICON => Some(include_bytes!(
                "../../../packaging/icons/tomis-symbolic.svg"
            )),
            LARGE_APP_ICON => Some(include_bytes!("../../../packaging/icons/128.png")),
            _ => None,
        };
        if let Some(icon) = app_icon {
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
