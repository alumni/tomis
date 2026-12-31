//! The window for the settings, which also tells about the app.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::sidebar::{SidebarItem as _, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IndexPath, Selectable as _, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, Render, SharedString, Task, TestSupportExt as _, WeakEntity, Window,
    div, img, px,
};

use super::Workspace;
use super::choice::Choice;
use crate::assets::LARGE_APP_ICON;
use crate::fonts::Fonts;
use crate::settings::{FontSettings, ThemeModeChoice};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const ISSUES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues");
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
    About,
}

impl Section {
    const ALL: [(Self, &'static str, IconName); 2] = [
        (Self::Appearance, "Appearance", IconName::Palette),
        (Self::About, "About", IconName::Info),
    ];
}

/// `None` is the font that's used if none was picked.
type FontChoice = Choice<Option<String>>;
type FontPicker = Entity<SelectState<SearchableVec<FontChoice>>>;

struct SettingsView {
    section: Section,
    workspace: WeakEntity<Workspace>,
    application_font: FontPicker,
    monospace_font: FontPicker,
    _finding_fonts: Task<()>,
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
        Self {
            section: Section::Appearance,
            workspace: workspace.downgrade(),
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
            _finding_fonts: finding_fonts,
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

fn about(cx: &App) -> Div {
    let version = div()
        .id("about-version")
        .test_support()
        .aria_label(format!("Version {VERSION}"))
        // Puts it on one line with the name, which is larger.
        .pb_0p5()
        .text_color(cx.theme().muted_foreground)
        .child(VERSION);
    let repository = REPOSITORY.trim_start_matches("https://");
    let app = h_flex()
        .gap_3()
        // The icon has a margin of its own.
        .ml(px(-4.))
        .child(img(LARGE_APP_ICON).flex_none().size_16())
        .child(
            h_flex()
                .items_end()
                .gap_2()
                .child(div().text_lg().font_semibold().child(crate::APP_NAME))
                .child(version),
        );
    page()
        .child(app)
        .child(row(
            "Source code",
            link("open-repository", repository, REPOSITORY),
            cx,
        ))
        .child(row(
            "Feedback",
            link("open-issues", "Issues on GitHub", ISSUES),
            cx,
        ))
        .child(row("Author", link("open-author", AUTHOR, AUTHOR_PAGE), cx))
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
            Section::About => about(cx),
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
