//! Vault item access studies. Run the gallery shots binary with `-- vault-access`.
//! Fixed examples only. The computer supplies the outcome of overlapping permissions,
//! including what would still apply after removing a row.
use std::path::Path;

use gpui::{
    App, AppContext as _, Context, Div, Entity, HeadlessAppContext, IntoElement, ParentElement, Render, Styled, Window,
    canvas, div, px, size,
};
use kuvo_ui::{
    ActiveTheme, Appearance, AvatarFrame, AvatarSize, Button, ButtonSize, Card, ColumnAlign, ColumnRowHeight, Dropdown,
    Icon, IconName, IconSize, ListRow, Modal, ModalWidth, Notice, PickerItem, PickerList, RowSpacing, SearchField,
    StyledType, TextField, Theme, Tone, TypeSize,
    anchor::{Placement, Popover},
    backdrop::backdrop,
    bot::{Motion, Shape, State, paint_bot, seed_of},
    column, column_row, column_row_of,
    menu::{Menu, MenuEntry},
    option_card::radio,
    small::Checkbox,
    theme::space,
};

#[derive(Clone, Copy, PartialEq)]
enum Scene {
    List,
    Add,
    Change,
    Paused,
    Directory,
}

pub fn shots(cx: &mut HeadlessAppContext, out: &Path) -> anyhow::Result<()> {
    // Show the open permission menu at the end of its entry animation.
    let previous_motion = cx.update(|cx| {
        let previous = cx.reduce_motion();
        cx.set_reduce_motion(true);
        previous
    });
    for (scene, slug, width, height) in [
        (Scene::List, "a", 660., 520.),
        (Scene::Add, "a-add", 660., 560.),
        (Scene::Change, "a-change", 660., 590.),
        (Scene::Paused, "a-paused", 660., 700.),
        (Scene::Directory, "b", 740., 710.),
    ] {
        for look in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(look, cx));
            let window = cx.open_window(size(px(width), px(height)), |_, cx| {
                let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Find a bot or group…"));
                let menu = (scene == Scene::Change).then(|| {
                    cx.new(|cx| {
                        Menu::new(cx)
                            .width(px(212.))
                            .entry(MenuEntry::new(ASK))
                            .entry(MenuEntry::new(OWN).checked(true))
                            .separator()
                            .entry(MenuEntry::new("Use group setting").description("My bots · Ask each time"))
                    })
                });
                cx.new(|_| Study { scene, search, menu })
            })?;
            let any = window.into();
            cx.run_until_parked();
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            let name = format!("vault-{slug}-{}.png", look.slug());
            cx.capture_screenshot(any)?.save(out.join(&name))?;
            println!("{name}");
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    cx.update(|cx| cx.set_reduce_motion(previous_motion));
    Ok(())
}

struct Study {
    scene: Scene,
    search: Entity<TextField>,
    menu: Option<Entity<Menu>>,
}

#[derive(Clone, Copy)]
struct Bot(&'static str, Shape, &'static str);

const FOREMAN: Bot = Bot("Kuvo Foreman", Shape::Squircle, "indigo");
const VPS: Bot = Bot("VPS Manager", Shape::Dome, "mint");
const WATCHMAN: Bot = Bot("Kuvo Watchman", Shape::Round, "amber");
const GROWTH: Bot = Bot("Growth", Shape::Bloom, "pink");
const BOXBOT: Bot = Bot("boxbot", Shape::Loaf, "sky");
const ASK: &str = "Ask each time";
const OWN: &str = "Without asking";

fn face(Bot(name, shape, color): Bot) -> impl IntoElement {
    let size = AvatarSize::Medium.pixels();
    let pose = Motion::settled_in(seed_of(name), "calm", State::Idle).pose(f32::from(size));
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| paint_bot(bounds, shape, color, &pose, &cx.theme().colors.art.bot, window),
    )
    .size(size)
}

fn mark(icon: IconName, cx: &App) -> AvatarFrame {
    AvatarFrame::new(AvatarSize::Medium).child(Icon::new(icon).size(IconSize::Large).color(cx.theme().colors.icon_on))
}

fn sheet(cx: &App) -> Modal {
    Modal::new("access")
        .bars()
        .width(ModalWidth::Wide)
        .head(
            AvatarFrame::new(AvatarSize::Card).edge().child(
                Icon::new(IconName::Key)
                    .size(IconSize::Card)
                    .color(cx.theme().colors.icon_on),
            ),
        )
        .title("Who can use CREEM_TEST_API_KEY?")
        .description("Agents with access can read this key.")
        .close("close", |_, _, _| {})
}

impl Render for Study {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let paused = self.scene == Scene::Paused;
        let modal = if self.scene == Scene::Add {
            add(&self.search, cx)
        } else {
            let page = if self.scene == Scene::Directory {
                directory(cx)
            } else {
                list(paused, self.menu.as_ref(), cx)
            };
            page.footer_start(Checkbox::new("pause", paused).label("Pause access for all agents"))
                .button(Button::new("cancel", "Cancel"))
                .button(Button::new("save", "Save").primary())
        };
        let c = &cx.theme().colors;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(c.background)
            .text_color(c.text)
            .text_ui(TypeSize::Small)
            .child(backdrop())
            .child(div().absolute().inset_0().bg(c.scrim))
            .child(modal)
    }
}

