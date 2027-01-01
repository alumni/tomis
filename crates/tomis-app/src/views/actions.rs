//! Something the user can do, offered as a button and in a menu alike.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, SharedString, Window};

type Run = dyn Fn(&mut Window, &mut App);

#[derive(Clone)]
pub struct Action {
    id: &'static str,
    label: SharedString,
    icon: IconName,
    enabled: bool,
    is_danger: bool,
    /// Shown on the button when the icon alone says too little.
    text: Option<&'static str>,
    run: Rc<Run>,
}

impl Action {
    pub fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        icon: IconName,
        enabled: bool,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            icon,
            enabled,
            is_danger: false,
            text: None,
            run: Rc::new(run),
        }
    }

    pub fn danger(mut self) -> Self {
        self.is_danger = true;
        self
    }

    pub fn with_text(mut self, text: &'static str) -> Self {
        self.text = Some(text);
        self
    }

    pub fn button(self) -> Button {
        Button::new(self.id)
            .icon(self.icon)
            .tooltip(self.label.clone())
            .accessibility_label(self.label)
            .ghost()
            .small()
            .when_some(self.text, |button, text| button.label(text))
            .disabled(!self.enabled)
            .on_click(move |_, window, cx| (self.run)(window, cx))
    }

    fn menu_item(self) -> PopupMenuItem {
        let item = PopupMenuItem::new(self.label)
            .icon(self.icon)
            .disabled(!self.enabled)
            .on_click(move |_, window, cx| (self.run)(window, cx));
        if self.is_danger { item.danger() } else { item }
    }
}

/// Adds actions to a menu, with a line before the dangerous ones.
pub fn add_to_menu(menu: PopupMenu, actions: Vec<Action>) -> PopupMenu {
    let (harmless, dangerous): (Vec<_>, Vec<_>) =
        actions.into_iter().partition(|action| !action.is_danger);
    let needs_line = !harmless.is_empty() && !dangerous.is_empty();
    let menu = harmless
        .into_iter()
        .fold(menu, |menu, action| menu.item(action.menu_item()));
    let menu = if needs_line { menu.separator() } else { menu };
    dangerous
        .into_iter()
        .fold(menu, |menu, action| menu.item(action.menu_item()))
}
