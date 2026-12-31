//! The fonts that the system has.

use gpui_kit::{Font, FontId, SharedString, TextSystem, font, px};

/// Names of font families, in order.
#[derive(Debug, Default)]
pub struct Fonts {
    pub all: Vec<String>,
    /// Those whose characters are all equally wide.
    pub monospace: Vec<String>,
}

impl Fonts {
    /// This reads every font, so it takes a moment.
    pub fn find(text: &TextSystem) -> Self {
        let mut all = text.all_font_names();
        // Some systems have hidden ones, and some fonts have only symbols.
        all.retain(|family| !family.starts_with('.') && is_installed(family, text));
        all.sort_by_cached_key(|family| family.to_lowercase());
        let monospace = all.iter().filter(|family| is_monospace(family, text));
        Self {
            monospace: monospace.cloned().collect(),
            all,
        }
    }
}

/// Whether text can be drawn in it. Another one takes its place otherwise.
pub fn is_installed(family: &str, text: &TextSystem) -> bool {
    let (font, id) = resolve(family, text);
    text.get_font_for_id(id)
        .is_some_and(|found| found.family == font.family)
}

fn is_monospace(family: &str, text: &TextSystem) -> bool {
    let (_, id) = resolve(family, text);
    let width = |character| text.advance(id, px(100.), character).ok();
    let narrow = width('i').map(|size| size.width);
    narrow.is_some() && narrow == width('m').map(|size| size.width)
}

fn resolve(family: &str, text: &TextSystem) -> (Font, FontId) {
    let font = font(SharedString::from(family.to_owned()));
    let id = text.resolve_font(&font);
    (font, id)
}
