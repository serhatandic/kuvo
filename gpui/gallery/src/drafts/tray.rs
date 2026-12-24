//! Tray studies, with fixed examples. Run the gallery shots binary with `-- tray`.
//! The system draws the real menus. These use the gallery's menus to show the content.
use std::path::Path;

use gpui::{
    App, AppContext as _, Context, Div, Entity, HeadlessAppContext, IntoElement, ParentElement, Render, Styled, Window,
    div, img, px, size,
};
use kuvo_ui::{
    ActiveTheme, Appearance, CouldntLoad, DotSize, Dropdown, Icon, IconName, IconSize, ListHeader, ListRow,
    LoadingLabel, StatusDot, StyledType, Theme, TypeSize,
    icon::kuvo_mark,
    menu::{Menu, MenuEntry},
    small::Switch,
    theme::space,
};

#[derive(Clone, Copy)]
enum Sheet {
    Marks,
    Menus,
    General,
}

pub fn shots(cx: &mut HeadlessAppContext, out: &Path) -> anyhow::Result<()> {
    for (sheet, slug, width, height) in [
        (Sheet::Marks, "states", 824., 556.),
        (Sheet::Menus, "menus", 824., 530.),
        (Sheet::General, "general", 680., 1060.),
    ] {
        for look in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(look, cx));
            let window = cx.open_window(size(px(width), px(height)), |_, cx| cx.new(|cx| Study::new(sheet, cx)))?;
            let any = window.into();
            cx.run_until_parked();
            if matches!(sheet, Sheet::General) {
                // Match the gallery's States page. LoadingLabel hides short reads.
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            let name = format!("tray-{slug}-{}.png", look.slug());
            cx.capture_screenshot(any)?.save(out.join(&name))?;
            println!("{name}");
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}

struct Study {
    sheet: Sheet,
    menus: Vec<Entity<Menu>>,
}

impl Study {
    fn new(sheet: Sheet, cx: &mut App) -> Self {
        let menus = match sheet {
            Sheet::Menus => [true, false].into_iter().map(|windows| cx.new(|cx| active(cx, windows)))
                .collect(),
            Sheet::Marks => [
                "Nothing at work on your computers",
                "Reaching Studio…",
                "Can’t reach Kuvo. Reconnecting…",
            ]
            .into_iter()
            .map(|line| {
                cx.new(|cx| {
                    Menu::new(cx)
                        .width(px(240.))
                        .header(line)
                        .separator()
                        .entry(MenuEntry::new("Open Kuvo"))
                })
            })
            .collect(),
            Sheet::General => vec![],
        };
        Self { sheet, menus }
    }
}

impl Render for Study {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, body) = match self.sheet {
            Sheet::Marks => ("Kuvo in the tray", marks(&self.menus, cx)),
            Sheet::Menus => ("Opening a session", menus(&self.menus, cx)),
            Sheet::General => ("Settings › General", general(cx)),
        };
        let c = &cx.theme().colors;
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(space::S8)
            .bg(c.background)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(div().text_ui(TypeSize::Title).medium().child(title))
            .child(body)
    }
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    Working,
    Waiting,
    Offline,
}

// Keep the whole badge inside the shell's icon rectangle.
fn mark(state: State, windows: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let c = &theme.colors;
    let edge = if windows { IconSize::Medium } else { IconSize::XLarge }.pixels();
    let mut badge = div().absolute().right_0().flex();
    let dot = match state {
        State::Idle => None,
        State::Working => Some(StatusDot::new(c.success)),
        State::Waiting => Some(StatusDot::new(c.warning)),
        State::Offline => Some(StatusDot::new(c.text_muted).hollow()),
    };
    badge = if matches!(state, State::Waiting) {
        badge.top_0()
    } else {
        badge.bottom_0()
    };
    let diameter = if windows { DotSize::Small } else { DotSize::Large };
    div()
        .relative()
        .flex_none()
        .size(edge)
        .child(
            img(kuvo_mark(theme.appearance))
                .size(edge)
                .opacity(if matches!(state, State::Offline) { 0.45 } else { 1. }),
        )
        .children(dot.map(|dot| badge.child(dot.size(diameter).cut(c.surface, px(1.)))))
}

fn caption(label: &'static str, cx: &App) -> Div {
    div()
        .text_ui(TypeSize::Small)
        .text_color(cx.theme().colors.text_muted)
        .child(label)
}

// Sample the right end of each taskbar, at 100% scale.
fn strip(state: State, windows: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let clock = div()
        .flex()
        .flex_col()
        .items_end()
        .text_ui(TypeSize::Caption)
        .child("14:32")
        .children(windows.then_some("19/12/2026"));
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(space::S3)
        .px(space::S3)
        .h(if windows { px(48.) } else { space::S10 })
        .border_t_1()
        .border_color(c.border)
        .bg(c.surface)
        .children(windows.then(|| Icon::new(IconName::ChevronUp).color(c.text)))
        .child(mark(state, windows, cx))
        .child(Icon::new(IconName::Globe).size(IconSize::Medium).color(c.text))
        .child(clock)
        .children((!windows).then(|| Icon::new(IconName::Bell).color(c.text)))
}

