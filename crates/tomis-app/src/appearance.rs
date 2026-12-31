use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Window, WindowAppearance};

use crate::fonts;
use crate::settings::{FontSettings, Settings, ThemeModeChoice};

/// Shows what the user chose, which can depend on the system's setting.
pub(crate) fn sync(settings: &Settings, window: &Window, cx: &mut App) {
    apply(mode(settings.theme_mode, window.appearance()), cx);
    apply_fonts(&settings.fonts, cx);
}

/// A font that isn't there is as good as none. What the text would be drawn in
/// otherwise isn't monospace.
fn apply_fonts(fonts: &FontSettings, cx: &mut App) {
    let is_installed = |family: &String| fonts::is_installed(family, cx.text_system());
    let application = fonts.application.clone().filter(is_installed);
    let monospace = fonts.monospace.clone().filter(is_installed);
    let usual = Theme::default();
    Theme::update(cx, |theme| {
        theme.font_family = application.map_or(usual.font_family, Into::into);
        theme.mono_font_family = monospace.map_or(usual.mono_font_family, Into::into);
    });
}

fn mode(choice: ThemeModeChoice, system: WindowAppearance) -> ThemeMode {
    match choice {
        ThemeModeChoice::Light => ThemeMode::Light,
        ThemeModeChoice::Dark => ThemeMode::Dark,
        ThemeModeChoice::System => system.into(),
    }
}

pub fn apply(mode: ThemeMode, cx: &mut App) {
    Theme::change(mode, None, cx);
    // The stock header text is hard to read, above all in dark mode.
    Theme::update(cx, |theme| {
        theme.table_head_foreground = theme.muted_foreground;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_choice_depends_on_the_system() {
        for (system, expected) in [
            (WindowAppearance::Light, ThemeMode::Light),
            (WindowAppearance::Dark, ThemeMode::Dark),
        ] {
            assert_eq!(mode(ThemeModeChoice::System, system), expected);
            assert_eq!(mode(ThemeModeChoice::Light, system), ThemeMode::Light);
            assert_eq!(mode(ThemeModeChoice::Dark, system), ThemeMode::Dark);
        }
    }
}
