//! The window for the settings, which also tells about the app.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::sidebar::{SidebarItem as _, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IndexPath, Selectable as _, Sizable as _,
    StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, Render, SharedString, Subscription, Task, TestSupportExt as _,
    WeakEntity, Window, div, img, px,
};
use jiff::Timestamp;

use super::Workspace;
use super::choice::Choice;
use crate::assets::LARGE_APP_ICON;
use crate::fonts::Fonts;
use crate::format;
use crate::settings::{FontSettings, ThemeModeChoice, TraySettings};
use crate::stores::Updates;
use crate::{login, tray};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DESCRIPTION: &str = "Manage Docker and Podman containers";
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const ISSUES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues");
pub const LATEST_RELEASE: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");
const AUTHOR: &str = "Lucian Mocanu";
const AUTHOR_PAGE: &str = "https://github.com/alumni";

const THEME_MODES: [(ThemeModeChoice, &str, &str, IconName); 3] = [
    (
        ThemeModeChoice::Light,
        "theme-mode-light",
        "Light",
        IconName::Sun,
    ),
    (
        ThemeModeChoice::Dark,
        "theme-mode-dark",
        "Dark",
        IconName::Moon,
    ),
    (
        ThemeModeChoice::System,
        "theme-mode-system",
        "System",
        IconName::Monitor,
    ),
];

