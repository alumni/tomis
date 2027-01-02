//! Shows code that can't be changed.

use gpui_kit::component::input::{Editor, EditorState, default_context_menu};
use gpui_kit::{Entity, SharedString, relative};

pub fn code_viewer(text: &Entity<EditorState>, label: impl Into<SharedString>) -> Editor {
    let state = text.clone();
    Editor::new(text)
        .readonly(true)
        .appearance(false)
        .aria_label(label)
        .h(relative(1.))
        .context_menu(move |menu, _, cx| {
            // Nothing here has definitions or code actions, which the menu of a code editor lists.
            let capabilities = state.read(cx).context_menu_capabilities();
            default_context_menu(menu, capabilities.code_editor(false))
        })
}
