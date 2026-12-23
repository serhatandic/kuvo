//! A list a described row opens as a page under its own, to pick several from (Storage's worktrees
//! still in use). The box says each one, which can't be picked and why; what's picked is this
//! app's until its button sends it.

use gpui::{AnyElement, Context, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div, prelude::*, px};
use kuvo_box::settings_pages::{PickItem, Picks, Row as Described, State, file_size};
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconName, ListRow, StyledType as _, TypeSize, small::Checkbox, theme::space};

use super::rows::{Act, At};
use super::{Item, SettingsView, described};
use crate::areas::Reading;

/// The list open, and what's picked in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Picking {
    section: String,
    row: String,
    picked: Vec<String>,
    /// Where the page it was opened from was scrolled to.
    from: gpui::ListOffset,
}

impl Picking {
    pub(super) fn from(self) -> gpui::ListOffset {
        self.from
    }
}

/// What stays under the list: what's picked comes to, and the button that sends it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Foot {
    words: String,
    button: String,
    /// None with nothing picked.
    act: Option<Act>,
}

/// The picked ones still there and still to be picked: one an agent started working in meanwhile
/// isn't.
fn picked<'a>(picks: &'a Picks, chosen: &[String]) -> Vec<&'a PickItem> {
    picks.items.iter().filter(|item| item.can_be_picked() && chosen.contains(&item.id)).collect()
}

fn foot(row: &Described, picks: &Picks, section: &str, chosen: &[String]) -> Foot {
    let on = picked(picks, chosen);
    if on.is_empty() {
        return Foot { words: picks.none.clone(), button: picks.button.clone(), act: None };
    }
    // (What one takes isn't known yet: no total said, never one that leaves it out.)
    let size = on.iter().map(|item| item.value).sum::<Option<u64>>();
    let mut values = serde_json::Map::new();
    values.insert("trees".into(), on.iter().map(|item| item.id.as_str()).collect());
    Foot {
        words: size.map(|size| picks.some.replace("{size}", &file_size(size))).unwrap_or_default(),
        button: picks.button_some.replace("{n}", &on.len().to_string()),
        act: Some(Act::Send { at: At::of(section, row), action: picks.action.clone(), values }),
    }
}

impl SettingsView {
    /// Opens the list the row `row` of the section `section` has.
    pub(super) fn open_picks(&mut self, row: String, cx: &mut Context<Self>) {
        let Some(section) = self.pages.iter().find_map(|(section, page)| match page {
            Reading::Ready(page) if page.row(&row).is_some_and(|row| row.pick.is_some()) => Some(section.clone()),
            _ => None,
        }) else { return };
        self.picking = Some(Picking { section, row, picked: Vec::new(), from: self.list.logical_scroll_top() });
        self.focus_picks = true;
        self.rebuild(cx);
        self.list.scroll_to(gpui::ListOffset::default());
    }

    /// Back to the page it was opened from, where that was.
    pub fn close_picks(&mut self, cx: &mut Context<Self>) {
        let Some(picking) = self.picking.take() else { return };
        self.rebuild(cx);
        self.list.scroll_to(picking.from);
        cx.notify();
    }

    /// One picked, or not any more.
    pub fn toggle_pick(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(picking) = &mut self.picking else { return };
        if picking.picked.iter().any(|each| each == id) {
            picking.picked.retain(|each| each != id);
        } else {
            picking.picked.push(id.to_owned());
        }
        self.rebuild(cx);
    }

    /// Sends what's picked, and goes back to the page, which says how it goes.
    pub fn send_picks(&mut self, cx: &mut Context<Self>) {
        let Some(act) = self.picks_foot.as_ref().and_then(|foot| foot.act.clone()) else { return };
        self.close_picks(cx);
        self.act(act, cx);
    }

    /// The list open: its title, what's said under it, and its button (for tests).
    pub fn picks_open(&self) -> Option<(String, String, String)> {
        let title = self.items.iter().find_map(|item| match item {
            Item::PickHead { title, .. } => Some(title.clone()),
            _ => None,
        })?;
        self.picks_foot.as_ref().map(|foot| (title, foot.words.clone(), foot.button.clone()))
    }