pub fn open(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| SettingsView::new(workspace, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title("Settings").w(px(680.)).child(view.clone())
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    General,
    About,
}

impl Section {
    const ALL: [(Self, &'static str, IconName); 3] = [
        (Self::Appearance, "Appearance", IconName::Palette),
        (Self::General, "General", IconName::SlidersHorizontal),
        (Self::About, "About", IconName::Info),
    ];
}

/// `None` is the font that's used if none was picked.
type FontChoice = Choice<Option<String>>;
type FontPicker = Entity<SelectState<SearchableVec<FontChoice>>>;

struct SettingsView {
    section: Section,
    workspace: WeakEntity<Workspace>,
    updates: Entity<Updates>,
    application_font: FontPicker,
    monospace_font: FontPicker,
    starts_at_login: bool,
    _finding_fonts: Task<()>,
    _updates_changed: Subscription,
    _tray_changed: Option<Subscription>,
}

impl SettingsView {
    fn new(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fonts = workspace.read(cx).settings().fonts.clone();
        let text = cx.text_system().clone();
        let finding = cx.background_spawn(async move { Fonts::find(&text) });
        let finding_fonts = cx.spawn_in(window, async move |this, cx| {
            let fonts = finding.await;
            this.update_in(cx, |this, window, cx| {
                offer(&this.application_font, &fonts.all, window, cx);
                offer(&this.monospace_font, &fonts.monospace, window, cx);
            })
            .ok();
        });
        let updates = workspace.read(cx).updates().clone();
        Self {
            section: Section::Appearance,
            workspace: workspace.downgrade(),
            _updates_changed: cx.observe(&updates, |_, _, cx| cx.notify()),
            updates,
            application_font: font_picker(
                fonts.application,
                |fonts, family| fonts.application = family,
                window,
                cx,
            ),
            monospace_font: font_picker(
                fonts.monospace,
                |fonts, family| fonts.monospace = family,
                window,
                cx,
            ),
            starts_at_login: login::is_enabled(),
            _finding_fonts: finding_fonts,
            _tray_changed: tray::current(cx).map(|tray| cx.observe(&tray, |_, _, cx| cx.notify())),
        }
    }

    fn appearance(&self, cx: &Context<Self>) -> Div {
        page()
            .child(row("Theme mode", self.theme_mode_picker(cx), cx))
            .child(font_row(
                "Application font",
                "application-font",
                &self.application_font,
                cx,
            ))
            .child(font_row(
                "Monospace font",
                "monospace-font",
                &self.monospace_font,
                cx,
            ))
    }

    fn theme_mode_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.upgrade();
        let current = workspace.map(|workspace| workspace.read(cx).settings().theme_mode);
        ButtonGroup::new("theme-mode")
            .outline()
            .small()
            .children(THEME_MODES.map(|(mode, id, label, icon)| {
                Button::new(id)
                    .icon(icon)
                    .label(label)
                    .selected(current == Some(mode))
            }))
            .on_click(cx.listener(|this, picked: &Vec<usize>, window, cx| {
                let Some((mode, ..)) = picked.first().and_then(|index| THEME_MODES.get(*index))
                else {
                    return;
                };
                let _ = this.workspace.update(cx, |workspace, cx| {
                    workspace.change_settings(|settings| settings.theme_mode = *mode, window, cx);
                });
                cx.notify();
            }))
    }

    fn general(&self, cx: &Context<Self>) -> Div {
        let workspace = self.workspace.upgrade();
        let settings = workspace
            .map(|workspace| workspace.read(cx).settings().tray)
            .unwrap_or_default();
        let show_icon = Checkbox::new("show-tray-icon")
            .label("Show a tray icon")
            .checked(settings.show_icon)
            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                this.change_tray(|tray| tray.show_icon = *checked, window, cx);
            }));
        let keep_running = Checkbox::new("keep-running")
            .label("Keep running when the window is closed")
            .checked(settings.show_icon && settings.keep_running)
            .disabled(!settings.show_icon)
            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                this.change_tray(|tray| tray.keep_running = *checked, window, cx);
            }));
        let start_at_login = Checkbox::new("start-at-login")
            .label(if settings.show_icon && !tray::is_missing(cx) {
                "Start at login, without a window"
            } else {
                // Without an icon, the window is the only way to find Tomis.
                "Start at login"
            })
            .checked(self.starts_at_login)
            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                this.set_start_at_login(*checked, window, cx);
            }));
        let missing = tray::is_missing(cx).then(|| {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("This desktop has no place for the icon, so closing the window quits Tomis.")
        });
        page()
            .child(show_icon)
            .child(keep_running)
            .children(missing)
            .child(start_at_login)
    }

    fn change_tray(
        &self,
        change: impl FnOnce(&mut TraySettings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.change_settings(|settings| change(&mut settings.tray), window, cx);
        });
        cx.notify();
    }

    fn set_start_at_login(
        &mut self,
        is_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(problem) = login::set(is_enabled) {
            let notification = Notification::warning(problem)
                .title("Couldn't change whether Tomis starts at login");
            window.push_notification(notification, cx);
        }
        self.starts_at_login = login::is_enabled();
        cx.notify();
    }

    fn about(&self, cx: &Context<Self>) -> Div {
        let updates = v_flex()
            .gap_2()
            .child(update_card(&self.updates, cx))
            .child(self.automatic_updates(cx));
        page()
            .gap_4()
            .child(about_app(cx))
            .child(updates)
            .child(about_project(cx))
    }

    fn automatic_updates(&self, cx: &Context<Self>) -> impl IntoElement {
        Checkbox::new("check-automatically")
            .label("Check for updates automatically")
            .checked(self.updates.read(cx).is_automatic())
            .on_change(cx.listener(|this, checked: &bool, window, cx| {
                let _ = this.workspace.update(cx, |workspace, cx| {
                    workspace.change_settings(
                        |settings| settings.check_for_updates = *checked,
                        window,
                        cx,
                    );
                });
            }))
    }
}