// A. A list of existing permissions. The dropdown also offers to remove the
// entry and names the resulting access. Projects appear after a project grant.
fn list(paused: bool, menu: Option<&Entity<Menu>>, cx: &App) -> Modal {
    let mut page = sheet(cx);
    let group = paused || menu.is_some();
    let heading = if paused {
        page = page.child(
            Notice::inline("paused", Tone::Warning, "Agent access is paused")
                .detail("Offline computers pause when they reconnect."),
        );
        "When you resume access"
    } else if group {
        "All my bots and one project"
    } else {
        "Only these bots and projects"
    };
    let title = div()
        .flex()
        .items_center()
        .justify_between()
        .child(div().text_ui(TypeSize::Body).medium().child(heading))
        .child(
            Button::new("add", "Add a bot or group…")
                .icon(IconName::Plus)
                .size(ButtonSize::Row),
        );
    let row = |id: &'static str, name: &'static str, mode: &'static str| {
        let open = id == "foreman" && menu.is_some();
        let mut trigger = div().relative().child(
            Dropdown::new(format!("{id}-mode"), mode)
                .chip()
                .min_width(px(150.))
                .open(open),
        );
        if let Some(menu) = menu.filter(|_| open) {
            trigger = trigger.child(Popover::new("change", Placement::below().align_end(), menu.clone()));
        }
        ListRow::new(id, name).spacing(RowSpacing::Dense).end_slot(trigger)
    };
    let mut rows = div().flex().flex_col();
    if group {
        rows = rows.child(
            row("bots", "My bots", ASK)
                .start_slot(mark(IconName::Bots, cx))
                .in_card(true, false),
        );
    }
    rows = rows
        .child(
            row("foreman", FOREMAN.0, OWN)
                .start_slot(face(FOREMAN))
                .description("Must ask in kuvo-web")
                .in_card(!group, false),
        )
        .child(row("vps", VPS.0, ASK).start_slot(face(VPS)).in_card(false, false))
        .child(
            row("project", "Agents in kuvo-web", ASK)
                .start_slot(mark(IconName::Folder, cx))
                .description("~/Projects/kuvo-web · mini-local")
                .in_card(false, !paused),
        );
    if paused {
        rows = rows.child(
            ListRow::new("remote", "Agents in kuvo-ai")
                .spacing(RowSpacing::Dense)
                .start_slot(mark(IconName::Folder, cx))
                .description("Change on hetzner · /srv/kuvo-ai")
                .end_slot(
                    Dropdown::new("remote-mode", OWN)
                        .chip()
                        .min_width(px(150.))
                        .disabled(true),
                )
                .in_card(false, true),
        );
    }
    page.child(div().flex().flex_col().gap(space::S2).child(title).child(rows))
}

fn add(search: &Entity<TextField>, cx: &App) -> Modal {
    let item = |bot: Bot| PickerItem::new(bot.0, bot.0).leading(face(bot)).on_click(|_, _, _| {});
    let choices = [
        item(BOXBOT).header("Bots"),
        item(GROWTH),
        item(WATCHMAN).checked(true),
        PickerItem::new("bots", "My bots")
            .header("Groups")
            .leading(mark(IconName::Bots, cx))
            .detail("Includes future bots")
            .on_click(|_, _, _| {}),
        PickerItem::new("all", "Every agent")
            .leading(mark(IconName::Globe, cx))
            .detail("Includes all bots and projects")
            .on_click(|_, _, _| {}),
    ];
    sheet(cx)
        .title("Add access to CREEM_TEST_API_KEY")
        .description("Agents with access can read this key.")
        .child(
            PickerList::new("add-to")
                .inline()
                .search(SearchField::new("search", search))
                .items(choices)
                .highlighted(Some(2))
                .max_height(px(310.)),
        )
        .footer_start(Dropdown::new("mode", ASK))
        .button(Button::new("back", "Back"))
        .button(Button::new("add", "Add").primary())
}

// B. Compare the entire roster in one pass. The first column clears the
// individual choice. Show the inherited result beside each affected bot.
fn directory(cx: &App) -> Modal {
    let c = &cx.theme().colors;
    let default = |id: &'static str, title: &'static str, value: &'static str| {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(div().medium().child(title))
            .child(Dropdown::new(id, value).full_width())
    };
    let defaults = div()
        .flex()
        .gap(space::S4)
        .child(default("all", "Default for all agents", "No access"))
        .child(default("bots", "Default for my bots", "Same as all agents"));
    let cell = || column(px(106.), ColumnAlign::Center);
    let heading = column_row()
        .text_color(c.text_muted)
        .child(div().flex_1().child("Bots and projects"))
        .children(["Use default", ASK, OWN].map(|label| cell().child(label)));
    let choices =
        |line: Div, selected: usize| line.children([0, 1, 2].map(|i| cell().child(radio(i == selected, c.accent, cx))));
    let name = |name: &'static str, detail: &'static str| {
        let mut words = div().flex_1().flex().flex_col().child(div().medium().child(name));
        if !detail.is_empty() {
            words = words.child(div().text_color(c.text_muted).text_ui(TypeSize::Caption).child(detail));
        }
        words
    };
    let bot = |bot: Bot, selected, detail: &'static str| {
        let height = if detail.is_empty() {
            ColumnRowHeight::Tall
        } else {
            ColumnRowHeight::Large
        };
        choices(
            column_row_of(height).child(face(bot)).child(name(bot.0, detail)),
            selected,
        )
    };
    let table = Card::new()
        .flush_with_inset(space::S3)
        .child(heading)
        .child(bot(FOREMAN, 2, "Must ask in kuvo-web"))
        .child(bot(VPS, 1, ""))
        .child(bot(WATCHMAN, 0, "Only in kuvo-web"))
        .child(bot(GROWTH, 0, "Only in kuvo-web"))
        .child(bot(BOXBOT, 0, "Only in kuvo-web"))
        .child(choices(
            column_row_of(ColumnRowHeight::Large)
                .child(mark(IconName::Folder, cx))
                .child(name("Agents in kuvo-web", "~/Projects/kuvo-web · mini-local")),
            1,
        ));
    sheet(cx).w(px(640.)).child(defaults).child(table)
}
