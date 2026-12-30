use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Window, WindowAppearance};

use crate::settings::ThemeChoice;

/// Shows what the user chose, which can depend on the system's setting.
pub(crate) fn sync(choice: ThemeChoice, window: &Window, cx: &mut App) {
    apply(mode(choice, window.appearance()), cx);
}

fn mode(choice: ThemeChoice, system: WindowAppearance) -> ThemeMode {
    match choice {
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark => ThemeMode::Dark,
        ThemeChoice::System => system.into(),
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
            assert_eq!(mode(ThemeChoice::System, system), expected);
            assert_eq!(mode(ThemeChoice::Light, system), ThemeMode::Light);
            assert_eq!(mode(ThemeChoice::Dark, system), ThemeMode::Dark);
        }
    }
}