/// Starts with only the font in use, because it takes a moment to find others.
fn font_picker(
    current: Option<String>,
    set: fn(&mut FontSettings, Option<String>),
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> FontPicker {
    let mut choices = vec![usual_font()];
    choices.extend(current.map(|family| Choice {
        title: family.clone().into(),
        value: Some(family),
    }));
    let selected = IndexPath::default().row(choices.len() - 1);
    let picker = cx.new(|cx| {
        SelectState::new(SearchableVec::new(choices), Some(selected), window, cx).searchable(true)
    });
    cx.subscribe_in(
        &picker,
        window,
        move |this, _, event: &SelectEvent<_>, window, cx| {
            let SelectEvent::Confirm(family) = event;
            let family = family.clone().flatten();
            let _ = this.workspace.update(cx, |workspace, cx| {
                workspace.change_settings(|settings| set(&mut settings.fonts, family), window, cx);
            });
        },
    )
    .detach();
    picker
}

fn usual_font() -> FontChoice {
    Choice {
        title: "Default".into(),
        value: None,
    }
}

fn offer(picker: &FontPicker, families: &[String], window: &mut Window, cx: &mut App) {
    picker.update(cx, |picker, cx| {
        let current = picker.selected_value().cloned().flatten();
        let choices = font_choices(families, current.as_deref());
        picker.set_items(SearchableVec::new(choices), window, cx);
        picker.set_selected_value(&current, window, cx);
    });
}

/// The current one is always there, even if it was removed from the system.
fn font_choices(families: &[String], current: Option<&str>) -> Vec<FontChoice> {
    let missing = current.filter(|current| !families.iter().any(|family| family == current));
    let missing = missing.map(|family| Choice {
        title: format!("{family} (not available)").into(),
        value: Some(family.to_owned()),
    });
    let families = families.iter().map(|family| Choice {
        title: family.clone().into(),
        value: Some(family.clone()),
    });
    [usual_font()]
        .into_iter()
        .chain(missing)
        .chain(families)
        .collect()
}

fn page() -> Div {
    v_flex().gap_3()
}

fn about_app(cx: &App) -> Div {
    let version = div()
        .id("about-version")
        .test_support()
        .aria_label(format!("Version {VERSION}"))
        // Puts it on one line with the name, which is larger.
        .pb_0p5()
        .text_color(cx.theme().muted_foreground)
        .child(VERSION);
    h_flex()
        .gap_3()
        // The icon has a margin of its own.
        .ml(px(-4.))
        .child(img(LARGE_APP_ICON).flex_none().size_16())
        .child(
            v_flex()
                .min_w_0()
                .child(
                    h_flex()
                        .items_end()
                        .gap_2()
                        .child(div().text_lg().font_semibold().child(crate::APP_NAME))
                        .child(version),
                )
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(DESCRIPTION),
                ),
        )
}

fn about_project(cx: &App) -> Div {
    let links = h_flex()
        .gap_5()
        .child(outside_link("open-repository", "Source code", REPOSITORY))
        .child(outside_link("open-issues", "Report an issue", ISSUES));
    let author = h_flex()
        .gap_1()
        .text_color(cx.theme().muted_foreground)
        .child("Made by")
        .child(link("open-author", AUTHOR, AUTHOR_PAGE));
    v_flex().gap_1().child(links).child(author)
}