    /// The open list's items; none where no list is open, or where the page no longer has it (all
    /// of them were put away): the page itself is drawn then.
    pub(super) fn picking_items(&mut self) -> Option<Vec<Item>> {
        self.picks_foot = None;
        let picking = self.picking.as_ref()?;
        let found = match self.pages.get(&picking.section) {
            Some(Reading::Ready(page)) => page.row(&picking.row).and_then(|row| Some((page.title.clone(), row, row.pick.as_ref()?))),
            _ => None,
        };
        let busy = self.busy.iter().any(|(busy, _)| *busy == described::key(&picking.row));
        let Some((back, row, picks)) = found.filter(|(_, _, picks)| !picks.items.is_empty() && !busy) else {
            self.picking = None;
            return None;
        };
        let count = picks.items.len();
        let mut items = vec![Item::PickHead { back, title: picks.title.clone(), line: picks.line.clone().unwrap_or_default() }];
        items.extend(picks.items.iter().enumerate().map(|(ix, item)| Item::Pick {
            on: item.can_be_picked() && picking.picked.contains(&item.id),
            item: item.clone(),
            first: ix == 0,
            last: ix + 1 == count,
        }));
        self.picks_foot = Some(foot(row, picks, &picking.section, &picking.picked));
        Some(items)
    }

    pub(super) fn pick_head(&self, back: String, title: String, line: String, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .pt(space::S6)
            .pb(space::S5)
            .flex()
            .flex_col()
            .items_start()
            .child(Button::new("picks-back", back).ghost().icon(IconName::ChevronLeft).size(ButtonSize::Small).hanging().on_click(cx.listener(|this, _, _, cx| this.close_picks(cx))))
            .child(div().debug_selector(|| "picks-title".into()).pt(space::S2).text_ui(TypeSize::Title).font_weight(FontWeight::MEDIUM).text_color(c.text).child(title))
            .when(!line.is_empty(), |d| d.child(div().pt(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).child(line)))
            .into_any_element()
    }

    pub(super) fn pick_row(&self, item: PickItem, on: bool, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = format!("pick-{}", item.id);
        let can = item.can_be_picked();
        // (One at work has its light where the others have their box: there's nothing to tick.)
        let mark = if item.state == Some(State::Going) {
            div().size(px(16.)).flex().items_center().justify_center().child(kuvo_ui::StatusDot::new(c.success).size(kuvo_ui::DotSize::Large)).into_any_element()
        } else {
            Checkbox::new(gpui::SharedString::from(format!("{key}-box")), on).disabled(!can).into_any_element()
        };
        let row = ListRow::new(gpui::SharedString::from(key.clone()), item.title)
            .selector(key)
            .in_card(first, last)
            .spacing(kuvo_ui::RowSpacing::Dense)
            .start_slot(mark)
            .description(item.line.unwrap_or_default())
            .when_some(item.aside, |row, aside| row.end_slot(div().flex_none().text_ui(TypeSize::Body).text_color(c.text_muted).child(aside)))
            .when(item.measuring, |row| row.end_slot(kuvo_ui::LoadingWords::new(format!("pick-{}-measuring", item.id), "Measuring")));
        if can {
            let id = item.id;
            row.tab_stop().on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(&id, cx))).into_any_element()
        } else {
            row.into_any_element()
        }
    }

    /// Under the list, always in sight however long it is.
    pub(super) fn picks_foot(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let foot = self.picks_foot.clone()?;
        Some(
            div()
                .flex_none()
                .w_full()
                .border_t_1()
                .border_color(c.border)
                .flex()
                .justify_center()
                .px(space::S8)
                .child(
                    div()
                        .debug_selector(|| "picks-foot".into())
                        .w_full()
                        .max_w(px(width))
                        .py(space::S3)
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(foot.words))
                        .child(Button::new("picks-send", foot.button).primary().disabled(foot.act.is_none()).on_click(cx.listener(|this, _, _, cx| this.send_picks(cx)))),
                )
                .into_any_element(),
        )
    }
}
