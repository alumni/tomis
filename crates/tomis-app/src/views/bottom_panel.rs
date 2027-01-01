//! The panel at the bottom of the window, with local terminals as tabs.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tab::{Tab as TabItem, TabBar};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, EventEmitter, Focusable as _, Render, SharedString, Subscription, Window, div,
};

use super::local_shell::{Ended, LocalShell, Session};

/// The panel has nothing left to show, or the user is done with it.
pub struct Hide;

struct Tab {
    shell: Entity<LocalShell>,
    /// The folder it started in.
    label: SharedString,
    _ended: Subscription,
}

#[derive(Default)]
pub struct BottomPanel {
    tabs: Vec<Tab>,
    active: usize,
}

impl EventEmitter<Hide> for BottomPanel {}

/// The folder's name, which is what tells terminals apart.
fn label(folder: Option<&Path>) -> SharedString {
    let name = folder.and_then(|folder| Some(folder.file_name()?.to_string_lossy().into_owned()));
    let whole = folder.map(|folder| folder.display().to_string());
    name.or(whole)
        .unwrap_or_else(|| "Terminal".to_owned())
        .into()
}

impl BottomPanel {
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Starts a shell in this folder, or in the user's own if it's missing.
    pub fn open_terminal(
        &mut self,
        folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = folder
            .filter(|folder| folder.is_dir())
            .or_else(dirs::home_dir);
        let session = match Session::start(folder.as_deref()) {
            Ok(session) => session,
            Err(error) => {
                let notification =
                    Notification::error(error.to_string()).title("Couldn't open a terminal");
                window.push_notification(notification, cx);
                return;
            }
        };
        let shell = cx.new(|cx| LocalShell::new(session, cx));
        let ended = cx.subscribe_in(&shell, window, |this, shell, _: &Ended, window, cx| {
            let mut tabs = this.tabs.iter();
            if let Some(index) = tabs.position(|tab| tab.shell == *shell) {
                this.close(index, window, cx);
            }
        });
        self.tabs.push(Tab {
            shell,
            label: label(folder.as_deref()),
            _ended: ended,
        });
        self.active = self.tabs.len() - 1;
        self.focus(window, cx);
        cx.notify();
    }

    /// Lets the user type in the terminal that's shown.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active) {
            let terminal = tab.shell.read(cx).terminal();
            terminal.focus_handle(cx).focus(window, cx);
        }
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A click that closed a tab is also a click on it.
        if index < self.tabs.len() {
            self.active = index;
            self.focus(window, cx);
            cx.notify();
        }
    }

    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.remove(index);
        if self.active > index || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            cx.emit(Hide);
        } else {
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id, icon, label: &'static str| {
            Button::new(id)
                .icon(icon)
                .tooltip(label)
                .accessibility_label(label)
                .ghost()
                .small()
        };
        let tabs = self.tabs.iter().enumerate().map(|(index, tab)| {
            let close = Button::new(("close-terminal", index))
                .icon(IconName::X)
                .tooltip("Close")
                .accessibility_label(format!("Close the terminal in {}", tab.label))
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close(index, window, cx);
                }));
            TabItem::new()
                .label(tab.label.clone())
                .aria_label(format!("Terminal in {}", tab.label))
                .suffix(close)
        });
        let buttons = h_flex()
            .gap_1()
            .px_2()
            .child(
                button("new-terminal", IconName::Plus, "New terminal").on_click(cx.listener(
                    |_, _, _, cx| {
                        cx.emit(NewTerminal);
                    },
                )),
            )
            .child(
                button("hide-panel", IconName::ChevronDown, "Hide the panel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Hide))),
            );
        TabBar::new("panel-tabs")
            .small()
            .selected_index(self.active)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.select(*index, window, cx);
            }))
            .children(tabs)
            .suffix(buttons)
    }
}

/// The user wants another terminal. Where it starts depends on what the window
/// shows, which the panel doesn't know.
pub struct NewTerminal;

impl EventEmitter<NewTerminal> for BottomPanel {}

impl Render for BottomPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.tabs.get(self.active).map(|tab| tab.shell.clone());
        v_flex()
            .size_full()
            .child(div().flex_none().child(self.tab_bar(cx)))
            .child(div().flex_1().min_h_0().children(shell))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_is_named_after_its_folder() {
        assert_eq!(label(Some(Path::new("/srv/shop"))), "shop");
        assert_eq!(label(Some(Path::new("/"))), "/");
        assert_eq!(label(None), "Terminal");
    }
}