/// Always as high, whatever there is to say.
fn update_card(updates: &Entity<Updates>, cx: &App) -> Div {
    let state = updates.read(cx);
    let theme = cx.theme();
    let is_checking = state.is_checking();
    let last = state
        .checked_at()
        .map(|time| format::ago(time.as_second(), Timestamp::now().as_second()).to_lowercase());
    let (icon, title) = if is_checking {
        let spinner = Spinner::new().color(theme.muted_foreground);
        (spinner.into_any_element(), "Checking for updates…")
    } else if state.available().is_some() {
        let icon = Icon::new(IconName::CircleArrowUp).text_color(theme.success);
        (icon.into_any_element(), "is available")
    } else if state.is_up_to_date() {
        let icon = Icon::new(IconName::CircleCheck).text_color(theme.success);
        (icon.into_any_element(), "Tomis is up to date")
    } else if last.is_some() {
        let icon = Icon::new(IconName::TriangleAlert).text_color(theme.warning);
        (icon.into_any_element(), "Couldn't check for updates")
    } else {
        let icon = Icon::new(IconName::Info).text_color(theme.muted_foreground);
        (icon.into_any_element(), "Not checked for updates yet")
    };
    let version = state.available().filter(|_| !is_checking).map(|version| {
        let label = format!("Tomis {version}");
        link("open-latest-release", label, LATEST_RELEASE)
    });
    let detail: SharedString = match (state.problem(), last) {
        _ if is_checking => "Asking GitHub".into(),
        (Some(problem), _) if state.available().is_some() => {
            format!("Couldn't check again: {problem}").into()
        }
        (Some(problem), _) => problem.clone(),
        (None, Some(last)) => format!("Last checked {last}").into(),
        (None, None) if state.is_automatic() => "Tomis usually does it once a day".into(),
        (None, None) => "Tomis only does it when you ask".into(),
    };
    let text = v_flex()
        .flex_1()
        .min_w_0()
        .child(
            h_flex().h_6().gap_1().children(version).child(
                div()
                    .id("update-status")
                    .test_support()
                    .aria_label(title)
                    .child(title),
            ),
        )
        .child(
            div()
                .id("update-detail")
                .test_support()
                .aria_label(detail.clone())
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(detail.clone())
                // A problem can be too long for the line.
                .when(state.problem().is_some(), |this| {
                    this.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
                }),
        );
    let updates = updates.clone();
    h_flex()
        .gap_3()
        .px_3()
        .py_2()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .child(div().flex_none().child(icon))
        .child(text)
        .child(
            Button::new("check-for-updates")
                .flex_none()
                .outline()
                .small()
                .label("Check for updates")
                .disabled(is_checking)
                .on_click(move |_, _, cx| updates.update(cx, |updates, cx| updates.check(cx))),
        )
}

fn row(label: &'static str, value: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_3()
        .min_h_6()
        .child(
            div()
                .flex_none()
                .w(px(150.))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(h_flex().flex_1().min_w_0().child(value))
}

fn font_row(label: &'static str, id: &'static str, picker: &FontPicker, cx: &App) -> Div {
    let select = Select::new(picker)
        .id(id)
        .accessibility_label(label)
        .search_placeholder("Search fonts")
        .small();
    row(label, select, cx)
}

/// Opens a page in the browser.
fn link(id: &'static str, label: impl Into<SharedString>, page: &'static str) -> Button {
    Button::new(id)
        .link()
        .small()
        // Its text starts where the others do.
        .px_0()
        .label(label)
        .tooltip(page)
        .on_click(move |_, _, cx| cx.open_url(page))
}

/// The same, with an icon that says so.
fn outside_link(id: &'static str, label: &'static str, page: &'static str) -> Div {
    h_flex()
        .gap_1()
        .child(link(id, label, page))
        .child(Icon::new(IconName::ExternalLink).xsmall())
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = Section::ALL.map(|(section, label, icon)| {
            SidebarMenuItem::new(label)
                .icon(Icon::new(icon).size_4())
                .active(self.section == section)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.section = section;
                    cx.notify();
                }))
        });
        let menu = SidebarMenu::new()
            .children(sections)
            .render("settings-sections", window, cx)
            .into_any_element();
        let content = match self.section {
            Section::Appearance => self.appearance(cx),
            Section::General => self.general(cx),
            Section::About => self.about(cx),
        };
        h_flex()
            .items_stretch()
            // The same for every section, so the window doesn't change its size.
            .min_h(px(240.))
            .pt_2()
            .text_sm()
            .child(
                div()
                    .flex_none()
                    .w(px(160.))
                    .pr_4()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(menu),
            )
            .child(content.flex_1().min_w_0().pl_4())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_that_was_removed_stays_picked() {
        let families = ["Lato".to_owned(), "Noto Sans".to_owned()];
        let titles = |current| {
            let choices = font_choices(&families, current).into_iter();
            choices
                .map(|choice| choice.title.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(None), ["Default", "Lato", "Noto Sans"]);
        assert_eq!(titles(Some("Lato")), ["Default", "Lato", "Noto Sans"]);
        assert_eq!(
            titles(Some("Gone")),
            ["Default", "Gone (not available)", "Lato", "Noto Sans"]
        );
    }
}
