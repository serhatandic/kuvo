//! The New tab page: a search for the folder's files or a page to open, and the tools to open as
//! tabs, each a tile. A tile shows only where its tool works for this conversation.

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_ui::{ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize, theme::{radius, space}};

use super::{Kind, Place, SidePanel};

/// A tool the page offers.
struct Tile {
    id: &'static str,
    icon: IconName,
    label: &'static str,
    kind: Kind,
}

/// The tools this conversation can open.
/// `computer`: the box of the computer the conversation runs on, wherever this window is (#5098).
fn tiles(panel: &SidePanel, computer: &BoxClient, place: Option<&Place>) -> Vec<Tile> {
    let mut tiles = Vec::new();
    // (A side chat starts on the conversation's computer: one that has them.)
    if panel.session().is_some() && computer.gate().has(kuvo_box::side_chats::SIDE_CHATS) {
        tiles.push(Tile { id: "tile-side-chat", icon: IconName::Message, label: "Side chat", kind: Kind::SideChat(None) });
    }
    // A terminal on the conversation's computer: another computer's over the relay, this Mac's
    // where its box passes terminals to the app.
    if !computer.here() || computer.gate().has("pty.socket") {
        tiles.push(Tile { id: "tile-terminal", icon: IconName::TerminalWindow, label: "Terminal", kind: Kind::Terminal(0) });
    }
    // That computer's browser, the one its agents use, where its box can show it live (a
    // machine's; a Mac's box doesn't list it until it has a browser of its own, #693).
    if computer.advertises(kuvo_box::browser_view::FEATURE) {
        tiles.push(Tile { id: "tile-browser", icon: IconName::Globe, label: "Browser", kind: Kind::Browser(0) });
    }
    if place.is_some() {
        tiles.push(Tile { id: "tile-files", icon: IconName::Folder, label: "Files", kind: Kind::Files });
    }
    tiles
}

pub(super) fn render(panel: &SidePanel, computer: &BoxClient, place: Option<&Place>, _window: &mut Window, cx: &mut Context<SidePanel>) -> AnyElement {
    let theme = cx.theme().clone();
    let c = &theme.colors;
    let (tile_fill, tile_hover, tile_edge) = (c.element, c.selected, c.border);
    let search = kuvo_ui::SearchField::new("new-tab-search", &panel.search);

    let tiles = tiles(panel, computer, place);
    // A true grid: two equal columns, the same gap across and down, and a lone tile on the last
    // row keeping its column's width.
    let rows: Vec<AnyElement> = tiles
        .iter()
        .map(|tile| {
            let kind = tile.kind.clone();
            let id = tile.id;
            div()
                .id(SharedString::from(id))
                .debug_selector(move || id.into())
                .min_w_0()
                .h(px(86.))
                .p(space::S3)
                .rounded(radius::POPOVER)
                .bg(tile_fill)
                .border_1()
                .border_color(tile_edge)
                .cursor_pointer()
                .hover(move |s| s.bg(tile_hover))
                .on_click(cx.listener(move |this, _, _, cx| this.replace_active(kind.clone(), cx)))
                .flex()
                .flex_col()
                .justify_between()
                .child(Icon::new(tile.icon).size(IconSize::Medium).color(c.icon_on))
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(tile.label))
                .into_any_element()
        })
        .collect();

    div()
        .id("new-tab")
        .debug_selector(|| "new-tab".into())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(120.))
        .pb(space::S6)
        .px(space::S5)
        .child(
            div()
                .w_full()
                .max_w(px(436.))
                .flex()
                .flex_col()
                .when(place.is_some(), |d| d.child(search))
                .children(found(panel, cx))
                .when(panel.found().is_none() && !rows.is_empty(), |d| {
                    // (Its label over the tiles' edge, as a sidebar's is over its rows' icons.)
                    d.child(div().when(place.is_some(), |d| d.mt(space::S4)).ml(-space::S2).mb(space::S1).child(kuvo_ui::SectionHeader::new("new-tab-open", "Open")))
                        .child(div().debug_selector(|| "new-tab-tiles".into()).w_full().grid().grid_cols(2).gap(space::S2).children(rows))
                }),
        )
        .into_any_element()
}

/// What the search found: each file with the folder it's in, best first; or that it found none, or
/// couldn't search.
fn found(panel: &SidePanel, cx: &mut Context<SidePanel>) -> Option<AnyElement> {
    let (query, found) = panel.found()?.clone();
    let note = |state: AnyElement| div().mt(space::S4).child(state).into_any_element();
    Some(match found {
        super::Load::Loading => div().mt(space::S4).px(space::S2).child(kuvo_ui::small::LoadingLabel::new("new-tab-finding", "Finding…").compact()).into_any_element(),
        // (Its computer wakes: searched once it's up.)
        super::Load::Failed(_) if panel.is_coming(cx) => {
            let words = panel.waking.as_ref().and_then(|(waking, ..)| waking.read(cx).wake()).map_or_else(|| "Finding…".into(), |wake| wake.message.clone());
            div().mt(space::S4).px(space::S2).child(kuvo_ui::small::LoadingLabel::new("new-tab-finding", words).compact()).into_any_element()
        }
        super::Load::Failed(why) => note(kuvo_ui::CouldntLoad::new("new-tab-find-failed", format!("Couldn’t search: {why}")).dense().into_any_element()),
        super::Load::Ready(found) if found.files.is_empty() => note(kuvo_ui::Empty::new("new-tab-found-none", format!("No files match “{query}”.")).dense().into_any_element()),
        // Each file found, a pick list in the tab: its name, the folder it's in after it.
        super::Load::Ready(found) => div()
            .mt(space::S3)
            .child(
                kuvo_ui::PickerList::new("new-tab-found")
                    .inline()
                    // (Room for all twelve at any text size: the tab scrolls, not the list.)
                    .max_height(px(480.))
                    .items(found.files.iter().take(12).map(|file| {
                        let path = file.path.clone();
                        kuvo_ui::PickerItem::new(format!("new-tab-found-{}", file.path), file.name.clone())
                            .leading_icon(IconName::File)
                            // (Cut in its middle, as a path is, so the folder it's in shows.)
                            .detail(kuvo_ui::middle_cut(&file.folder, 32))
                            .on_click(cx.listener(move |this, _, _, cx| this.replace_active(Kind::File(path.clone()), cx)))
                    })),
            )
            .into_any_element(),
    })
}
