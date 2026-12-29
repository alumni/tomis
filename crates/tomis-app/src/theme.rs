use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Window};

/// Follows the system's light or dark setting.
pub fn sync(window: &Window, cx: &mut App) {
    apply(window.appearance().into(), cx);
}

pub fn apply(mode: ThemeMode, cx: &mut App) {
    Theme::change(mode, None, cx);
    // The stock header text is hard to read, above all in dark mode.
    Theme::update(cx, |theme| {
        theme.table_head_foreground = theme.muted_foreground;
    });
}