fn marks(samples: &[Entity<Menu>], cx: &App) -> Div {
    let mut page = div().flex().flex_col();
    for (windows, label) in [(true, "Windows 11  ·  16 px"), (false, "Linux  ·  22 px")] {
        page = page.child(ListHeader::new(label, label)).child(
            div().flex().gap(space::S3).children(
                [
                    ("Idle", State::Idle),
                    ("Working", State::Working),
                    ("Needs you", State::Waiting),
                    ("Offline", State::Offline),
                ]
                .into_iter()
                .map(|(name, state)| {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(space::S2)
                        .child(strip(state, windows, cx))
                        .child(caption(name, cx))
                }),
            ),
        );
    }
    page.child(ListHeader::new("quiet", "When there’s no session list"))
        .child(
            div()
                .flex()
                .gap(space::S5)
                .items_start()
                .children(samples.iter().cloned()),
        )
        .child(div().mt(space::S8).child(caption(
            "If a session needs you while others work, the upper dot takes priority.",
            cx,
        )))
}

fn active(cx: &mut Context<Menu>, windows: bool) -> Menu {
    let entry = |title: &'static str, detail: &'static str, icon| {
        if windows {
            MenuEntry::new(title).detail(detail).icon(icon)
        } else {
            MenuEntry::new(format!("{title}  ·  {detail}"))
        }
    };
    let menu = Menu::new(cx).width(px(364.)).header("Needs you")
            .entry(entry("Approve the new sign-in screen", "Studio", IconName::Hand))
            .separator()
            .header("2 at work")
            .entry(entry("Fix the calendar sync", "Laptop", IconName::Activity))
            .entry(entry("Run the import tests", "Studio", IconName::Activity));
    menu.separator()
        .header("Workshop is away")
        .header("Work account · 72% left · Resets at 16:00")
        .separator()
        .entry(if windows {
            MenuEntry::new("Open Kuvo").icon(IconName::Windows)
        } else {
            MenuEntry::new("Open Kuvo")
        })
}

fn menus(samples: &[Entity<Menu>], cx: &App) -> Div {
    let mut page = div().flex().flex_col();
    for (pair, title) in samples.chunks_exact(2).zip(["Needs you first"]) {
        page = page
            .child(ListHeader::new(title, title))
            .child(
                div()
                    .flex()
                    .gap(space::S8)
                    .children(pair.iter().enumerate().map(|(i, menu)| {
                        let windows = i == 0;
                        let platform = if windows {
                            "Windows 11    ·    Right-click"
                        } else {
                            "Linux    ·    Tray menu"
                        };
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap(space::S3)
                            .child(caption(platform, cx))
                            .child(div().flex().flex_col().flex_grow_1().justify_end().child(menu.clone()))
                            .child(strip(State::Waiting, windows, cx))
                    })),
            );
    }
    page
}

fn general(cx: &App) -> Div {
    let setting = |id: usize, title, words, on| {
        ListRow::new(id, title)
            .description(words)
            .in_card(true, true)
            .end_slot(Switch::new(("switch", id), on))
    };
    div()
        .flex()
        .flex_col()
        .child(caption("Windows 11", cx).mt(space::S4))
        .child(ListHeader::new("opening", "Opening"))
        .child(
            ListRow::new("editor", "Open code and text in")
                .in_card(true, false)
                .description("From Files, for a file on this computer.")
                .end_slot(Dropdown::new("editor-pick", "Default text editor")),
        )
        .child(
            ListRow::new("panel", "Side panel starts with")
                .in_card(false, true)
                .description("When the side panel opens.")
                .end_slot(Dropdown::new("panel-pick", "Files")),
        )
        .child(ListHeader::new("here", "On this computer"))
        .child(setting(
            0,
            "Show in tray",
            "See when agents need you. Look under the taskbar arrow if Kuvo is hidden.",
            true,
        ))
        .child(ListHeader::new("mac", "On this Mac"))
        .child(setting(
            1,
            "Show in menu bar",
            "See when agents need you, even with the app closed.",
            false,
        ))
        .child(ListHeader::new("linux", "Linux"))
        .child(setting(
            2,
            "Show in tray",
            "See when agents need you, even with the app closed.",
            true,
        ))
        .child(ListHeader::new("missing", "Linux without a tray"))
        .child(
            ListRow::new("gnome", "Show in tray")
                .in_card(true, true)
                .description("No tray is available. On GNOME, enable AppIndicator support.")
                .end_slot(Switch::new("no-host", true).disabled(true)),
        )
        .child(ListHeader::new("unknown", "While checking the setting"))
        .child(
            ListRow::new("checking", "Show in tray")
                .in_card(true, true)
                .end_slot(LoadingLabel::new("reading", "Checking…").dense()),
        )
        .child(
            div().mt(space::S3).child(
                CouldntLoad::new("failed", "Can’t reach Kuvo to check the tray setting.")
                    .in_card(true, true)
                    .on_retry(|_, _, _| {}),
            ),
        )
}
