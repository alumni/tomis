//! The panel at the bottom of the window, with local terminals as tabs.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tab::{Tab as TabItem, TabBar};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, EventEmitter, Focusable as _, MouseButton, Render, SharedString, Subscription,
    TestSupportExt as _, Window, div,
};

use super::local_shell::{Ended, LocalShell, Session};

/// The panel has hidden itself, because it has nothing left to show or the user
/// is done with it.
pub struct Hide;

struct Tab {
    shell: Entity<LocalShell>,
    /// The folder it started in.
    folder: SharedString,
    /// What the program in it calls it. Shells say where they are.
    title: Option<SharedString>,
    _ended: Subscription,
    _renamed: Subscription,
}

/// More of a title than this is cut off.
const LONGEST_TITLE: usize = 40;

impl Tab {
    fn label(&self) -> SharedString {
        let Some(title) = &self.title else {
            return self.folder.clone();
        };
        let length = title.chars().count();
        if length <= LONGEST_TITLE {
            return title.clone();
        }
        // The end, because that's where a path says the most.
        let end: String = title.chars().skip(length - LONGEST_TITLE + 1).collect();
        format!("…{end}").into()
    }

    /// For those who can't see that it's a terminal.
    fn description(&self) -> String {
        match &self.title {
            Some(title) => format!("Terminal: {title}"),
            None => format!("Terminal in {}", self.folder),
        }
    }
}

#[derive(Default)]
pub struct BottomPanel {
    tabs: Vec<Tab>,
    active: usize,
    /// Hiding it keeps what's in it.
    pub is_open: bool,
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

/// Closes the tab of a shell once that's over. It only works while the window
/// is there.
fn close_at_end(
    shell: &Entity<LocalShell>,
    window: &Window,
    cx: &mut Context<BottomPanel>,
) -> Subscription {
    // `subscribe_in` would stay with an earlier window in which the panel was
    // never drawn.
    let window = window.window_handle();
    cx.subscribe(shell, move |_, shell, _: &Ended, cx| {
        let panel = cx.entity();
        // Afterwards, because the panel is busy with this.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                panel.update(cx, |this, cx| {
                    let mut tabs = this.tabs.iter();
                    if let Some(index) = tabs.position(|tab| tab.shell == shell) {
                        this.close(index, window, cx);
                    }
                });
            });
        });
    })
}

impl BottomPanel {
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Moves to a new window with what it has, after the one before was closed.
    pub fn attach(&mut self, window: &Window, cx: &mut Context<Self>) {
        let active = self.tabs.get(self.active).map(|tab| tab.shell.clone());
        // Nobody was there to close these.
        self.tabs.retain(|tab| !tab.shell.read(cx).has_ended());
        for tab in &mut self.tabs {
            tab._ended = close_at_end(&tab.shell, window, cx);
        }
        let mut tabs = self.tabs.iter();
        let active = tabs.position(|tab| Some(&tab.shell) == active.as_ref());
        self.active = active.unwrap_or(self.tabs.len().saturating_sub(1));
        self.is_open &= !self.tabs.is_empty();
        cx.notify();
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
        let ended = close_at_end(&shell, window, cx);
        let terminal = shell.read(cx).terminal().clone();
        let shown = shell.downgrade();
        // It changes with all that's printed, and the title hardly ever does.
        let renamed = cx.observe(&terminal, move |this, terminal, cx| {
            let title = terminal.read(cx).emulator().title();
            let title = title.map(|title| SharedString::from(title.to_owned()));
            let mut tabs = this.tabs.iter_mut();
            let tab = tabs.find(|tab| tab.shell.downgrade() == shown);
            if let Some(tab) = tab.filter(|tab| tab.title != title) {
                tab.title = title;
                cx.notify();
            }
        });
        self.tabs.push(Tab {
            shell,
            folder: label(folder.as_deref()),
            title: None,
            _ended: ended,
            _renamed: renamed,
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

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        cx.emit(Hide);
    }

    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.remove(index);
        if self.active > index || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.hide(cx);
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
                .accessibility_label(format!("Close: {}", tab.description()))
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close(index, window, cx);
                }));
            TabItem::new()
                .label(tab.label())
                .aria_label(tab.description())
                // As tabs close in browsers and editors.
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(index, window, cx);
                    }),
                )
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
                button("hide-panel", IconName::X, "Hide the panel")
                    .on_click(cx.listener(|this, _, _, cx| this.hide(cx))),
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
            .id("bottom-panel")
            .test_support()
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

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn terminals_go_on_without_a_window(cx: &mut gpui_kit::TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let panel = cx.new(|_| BottomPanel::default());
        let window = cx.add_window(|_, _| gpui_kit::Empty);
        window
            .update(cx, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    for _ in 0..3 {
                        panel.open_terminal(None, window, cx);
                    }
                    panel.active = 1;
                    panel.is_open = true;
                });
                window.remove_window();
            })
            .expect("a window");
        let shells = panel.read_with(cx, |panel, _| {
            let shells = panel.tabs.iter().map(|tab| tab.shell.clone());
            shells.collect::<Vec<_>>()
        });
        let end = |index: usize, cx: &mut gpui_kit::TestAppContext| {
            let shell: &Entity<LocalShell> = &shells[index];
            let terminal = shell.read_with(cx, |shell, _| shell.terminal().clone());
            terminal.update(cx, |_, cx| {
                cx.emit(tomis_terminal::TerminalEvent::Input(b"exit\n".to_vec()));
            });
            for _ in 0..1000 {
                cx.run_until_parked();
                if shell.read_with(cx, |shell, _| shell.has_ended()) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the shell didn't end");
        };
        end(0, cx);

        let window = cx.add_window(|_, _| gpui_kit::Empty);
        let attach = |window: gpui_kit::WindowHandle<gpui_kit::Empty>,
                      cx: &mut gpui_kit::TestAppContext| {
            window
                .update(cx, |_, window, cx| {
                    panel.update(cx, |panel, cx| panel.attach(window, cx));
                })
                .expect("a window");
        };
        attach(window, cx);
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.tabs.len(), 2);
            assert_eq!(panel.active, 0, "the same one as before");
            assert!(panel.is_open);
        });

        // The new window hears of it.
        end(1, cx);
        cx.run_until_parked();
        assert_eq!(panel.read_with(cx, |panel, _| panel.tabs.len()), 1);

        window
            .update(cx, |_, window, _| window.remove_window())
            .expect("a window");
        end(2, cx);
        let window = cx.add_window(|_, _| gpui_kit::Empty);
        attach(window, cx);
        panel.read_with(cx, |panel, _| {
            assert!(panel.is_empty());
            assert!(!panel.is_open);
        });
    }
}
