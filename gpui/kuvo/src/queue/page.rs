//! Drawing the Work Queue's main view: the list's head (the search, the statuses as chips, the
//! filters as chips to take off, and a line saying what narrows it), its items as rows in raised cards under each status, an item's page with its
//! chips, and the sheets over them (a new item, an item rewritten, a label made, changed, removed).

use kuvo_ui::anchor::{Placement, Popover};
use kuvo_ui::motion::{MotionExt as _, Direction};
use gpui::{
    AnyElement, App, AppContext as _, Context, Focusable as _, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, anchored, deferred,
    div, list, point, prelude::FluentBuilder as _, px,
};
use kuvo_box::work_queue::{Item, ItemChange};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu, Tooltip},
    small::{Chip, FilterChip, Switch, spinner},
    theme::{APCA_FAINT, ensure_minimum_contrast, radius, space},
};

use super::{attachments, editor};
use super::marks::{label_chip, label_dot, no_priority_mark, priority_mark, status_mark, who_mark};
use super::{Act, DELETED, Field, NORMAL, QueueView, Row, Scope, Sheet, Shown, Target, source_name};
use crate::areas::look_tint;
use crate::time;

/// A lane band's height, and a row's highlight: one each, folded or open.
const BAND: f32 = 40.;
const ROW: f32 = 40.;
/// The gap above each band and each row: a row's highlight sits inset by it, as far from the band
/// or row above as from the one below.
const GAP: gpui::Pixels = space::S1;
/// The gap between the status pills, whatever is between them.
const GAP_PILLS: gpui::Pixels = space::S2;

/// A priority mark's place: the first column; what it draws (dashes or bars) is 12 wide, inset 2.
const MARK: f32 = 16.;
const MARK_INSET: f32 = 2.;

/// Where a sub-item sits in its parent's run: how deep, whether it's the first under the parent
/// and whether another follows it; and, for each parent further up, whether that one's line runs
/// on past it (to a sub-item of theirs further down). `subs`: whether its own sub-items are
/// folded, where it has any listed under it.
#[derive(Clone)]
struct Tree {
    depth: u8,
    first: bool,
    more: bool,
    through: Vec<u8>,
    subs: Option<bool>,
}

/// What names an item (`#243`, `website#318`): one width on every row, the widest number's, so
/// each sits right by its status and statuses and titles start at the same place; never wider than
/// this (less in a narrow window), a longer name ending in "…".
const NUMBER: f32 = 96.;
const NUMBER_NARROW: f32 = 64.;
/// A link mark before an issue's own name, and its gap.
const LINK_MARK: f32 = 16. + 4.;

/// Where a row's first column starts, and how much further in a sub-item's does: its parent's
/// line runs down from under the parent's first column and turns in just before the sub-item's.
const LEAD: gpui::Pixels = space::S3;
const STEP: gpui::Pixels = space::S6;
/// The widest the page's cards grow.
const PAGE_WIDTH: f32 = 880.;

/// A window narrower than this shows less on a row (one label).
const NARROW: f32 = 900.;

/// A column as wide as the page's cards, in the middle.
fn column(body: impl IntoElement) -> gpui::Div {
    div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(body))
}

/// A quiet icon to press: a menu's trigger.
fn icon_trigger(id: &str, icon: IconName, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    let (selector, hover) = (id.to_owned(), c.hover);
    div()
        .id(SharedString::from(id.to_owned()))
        .debug_selector(move || selector)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(radius::NAV)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(Icon::new(icon).color(c.icon))
}

/// What names an item where its number would be: `#243`, or an issue's own name beside a link mark,
/// in a column of one width on every row (a long name ends in "…" and shows whole on hover).
fn label(item: &Item, width: f32, faint: Hsla, hover_faint: Hsla, row_group: SharedString) -> AnyElement {
    // (Set to the right: each sits right by its status, the column's room before the shorter ones.)
    let column = div().flex_none().w(px(width)).flex().items_center().justify_end().overflow_hidden();
    // (One the main hasn't taken yet says so where its number will be.)
    let waiting = item.waiting_for.as_ref().map(|main| format!("Waiting for {main}"));
    let Some(words) = item.label().or(waiting) else { return column.into_any_element() };
    let gone = item.seen.as_ref().is_some_and(|seen| seen.gone);
    let (full, selector) = (words.clone(), format!("item-{}-number", item.id));
    let words_selector = format!("{selector}-words");
    column
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .gap(space::S1)
        .text_ui(TypeSize::Caption)
        .text_color(faint)
        .when(hover_faint != faint, |d| d.group_hover(row_group, move |s| s.text_color(hover_faint)))
        .when(item.source.is_some(), |d| d.child(div().flex_none().child(Icon::new(IconName::Link).color(faint))).when(gone, |d| d.opacity(0.5)))
        .child(div().debug_selector(move || words_selector).min_w_0().truncate().child(words))
        .tooltip(move |_, cx| Tooltip::new(full.clone()).build(cx))
        .into_any_element()
}

/// A thin bar: how far, 0 to 1.
fn bar(value: f64, width: Option<f32>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let share = value.clamp(0., 1.) as f32;
    div()
        .flex_none()
        .when_some(width, |d, width| d.w(px(width)))
        .when(width.is_none(), |d| d.w_full())
        .h(px(4.))
        .rounded(radius::PILL)
        .bg(c.sunken)
        .child(div().h_full().w(gpui::relative(share)).rounded(radius::PILL).bg(c.accent))
        .into_any_element()
}

impl QueueView {
    /// How wide the widest number among the rows is drawn (its link mark too), in the numbers' type.
    fn widest_number(&self, window: &Window, cx: &App) -> f32 {
        let size = TypeSize::Caption.size();
        let font = gpui::font(kuvo_ui::theme::UI_FONT);
        let color = cx.theme().colors.text_faint;
        let widths = self.rows.iter().filter_map(|row| match row {
            Row::Item { item, .. } => item.label().map(|words| (words, item.source.is_some())),
            _ => None,
        });
        widths.map(|(words, link)| {
            let run = gpui::TextRun { len: words.len(), font: font.clone(), color, background_color: None, underline: None, strikethrough: None };
            let width = f32::from(window.text_system().shape_line(words.into(), size, &[run], None).width);
            // (A hair more: the shaped width is the glyphs', and a column exactly that wide may end it in "…".)
            width.ceil() + 1. + if link { LINK_MARK } else { 0. }
        }).fold(0., f32::max)
    }

    /// Whether item `id` is drawn hovered for a shot.
    fn hovered_shot(&self, _id: &str) -> bool {
        #[cfg(feature = "shots")]
        return self.hovered_for_shot.as_deref() == Some(_id);
        #[cfg(not(feature = "shots"))]
        false
    }

    /// Where item `id`'s priority mark is drawn, for a shot to rest the pointer on it.
    #[cfg(feature = "shots")]
    pub fn priority_mark_for_shot(&self, id: &str) -> Option<gpui::Point<gpui::Pixels>> {
        let ix = self.rows.iter().position(|row| matches!(row, Row::Item { item, depth: 0, .. } if item.id == id))?;
        let bounds = self.list.bounds_for_item(ix)?;
        // (Its row starts past the list's side padding, and its mark past the row's lead.)
        Some(gpui::point(bounds.left() + space::S6 + LEAD + px(MARK / 2.), bounds.bottom() - px(ROW / 2.)))
    }

    fn row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(row) = self.rows.get(ix).cloned() else { return div().into_any_element() };
        // (A thin gap above each lane's band but the first, the same folded or open, and above
        // each item: a row's highlight sits inset by it.)
        let gap = (ix > 0 && matches!(row, Row::Group { .. })) || matches!(row, Row::Item { .. });
        let body: AnyElement = match row {
            Row::Group { key, name, count, folded, add } => self.lane_band(key, name, count, folded, add, cx),
            Row::Item { item, depth, deleted, busy, subs } => {
                // (A sub-item's line: from its parent's mark if it's the first under it, and on
                // down past it while another under the same parent follows; a line further up
                // runs on through it the same way.)
                let depth_at = |at: usize| match self.rows.get(at) { Some(Row::Item { depth, .. }) => Some(*depth), _ => None };
                let first = ix.checked_sub(1).and_then(depth_at).is_some_and(|above| above < depth);
                let goes_on = |level: u8| {
                    (ix + 1..self.rows.len()).map_while(depth_at).take_while(|below| *below >= level).any(|below| below == level)
                };
                let more = depth > 0 && goes_on(depth);
                let through = (1..depth).filter(|level| goes_on(*level)).collect();
                self.item_row(*item, Tree { depth, first, more, through, subs }, deleted, busy, cx)
            }
            Row::Empty(words) => {
                let said = format!("queue-empty-{words}");
                div().debug_selector(|| "queue-empty".into()).h(px(160.)).flex().items_center().justify_center().text_center().text_ui(TypeSize::Body).text_color(c.text_muted).child(div().debug_selector(move || said).max_w(px(420.)).child(words)).into_any_element()
            }
            Row::Note { key, words, busy: true } => kuvo_ui::small::LoadingLabel::new(SharedString::from(key), words).into_any_element(),
            Row::Note { key, words, busy: false } => div()
                .debug_selector(move || key)
                .pt(space::S3)
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(div().flex_1().min_w_0().child(words))
                .into_any_element(),
            Row::More { key } => {
                // (In view: the next page of its group is asked for, once this is drawn.)
                let this = cx.entity().downgrade();
                let group = key.clone();
                cx.defer(move |cx| drop(this.update(cx, |this, cx| this.further_down(&group, cx))));
                div().debug_selector(move || format!("queue-more-{key}")).pt(space::S2)
                    .child(kuvo_ui::small::LoadingLabel::new("queue-more", "Loading more…").compact()).into_any_element()
            }
            Row::End => div().h(space::S10).into_any_element(),
        };
        // (Bands and rows run the list's whole width.)
        div().w_full().px(space::S6).when(gap, |d| d.pt(GAP)).child(body).into_any_element()
    }

    /// A lane's band: the full width, faintly tinted, the same folded or open (so nothing above it
    /// moves when it's folded): its chevron, status and name (Deleted's count too), and a + that adds an item in
    /// it. Rows sit right under it.
    fn lane_band(&mut self, key: String, name: String, count: Option<usize>, folded: bool, add: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selector = format!("group-{key}");
        let act = Act::Fold(key.clone());
        let new = Act::NewIn(key.clone());
        let add_selector = format!("group-{key}-add");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .group("lane-band")
            .flex()
            .items_center()
            .gap(space::S2)
            .h(px(BAND))
            .px(space::S3)
            .rounded(radius::NAV)
            .bg(c.card)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx)))
            .child(Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown }).color(c.icon))
            .child(if key == DELETED { Icon::new(IconName::Trash).color(c.icon).into_any_element() } else { status_mark(&key, cx) })
            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(name))
            .children(count.map(|count| {
                let selector = format!("group-{key}-count-{count}");
                div().debug_selector(move || selector).text_ui(TypeSize::Small).text_color(c.text_faint).child(count.to_string())
            }))
            .child(div().flex_1())
            .when(add && !self.client.gate().is_held(), |d| d.child(div().debug_selector(move || add_selector).child(
                Button::icon_only(SharedString::from(format!("lane-add-{key}")), IconName::Plus, "New item here").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.act(new.clone(), cx);
                    })))))
            .into_any_element()
    }

    /// One item in the list, flat under its lane's band, one height: its priority, what names it,
    /// its status and title (a spinner while it's at work); then, in columns that line up row to
    /// row, how many of its sub-items are done, its labels, who it's for, when it's due, and when it
    /// last changed. A sub-item sits under its parent on a thin line. It opens its page.
    fn item_row(&mut self, item: Item, tree: Tree, deleted: bool, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let depth = tree.depth;
        let c = cx.theme().colors.clone();
        let id = item.id.clone();
        let narrow = self.viewport.width < px(NARROW);
        let working = item.at_work().then(|| {
            let selector = format!("item-working-{id}");
            div().debug_selector(move || selector).flex_none().child(spinner(SharedString::from(format!("item-spin-{id}")), IconSize::Nav, c.text_muted))
        });
        let ago = (item.updated.at > 0.).then(|| crate::time::ago(item.removed.as_ref().map_or(item.updated.at, |removed| removed.at), self.now()));
        let (selector, title_selector) = (format!("item-{id}"), format!("item-{id}-title"));
        let mark: AnyElement = if busy {
            div().flex().flex_none().items_center().justify_center().size(px(16.)).child(spinner(SharedString::from(format!("item-busy-{id}")), IconSize::Nav, c.text_muted)).into_any_element()
        } else {
            let selector = format!("item-{id}-status-{}", item.status);
            // (Its status in the box's words on hover: the mark alone says it by shape.)
            let named = self.status_name(&item.status).unwrap_or_else(|| item.status.clone());
            div().id(SharedString::from(format!("{selector}-mark"))).debug_selector(move || selector).flex_none()
                .tooltip(move |_, cx| Tooltip::new(named.clone()).build(cx))
                .child(status_mark(&item.status, cx)).into_any_element()
        };
        // Its priority, where one was set (Normal is no mark), in a place of its own.
        // (None set: three faint dashes, so the first column is never empty.)
        let set = !item.priority.is_empty() && item.priority != NORMAL;
        let priority_selector = format!("item-{id}-priority-{}", if set { item.priority.as_str() } else { "none" });
        // (Its priority in words on hover: "Priority: Urgent", "No priority".)
        let priority_words = if item.priority.is_empty() {
            "No priority".to_owned()
        } else {
            format!("Priority: {}", self.priority_name(&item.priority).unwrap_or_else(|| item.priority.clone()))
        };
        let priority = div().id(SharedString::from(format!("{priority_selector}-mark"))).debug_selector(move || priority_selector).flex_none().w(px(MARK)).h(px(MARK)).flex().items_center().justify_center()
            .tooltip(move |_, cx| Tooltip::new(priority_words.clone()).build(cx))
            .child(if set { priority_mark(&item.priority, cx) } else { no_priority_mark(cx) });
        // Its labels, as the box's view names them: the first ones, then how many more. (Not the
        // label whose list this is: the sidebar and the title say it.)
        let here = match &self.shown {
            Shown::List(Scope::Label(id)) => Some(id.as_str()),
            _ => None,
        };
        let labels: Vec<_> = item.labels.iter().filter(|label| Some(label.as_str()) != here).filter_map(|label| self.label(label).cloned()).collect();
        let fits = if narrow { 1 } else { 2 };
        let mut chips: Vec<AnyElement> = labels.iter().take(fits).map(|label| {
            let selector = format!("item-{id}-label-{}", label.id);
            div().debug_selector(move || selector).flex_none().child(label_chip(&label.name, &label.color, cx)).into_any_element()
        }).collect();
        if labels.len() > fits {
            let selector = format!("item-{id}-more-labels");
            chips.push(div().debug_selector(move || selector).flex().flex_none().items_center().h(px(22.)).px(space::S1_5).rounded(radius::PILL)
                .border_1().border_color(c.border).text_ui(TypeSize::Caption).text_color(c.text_muted).child(format!("+{}", labels.len() - fits)).into_any_element());
        }
        // How many of its sub-items are done, as a small pill: first among its labels. Where its
        // sub-items are listed under it, the pill folds them (and opens them again).
        if let Some(subs) = item.sub_items.filter(|subs| subs.all > 0) {
            let selector = format!("item-{id}-sub-items-{}-of-{}", subs.done, subs.all);
            let pill = div().id(SharedString::from(format!("item-{id}-sub-items"))).debug_selector(move || selector).flex().flex_none().items_center().gap(space::S1).h(px(22.)).px(space::S2).rounded(radius::PILL)
                .border_1().border_color(c.border).text_ui(TypeSize::Caption).text_color(c.text_muted)
                .when_some(tree.subs, |d, folded| {
                    let (fold, fold_selector) = (Act::FoldSubItems(id.clone()), format!("item-{id}-sub-items-{}", if folded { "folded" } else { "open" }));
                    d.cursor_pointer().hover(|s| s.bg(c.hover))
                        .tooltip(move |_, cx| Tooltip::new(if folded { "Show Sub-items" } else { "Hide Sub-items" }).build(cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.act(fold.clone(), cx);
                        }))
                        .child(div().debug_selector(move || fold_selector).child(Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown }).size(IconSize::XSmall).color(c.icon)))
                })
                .child(bar(subs.done as f64 / subs.all as f64, Some(14.), cx)).child(format!("{}/{}", subs.done, subs.all));
            chips.insert(0, pill.into_any_element());
        }
        let who = item.assignee.as_ref().map(|assignee| {
            let look = assignee.look.clone().or_else(|| self.queue().and_then(|said| said.assignees.iter().find(|each| each.kind == assignee.kind && each.id == assignee.id)).and_then(|each| each.look.clone()));
            let selector = format!("item-{id}-assignee");
            let words = format!("For {}", assignee.name);
            div().id(SharedString::from(selector.clone())).debug_selector(move || selector)
                .tooltip(move |_, cx| Tooltip::new(words.clone()).build(cx))
                .child(who_mark(look.as_ref(), &assignee.id, &assignee.name, px(18.), cx))
        });
        let due = item.due.as_ref().map(|due| {
            let selector = format!("item-{id}-due");
            // Late where the box says so (`overdue`): nothing of it is worked out here.
            let late = item.overdue;
            let late_selector = format!("item-{id}-due-late");
            let (words, id_) = (time::due_words(due, &self.today(0)), id.clone());
            div().debug_selector(move || selector).truncate().text_ui(TypeSize::Caption).text_color(if late { c.danger } else { c.text_muted })
                .child(words.clone())
                .child(div().debug_selector(move || format!("item-{id_}-due:{words}")))
                .when(late, |d| d.child(div().debug_selector(move || late_selector)))
        });
        let open = Act::Open(id.clone());
        let hovered_shot = self.hovered_shot(&id);
        let row_group: SharedString = format!("queue-row-{id}").into();
        let hover_faint = ensure_minimum_contrast(c.text_faint, c.surface.blend(c.hover), APCA_FAINT);
        let faint_color = if hovered_shot { hover_faint } else { c.text_faint };
        let trailing: Option<AnyElement> = if deleted {
            item.can.restore.then(|| {
                let restore = Act::Restore(id.clone());
                let selector = format!("item-{id}-restore");
                div().debug_selector(move || selector)
                    .child(Button::new(SharedString::from(format!("restore-{id}")), "Restore").size(ButtonSize::Small).loading(busy).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.act(restore.clone(), cx))))
                    .into_any_element()
            })
        } else if busy {
            // A change to it is on its way: nothing more is offered (a delete, least of all) until
            // the box answers.
            let selector = format!("item-{id}-more-off");
            Some(div().debug_selector(move || selector).flex().items_center().justify_center().size(px(28.)).opacity(0.4).child(Icon::new(IconName::More).color(c.icon)).into_any_element())
        } else {
            // Nothing may be done to it: why, in the box's words, where its ••• would be.
            self.item_menu(&item, cx).or_else(|| {
                let why = item.can.why.clone()?;
                let selector = format!("item-{id}-why");
                Some(div().id(SharedString::from(selector.clone())).debug_selector(move || selector).flex().items_center().justify_center().size(px(28.))
                    .tooltip(move |_, cx| Tooltip::new(why.clone()).build(cx)).child(Icon::new(IconName::Info).color(faint_color)).into_any_element())
            })
        };
        // (A sub-item's thin line: down from under the centre of its parent's mark, or from the
        // row above where another sub-item came first, and in to 4 before what its own mark draws; on
        // down to the next where another follows.)
        let lead = LEAD + STEP * f32::from(depth);
        let mid = px(ROW / 2.);
        let x = lead - STEP + px(MARK / 2.);
        let tree_line = (depth > 0).then(|| {
            // (A mark's bars reach 5.5 below its row's middle: the line meets them there, a hair
            // under the dashes.)
            // (Across the gap above it too.)
            let top = if tree.first { -(mid - px(5.)) - GAP } else { -GAP };
            let selector = format!("item-{id}-tree");
            div().debug_selector(move || selector).absolute().left(x).top(top).w(lead + px(MARK_INSET) - space::S1 - x).h(mid - top)
                .border_l_1().border_b_1().border_color(c.border).when(!tree.more, |d| d.rounded_bl(px(4.)))
        });
        let tree_on = (depth > 0 && tree.more).then(|| {
            let selector = format!("item-{id}-tree-on");
            div().debug_selector(move || selector).absolute().left(x).top(mid).w(px(1.)).h(mid).border_l_1().border_color(c.border)
        });
        // (A line from further up, running on through it to a sub-item further down.)
        let tree_through: Vec<_> = tree.through.iter().map(|level| {
            let x = LEAD + STEP * f32::from(*level) - STEP + px(MARK / 2.);
            div().absolute().left(x).top(-GAP).w(px(1.)).h(px(ROW) + GAP).border_l_1().border_color(c.border)
        }).collect();
        div()
            .id(SharedString::from(selector.clone()))
            .group(row_group.clone())
            .debug_selector(move || selector)
            .w_full()
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(space::S3)
            .relative()
            .pl(lead)
            .pr(space::S1)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .when(hovered_shot, |d| d.bg(c.hover))
            .on_click(cx.listener(move |this, _, _, cx| this.act(open.clone(), cx)))
            .children(tree_line)
            .children(tree_on)
            .children(tree_through)
            .child(priority)
            .child(label(&item, self.number_width.min(if narrow { NUMBER_NARROW } else { NUMBER }), faint_color, hover_faint, row_group.clone()))
            .child(mark)
            .child(
                div().flex_1().min_w_0().flex().items_center().gap(space::S2)
                    .child(div().debug_selector(move || title_selector).min_w_0().truncate().text_ui(TypeSize::Body)
                        .text_color(if deleted || item.struck { c.text_muted } else { c.text }).when(item.struck, |d| d.line_through()).child(item.title.clone()))
                    .children(working),
            )
            // (What the box shows in place of its status while GitHub makes it Done.)
            .children(item.done_as.clone().filter(|_| !narrow).map(|words| {
                div().flex_none().text_ui(TypeSize::Caption).text_color(faint_color).group_hover(row_group.clone(), move |s| s.text_color(hover_faint)).child(words)
            }))
            // The columns: each its own width, so they line up row to row.
            .child(div().flex_none().w(px(if narrow { 180. } else { 290. })).flex().justify_end().gap(space::S1).overflow_hidden().children(chips))
            .child(div().flex_none().w(px(22.)).flex().justify_center().children(who))
            .child(div().flex_none().w(px(72.)).flex().justify_end().children(due))
            .child(div().flex_none().w(px(30.)).text_right().text_ui(TypeSize::Caption).text_color(faint_color).group_hover(row_group, move |s| s.text_color(hover_faint)).children(ago))
            // (Its place is kept where nothing may be done, so the rows' ends line up.)
            // (Its own presses: they never open the item.)
            .child(div().flex_none().w(px(32.)).flex().justify_end().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).children(trailing).when(deleted, |d| d.w_auto()))
            .into_any_element()
    }

    /// What you do to an item from its row, as a menu's entries: only what the box says may be done
    /// (`can`). Close it (each status the box says is closed: Done, Canceled), set where it stands
    /// among the open statuses, delete it.
    fn item_entries(&self, item: &Item) -> Vec<MenuItemSpec> {
        let mut entries = Vec::new();
        let status = |id: &str| Act::Set { item: item.id.clone(), change: Box::new(ItemChange { status: Some(id.to_owned()), ..ItemChange::default() }) };
        if item.can.close {
            // (The box's first closed status, Done, is the one that finishes it: a check.)
            let first = self.closing("").into_iter().next().map(|(id, _)| id);
            for (id, name) in self.closing(&item.status) {
                let icon = if Some(&id) == first.as_ref() { IconName::Check } else { IconName::Close };
                entries.push(MenuItemSpec::Entry { label: format!("Mark {name}"), icon: Some(icon), checked: false, danger: false, act: status(&id) });
            }
        }
        if item.can.set {
            let open: Vec<MenuItemSpec> = self
                .queue()
                .map(|said| said.statuses.iter().filter(|each| !each.closed && each.id != item.status).map(|each| MenuItemSpec::Entry { label: each.name.clone(), icon: None, checked: false, danger: false, act: status(&each.id) }).collect())
                .unwrap_or_default();
            if !open.is_empty() {
                if !entries.is_empty() {
                    entries.push(MenuItemSpec::Separator);
                }
                entries.push(MenuItemSpec::Header("Move to".into()));
                entries.extend(open);
            }
        }
        if item.can.delete {
            if !entries.is_empty() {
                entries.push(MenuItemSpec::Separator);
            }
            entries.push(MenuItemSpec::Entry { label: "Delete".into(), icon: Some(IconName::Trash), checked: false, danger: true, act: Act::Delete(item.id.clone()) });
        }
        entries
    }

    /// An item's ••• on its row; none where the box says nothing may be done to it.
    fn item_menu(&mut self, item: &Item, cx: &mut Context<Self>) -> Option<AnyElement> {
        let this = cx.entity().downgrade();
        let entries = self.item_entries(item);
        if entries.is_empty() {
            return None;
        }
        let id = format!("item-{}-more", item.id);
        let trigger = icon_trigger(&id, IconName::More, cx).tooltip(|_, cx| Tooltip::new("Item actions").build(cx));
        Some(menu_of(SharedString::from(format!("{id}-popover")), trigger, entries, this, 220.).into_any_element())
    }

    /// One chip: its mark and what it says, opening its menu where the box says it may be changed.
    #[allow(clippy::too_many_arguments)]
    fn chip(&mut self, target: &Target, field: Field, mark: AnyElement, words: String, set: bool, enabled: bool, danger: bool, why: Option<&String>, in_sheet: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selector = format!("chip-{}", field.slug());
        let open = self.picker.as_ref().is_some_and(|picker| &picker.target == target && picker.field == field);
        let act = Act::Pick { target: target.clone(), field };
        let chip = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S1_5)
            .h(px(28.))
            .max_w(px(240.))
            .px(px(10.))
            .rounded(if in_sheet { radius::PILL } else { radius::NAV })
            .text_ui(TypeSize::Small)
            // One that opens a menu is a control: a card with an edge (a stronger one on a dark
            // sheet, where the quiet one is lost). One that can't be changed is a fact: no edge,
            // no fill, quieter words.
            .when(enabled && in_sheet, |d| d.border_1().border_color(if open { c.border_strong } else { c.border }).bg(c.element))
            .when(enabled, |d| d.text_color(if danger { c.danger } else if set { c.text } else { c.text_muted }))
            .when(!in_sheet, |d| d.px(space::S1))
            .when(!enabled, |d| {
                let selector = format!("chip-{}-fact", field.slug());
                d.px(space::S1).text_color(if danger { c.danger } else { c.text_muted }).child(div().debug_selector(move || selector))
            })
            .when(open, |d| d.bg(c.hover))
            .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))))
            // One that doesn't open says why, in the box's words, when rested on.
            .when_some(why.filter(|_| !enabled).cloned(), |d, why| d.tooltip(move |_, cx| Tooltip::new(why.clone()).build(cx)))
            .child(mark)
            .child(div().truncate().child(words));
        // Its menu, under it (over it where there's no room below).
        let menu = open.then(|| {
            let menu = self.picker_view(cx);
            Popover::new(SharedString::from(format!("chip-menu-motion-{}", field.slug())), Placement::below(), menu).priority(2)
        });
        div().relative().flex_none().child(chip).children(menu).into_any_element()
    }

    /// An item's chips (a new one's, or one that's there): its status, priority, who it's for, when
    /// it's due and its labels. One that says nothing and can't be changed isn't drawn.
    pub(super) fn chips(&mut self, target: Target, in_sheet: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(facts) = self.facts(&target) else { return div().into_any_element() };
        let quiet = |icon: IconName| div().flex().flex_none().items_center().justify_center().size(px(16.)).child(Icon::new(icon).color(c.icon)).into_any_element();
        let mut chips = Vec::new();
        {
            let words = facts.status_words.clone().or_else(|| facts.status.as_ref().and_then(|id| self.status_name(id))).unwrap_or_else(|| "Status".into());
            let mark = facts.status.as_ref().map_or_else(|| status_mark("", cx), |id| status_mark(id, cx));
            chips.push(self.chip(&target, Field::Status, mark, words, facts.status.is_some(), facts.set || facts.close, false, facts.why.as_ref(), in_sheet, cx));
        }
        if facts.priority.is_some() || facts.set {
            let words = facts.priority.as_ref().and_then(|id| self.priority_name(id)).unwrap_or_else(|| "Priority".into());
            let mark = priority_mark(facts.priority.as_deref().unwrap_or_default(), cx);
            chips.push(self.chip(&target, Field::Priority, mark, words, facts.priority.is_some(), facts.set, false, facts.why.as_ref(), in_sheet, cx));
        }
        if facts.assignee.is_some() || facts.assign {
            let (mark, words) = match &facts.assignee {
                Some((_, id, name)) => (who_mark(facts.look.as_ref(), id, name, px(16.), cx), name.clone()),
                None => (quiet(IconName::User), "Assignee".to_owned()),
            };
            chips.push(self.chip(&target, Field::Assignee, mark, words, facts.assignee.is_some(), facts.assign, false, facts.why.as_ref(), in_sheet, cx));
        }
        if facts.due.is_some() || facts.set {
            let late = facts.late;
            let words = facts.due.as_ref().map_or_else(|| "Due date".to_owned(), |due| time::due_words(due, &self.today(0)));
            let selector = format!("chip-due:{words}");
            let chip = self.chip(&target, Field::Due, quiet(IconName::Clock), words, facts.due.is_some(), facts.set, late, facts.why.as_ref(), in_sheet, cx);
            chips.push(div().debug_selector(move || selector).flex_none().child(chip).into_any_element());
        }
        // Its labels, as the box's view names them: one by name, more by their dots and how many.
        let labels: Vec<_> = facts.labels.iter().filter_map(|label| self.label(label).cloned()).collect();
        // (On an item's page its labels have a place of their own.)
        if in_sheet && (!labels.is_empty() || facts.set) {
            let dots = div().flex().flex_none().items_center().gap(px(3.)).children(labels.iter().take(4).map(|label| label_dot(&label.color)));
            let (mark, words) = match labels.as_slice() {
                [] => (div().flex().flex_none().items_center().justify_center().size(px(16.)).child(div().size(px(8.)).rounded(radius::PILL).border_1().border_color(c.text_faint)).into_any_element(), "Labels".to_owned()),
                [one] => (dots.into_any_element(), one.name.clone()),
                many => (dots.into_any_element(), format!("{} labels", many.len())),
            };
            chips.push(self.chip(&target, Field::Labels, mark, words, !labels.is_empty(), facts.set, false, facts.why.as_ref(), in_sheet, cx));
        }
        div().id("item-property-chips").debug_selector(|| "item-chips".into()).flex()
            .when(in_sheet, |d| d.w_full().overflow_x_scroll().items_center().gap(space::S2))
            .when(!in_sheet, |d| d.flex_col().items_start().gap(space::S1)).children(chips).into_any_element()
    }

    pub(super) fn item_description(&mut self, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let (files, mentions) = self.whole().map(|whole| (attachments::kept(whole), whole.mentions.clone())).unwrap_or_default();
        for (_, url) in attachments::anchors(text, &files) {
            if let Some(file) = attachments::resolve(&url, &files) { self.load_attachment(file, false, cx); }
        }
        let cards = self.attachment_cards(cx);
        let width = (f32::from(self.viewport.width) - 380.).clamp(160., PAGE_WIDTH - 40.);
        let can_remove = self.whole().is_some_and(|whole| whole.item.can.edit && !whole.told);
        let extras = attachments::anchors(text, &files).into_iter().filter_map(|(_, url)| {
            attachments::resolve(&url, &files).filter(|file| !file.image)
        }).collect::<Vec<_>>();
        let mut seen = std::collections::HashSet::new();
        let extras = extras.into_iter().filter(|file| seen.insert(file.key()))
            .map(|file| cards.draw(file, width, 0., None, cx)).collect::<Vec<_>>();
        let markdown = self.item_reference_markdown("item-body", text, &mentions, &files, cx)
            .pictures(std::rc::Rc::new(move |url, alt, cx| {
                match attachments::resolve(url, &files) {
                    // (A picture's press is its own: it never begins writing the description.)
                    Some(file) if file.image => div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(cards.draw(file, width, 450., can_remove.then(|| (url.to_owned(), false)), cx)).into_any_element(),
                    Some(_) => div().into_any_element(),
                    None if url.starts_with("kuvo-attachment:") => attachments::unavailable(cx),
                    None => div().child(alt.to_owned()).into_any_element(),
                }
            }));
        div().flex().flex_col().gap(space::S2).child(markdown)
            .when(!extras.is_empty(), |d| d.child(div().flex().flex_wrap().gap(space::S2).children(extras)))
            .into_any_element()
    }

    // MARK: The list's head

    /// The statuses as chips over the list, each with the box's count of what it lets through
    /// (narrowed by everything but the statuses picked): Open (none picked), each open status, then
    /// each closed one. Several may be picked.
    fn status_chips(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(said) = self.queue() else { return div().into_any_element() };
        let statuses = said.statuses.clone();
        // (While the box is yet to answer for what narrows it now, no count rather than another
        // view's.)
        let counts = self.view().map(|view| view.counts.clone());
        // Open: the box's open items as narrowed but for the statuses (an older box, which never
        // narrows by status, says it as its open count).
        let open = counts.as_ref().map(|counts| counts.open_matching.unwrap_or(counts.open));
        let picked = |id: &str| self.statuses.iter().any(|each| each == id);
        let chip = |status: &kuvo_box::work_queue::Status, cx: &mut Context<Self>| {
            let count = counts.as_ref().map(|counts| counts.statuses.get(&status.id).copied().unwrap_or(0));
            let id = status.id.clone();
            FilterChip::new(format!("queue-chip-{}", status.id), status.name.clone())
                .count(count)
                .on(picked(&status.id))
                .quiet(count == Some(0))
                .on_click(cx.listener(move |this, _, _, cx| this.act(Act::PickStatus(id.clone()), cx)))
                .into_any_element()
        };
        // (The same gap between every pill, the line centred in its one: it takes none of its
        // own, its margins giving back the two gaps either side of it.)
        let divider = |ix: usize| {
            let selector = format!("queue-chips-divider-{ix}");
            div().debug_selector(move || selector).flex_none().w(px(1.)).h(px(16.)).mx(-(GAP_PILLS + px(1.)) / 2.).bg(c.border).into_any_element()
        };
        // The pill that's on, brought into view when the pills on change (a pick from elsewhere
        // too, not only a click on one that's showing): its place among the row's children.
        // (With several on, the one just added; else the first on, or Open when none are.)
        let previous = self.chips_scrolled_for.borrow().clone();
        let added = self.statuses.iter().find(|id| !previous.contains(id)).or(self.statuses.first()).cloned();
        let mut on_at = 0;
        let mut chips = vec![
            FilterChip::new("queue-chip-open", "Open").count(open).on(self.statuses.is_empty()).on_click(cx.listener(|this, _, _, cx| this.act(Act::OpenOnly, cx))).into_any_element(),
            divider(0),
        ];
        for status in statuses.iter().filter(|status| !status.closed) {
            if added.as_deref() == Some(status.id.as_str()) {
                on_at = chips.len();
            }
            chips.push(chip(status, cx));
        }
        if statuses.iter().any(|status| status.closed) {
            chips.push(divider(1));
        }
        for status in statuses.iter().filter(|status| status.closed) {
            if added.as_deref() == Some(status.id.as_str()) {
                on_at = chips.len();
            }
            chips.push(chip(status, cx));
        }
        if *self.chips_scrolled_for.borrow() != self.statuses {
            self.chips_scrolled_for.replace(self.statuses.clone());
            self.chips_scroll.scroll_to_item(on_at);
        }
        // One row, never wrapped: sideways, with the wheel or the trackpad, when it's wider than the list.
        div().id("queue-chips").debug_selector(|| "queue-chips".into()).w_full().min_w_0().flex().flex_nowrap().items_center().gap(GAP_PILLS).overflow_x_scroll().track_scroll(&self.chips_scroll).children(chips).into_any_element()
    }

    /// The line over the list, only while something narrows it: how many it lists, as the box
    /// counts them ("4 items"; "3 open items match “docs”" with only Open), the filters on as chips
    /// to take off, and the way back.
    fn narrowed_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.narrowed() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let words = self.view().map(|view| {
            let counts = &view.counts;
            let (n, open) = if self.statuses.is_empty() {
                (counts.open_matching.unwrap_or(counts.open), true)
            } else {
                // Each picked status's, after every narrowing (an older box, which never narrows by
                // status, counts each status after the rest).
                let of = counts.selected_statuses.as_ref().unwrap_or(&counts.statuses);
                (self.statuses.iter().map(|id| of.get(id).copied().unwrap_or(0)).sum::<usize>(), false)
            };
            let items = match (n, open) {
                (1, true) => "1 open item".to_owned(),
                (n, true) => format!("{n} open items"),
                (1, false) => "1 item".to_owned(),
                (n, false) => format!("{n} items"),
            };
            if self.query.is_empty() { items } else { format!("{items} {} “{}”", if n == 1 { "matches" } else { "match" }, self.query) }
        });
        let filters: Vec<AnyElement> = self
            .filters
            .iter()
            .enumerate()
            .map(|(ix, filter)| {
                let this = cx.entity().downgrade();
                let selector = format!("filter-{ix}");
                div()
                    .debug_selector(move || selector)
                    .child(Chip::new(SharedString::from(format!("filter-chip-{ix}")), filter.words()).on_remove(move |_, cx| {
                        this.update(cx, |this, cx| this.act(Act::RemoveFilter(ix), cx)).ok();
                    }))
                    .into_any_element()
            })
            .collect();
        // Only the search narrows it: Clear Search; else Clear Filters, which leaves the search.
        let only_search = self.statuses.is_empty() && self.filters.is_empty();
        let clear = if only_search {
            Button::new("queue-clear", "Clear Search").on_click(cx.listener(|this, _, _, cx| this.act(Act::ClearSearch, cx)))
        } else {
            Button::new("queue-clear", "Clear Filters").on_click(cx.listener(|this, _, _, cx| this.act(Act::ClearFilters, cx)))
        };
        Some(
            div()
                .debug_selector(|| "queue-narrowed".into())
                .min_h(px(28.))
                .px(space::S1)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(space::S2)
                .children(words.map(|words| {
                    let selector = format!("queue-narrowed-{words}");
                    div().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_faint).child(words)
                }))
                .children(filters)
                .child(div().flex_1())
                .child(div().debug_selector(|| "queue-clear".into()).child(clear.ghost().size(ButtonSize::Small)))
                .into_any_element(),
        )
    }

    /// Over the list: the search, the filters and the ⋯ menu, New Item; then the status chips, and
    /// the line saying what narrows it. (Where you are is the sidebar's and the title's to say.)
    fn list_head(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let this = cx.entity().downgrade();
        let search = div()
            .debug_selector(|| "queue-search".into())
            .flex_1()
            .min_w_0()
            .h(px(34.))
            .px(space::S3)
            .rounded(radius::NAV)
            .bg(c.element)
            .border_1()
            .border_color(c.border)
            .flex()
            .items_center()
            .gap(space::S2)
            .child(Icon::new(IconName::Search).size(IconSize::Nav).color(c.text_faint))
            .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).child(self.search.clone()));
        // The filters the box's view offers; one that's on is checked, and picking it takes it off.
        let offered = self.offered_filters();
        let filter = (!offered.is_empty()).then(|| {
            let mut entries = Vec::new();
            for (header, filters) in offered {
                entries.push(MenuItemSpec::Header(header));
                for filter in filters {
                    let on = self.filters.iter().position(|each| each.same(&filter));
                    let label = match &filter {
                        super::Filter::Owner { name, .. } => name.clone(),
                        super::Filter::Source(kind) => source_name(kind),
                    };
                    entries.push(MenuItemSpec::Entry { label, icon: None, checked: on.is_some(), danger: false, act: on.map_or(Act::AddFilter(filter), Act::RemoveFilter) });
                }
            }
            menu_of("queue-filter-popover".into(), icon_trigger("queue-filter", IconName::Sliders, cx).tooltip(|_, cx| Tooltip::new("Filter").build(cx)), entries, this.clone(), 240.)
        });
        // Labels are the box's to keep: made here, and the one shown changed or removed. What's
        // deleted is listed under the whole queue, from here.
        let mut more = vec![MenuItemSpec::Entry { label: "New Label…".into(), icon: Some(IconName::Plus), checked: false, danger: false, act: Act::NewLabel }];
        match &self.shown {
            Shown::List(Scope::Label(id)) => {
                if let Some(label) = self.label(id) {
                    more.push(MenuItemSpec::Separator);
                    more.push(MenuItemSpec::Entry { label: format!("Edit {}…", label.name), icon: Some(IconName::Pencil), checked: false, danger: false, act: Act::EditLabel(id.clone()) });
                    more.push(MenuItemSpec::Entry { label: format!("Remove {}…", label.name), icon: Some(IconName::Trash), checked: false, danger: true, act: Act::RemoveLabel(id.clone()) });
                }
            }
            _ => {
                more.push(MenuItemSpec::Separator);
                more.push(MenuItemSpec::Entry { label: "Show Deleted".into(), icon: None, checked: self.show_deleted, danger: false, act: Act::ShowDeleted(!self.show_deleted) });
            }
        }
        let more = menu_of("queue-more-popover".into(), icon_trigger("queue-more", IconName::More, cx).tooltip(|_, cx| Tooltip::new("More actions").build(cx)), more, this, 240.);
        let new = div().debug_selector(|| "queue-new".into()).child(
            Button::new("queue-new", "New Item").icon(IconName::Plus).primary().tooltip("New Item").disabled(self.client.gate().is_held()).on_click(cx.listener(|this, _, _, cx| this.act(Act::New, cx))),
        );
        div()
            .w_full()
            .debug_selector(|| "queue-head".into())
            .px(space::S6)
            .pt(space::S5)
            // (As far under the chips as the gap over them, to the list's first band.)
            .pb(space::S3)
            .flex()
            .flex_col()
            .gap(space::S3)
            .child(div().flex().items_center().gap(space::S2).child(search).children(filter).child(more).child(new))
            .child(self.status_chips(cx))
            .children(self.narrowed_line(cx))
            .into_any_element()
    }

    // MARK: Sheets

    /// New Item and Edit Item, as a composer: a title line, a description under it, a new item's
    /// chips, and what's done with it at the foot (⌘↩).
    fn item_sheet(&mut self, new: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let saving = self.saving;
        let breadcrumb = "New item";
        let chips = self.chips(Target::New, true, cx);
        let create_more = self.create_more;
        let enlarged = self.enlarged;
        let attaching = self.body_composer.read(cx).item_attaching();
        let suggestions = self.suggestions(window, cx);
        let extras = self.decorate_editor(new, !suggestions.is_empty(), false, cx);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .px(space::S4)
                    .pt(space::S4)
                    .pb(space::S5)
                    .child(div().debug_selector(|| "sheet-title".into()).flex_1().text_ui(TypeSize::Small).text_color(c.text).child(breadcrumb))
                    .child(Button::icon_only("sheet-size", if enlarged { IconName::CollapseEditor } else { IconName::ExpandEditor }, if enlarged { "Shrink editor" } else { "Enlarge editor" })
                        .ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.act(Act::ToggleEditorSize, cx))))
                    .child(Button::icon_only("sheet-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).disabled(saving).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx)))),
            )
            .child(div().debug_selector(|| "sheet-title-field".into()).px(space::S5).pb(space::S2).child(self.title.clone()))
            .child(div().debug_selector(|| "sheet-body-field".into()).px(space::S5).pt(space::S1).pb(space::S3).child(self.body_composer.clone()))
            .when(!suggestions.is_empty(), |d| d.child(self.suggestions_menu(suggestions, cx)))
            .when(!extras.is_empty(), |d| d.child(div().id("edit-kept-files").mx(space::S5).mb(space::S3)
                .max_h(px(84.)).overflow_y_scroll().flex().flex_wrap().gap(space::S2).children(extras)))
            .child(div().px(space::S4).pb(space::S3).child(chips))
            // Why the box turned it down, in its words.
            .children(self.sheet_error.clone().map(|error| div().px(space::S5).pb(space::S2).child(kuvo_ui::Notice::said("sheet-error", kuvo_ui::Tone::Error, error))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S4)
                    .px(space::S5)
                    .py(space::S3)
                    .when(attaching, |d| d.child(Button::icon_only("sheet-attach", IconName::Paperclip, "Attach files")
                        .style(kuvo_ui::button::ButtonStyle::Secondary).pill().size(ButtonSize::Medium).disabled(saving)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.body_composer.update(cx, |composer, cx| composer.pick_files(cx));
                        }))))
                    // What it last made, while it stays open for the next.
                    .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).children(self.created.clone().filter(|_| new).map(|made| div().debug_selector(|| "sheet-created".into()).child(made))))
                    .when(new, |d| {
                        d.child(Switch::new("create-more", create_more).label("Create more").on_change({
                            let this = cx.entity().downgrade();
                            move |on, _, cx| {
                                this.update(cx, |this, cx| this.act(Act::CreateMore(on), cx)).ok();
                            }
                        }))
                    })
                    .child(div().debug_selector(|| "sheet-save".into()).child(Button::new("sheet-save", if new { "Create" } else { "Save" }).primary().pill().shortcut("⌘↵").loading(saving).on_click(cx.listener(|this, _, _, cx| this.save_sheet(cx))))),
            )
            .into_any_element()
    }

    /// A label's sheet: its name and its colour (one of the view's `colors`; a new one's is the box's choice
    /// until one's picked), or, to remove it, what that does, asked first.
    fn label_sheet(&mut self, sheet: &Sheet, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let saving = self.saving;
        let name_of = |id: &String| self.label(id).map(|label| label.name.clone()).unwrap_or_default();
        let (title, save, danger) = match sheet {
            Sheet::NewLabel => ("New Label".to_owned(), "Add Label", false),
            Sheet::EditLabel(_) => ("Edit Label".to_owned(), "Save", false),
            Sheet::RemoveLabel(id) => (format!("Remove {}?", name_of(id)), "Remove", true),
            Sheet::DeleteNote { .. } => ("Delete this comment?".to_owned(), "Delete", true),
            _ => (String::new(), "Save", false),
        };
        let removes = match sheet {
            Sheet::DeleteNote { note, .. } => {
                let at = self.whole().and_then(|whole| whole.notes.iter().find(|each| each.id.as_deref() == Some(note.as_str()))).map(|each| each.at);
                let answered = at.is_some_and(|at| self.whole().is_some_and(|whole| whole.notes.iter().any(|each| each.reply_to == Some(at))));
                if answered {
                    "It’s deleted on every computer; its replies stay. The item’s activity says a comment was deleted, without its words."
                } else {
                    "It’s deleted on every computer. The item’s activity says a comment was deleted, without its words."
                }
            }
            _ => "It comes off every item that has it. The items themselves stay as they are.",
        };
        let body: AnyElement = if danger {
            div().debug_selector(|| "sheet-removes".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(removes).into_any_element()
        } else {
            let picked = self.label_color.clone();
            let colors = self.queue().map(|said| said.colors.clone()).unwrap_or_default();
            let swatches = colors.into_iter().map(|color| {
                let on = picked.as_deref() == Some(color.as_str());
                let selector = format!("color-{color}");
                let act = Act::LabelColor(Some(color.clone()));
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(26.))
                    .rounded(radius::PILL)
                    .border(px(1.5))
                    .border_color(if on { c.text } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx)))
                    .tooltip({
                        let named = super::marks::color_name(&color);
                        move |_, cx| Tooltip::new(named.clone()).build(cx)
                    })
                    .child(div().size(px(16.)).rounded(radius::PILL).bg(look_tint(&color)))
                    .when(on, |d| {
                        let selector = format!("color-{color}-on");
                        d.child(div().debug_selector(move || selector))
                    })
            });
            div()
                .flex()
                .flex_col()
                .gap(space::S3)
                .child(div().debug_selector(|| "sheet-name-field".into()).child(self.name.clone()))
                .child(div().flex().items_center().gap(space::S1).children(swatches))
                .when(picked.is_none(), |d| d.child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("A colour is chosen for it unless you pick one.")))
                .into_any_element()
        };
        let go = Button::new("sheet-save", save).loading(saving).on_click(cx.listener(|this, _, _, cx| this.save_sheet(cx)));
        div()
            .flex()
            .flex_col()
            .gap(space::S3)
            .p(space::S6)
            .child(div().debug_selector(|| "sheet-title".into()).text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
            .child(body)
            // Why the box turned it down, in its words.
            .children(self.sheet_error.clone().map(|error| kuvo_ui::Notice::said("sheet-error", kuvo_ui::Tone::Error, error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .pt(space::S2)
                    .child(Button::new("sheet-cancel", "Cancel").disabled(saving).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx))))
                    .child(div().debug_selector(|| "sheet-save".into()).child(if danger { go.destructive() } else { go.primary() })),
            )
            .into_any_element()
    }

    fn sheet_content(&mut self, sheet: Sheet, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let editing = sheet == Sheet::New;
        let editor_width = if self.enlarged { f32::from(self.viewport.width) } else { 748. };
        let (width, body) = match &sheet {
            Sheet::New => (editor_width, self.item_sheet(true, window, cx)),
            Sheet::NewLabel | Sheet::EditLabel(_) | Sheet::RemoveLabel(_) | Sheet::DeleteNote { .. } => (400., self.label_sheet(&sheet, cx)),
        };
        // Return confirms a label's sheet from anywhere in it (a colour just picked, a removal asked).
        let enter_saves = matches!(sheet, Sheet::NewLabel | Sheet::EditLabel(_) | Sheet::RemoveLabel(_) | Sheet::DeleteNote { .. });
        div()
            .id(gpui::SharedString::from(format!("queue-sheet-{sheet:?}")))
            .debug_selector(|| "queue-sheet".into())
            .occlude()
            .track_focus(&self.sheet_focus)
            .when(editing, |d| d.key_context("QueueEditor")
                .on_action(cx.listener(|this, _: &editor::NextField, window, cx| {
                    this.focus_field(!this.body.focus_handle(cx).is_focused(window), window, cx);
                }))
                .on_action(cx.listener(|this, _: &editor::PreviousField, window, cx| {
                    this.focus_field(false, window, cx);
                })))
            .when(editing && !self.suggestions(window, cx).is_empty(), |d| d.key_context("QueueEditor QueueReferences")
                .on_action(cx.listener(|this, _: &editor::SelectReference, window, cx| {
                    let choices = this.suggestions(window, cx);
                    if let Some((number, _)) = choices.get(this.suggestion_at.min(choices.len().saturating_sub(1))) {
                        this.take_suggestion(*number, cx);
                    } else { cx.propagate(); }
                }))
                .on_action(cx.listener(|this, _: &editor::NextReference, window, cx| {
                    if !this.move_suggestion(1, window, cx) { cx.propagate(); }
                }))
                .on_action(cx.listener(|this, _: &editor::PreviousReference, window, cx| {
                    if !this.move_suggestion(-1, window, cx) { cx.propagate(); }
                }))
                .on_action(cx.listener(|this, _: &editor::HideReferences, _, cx| {
                    this.suggestions_dismissed = true;
                    cx.notify();
                })))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                "escape" => this.close_sheet(cx),
                // ⌘↩ (Ctrl and Return elsewhere) saves from any of its fields.
                "enter" if event.keystroke.modifiers.secondary(cx) || enter_saves => this.save_sheet(cx),
                _ => {}
            }))
            .w(px(width))
            .max_w_full()
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .child(body)
            .animate_in(Direction::FromTop, true)
            .into_any_element()
    }
}

/// A menu's entry, as it's built when the menu opens.
#[derive(Clone)]
pub(super) enum MenuItemSpec {
    Header(String),
    Separator,
    Entry { label: String, icon: Option<IconName>, checked: bool, danger: bool, act: Act },
}

/// A menu under `trigger`, made only as it opens; each entry does its `act`.
pub(super) fn menu_of(id: SharedString, trigger: impl IntoElement, entries: Vec<MenuItemSpec>, this: WeakEntity<QueueView>, width: f32) -> gpui::Div {
    let menu = PopoverMenu::new(id, trigger, move |_, cx| {
        let (entries, this) = (entries.clone(), this.clone());
        cx.new(|cx| {
            let mut menu = Menu::new(cx).width(px(width));
            for entry in entries {
                menu = match entry {
                    MenuItemSpec::Header(label) => menu.header(label),
                    MenuItemSpec::Separator => menu.separator(),
                    MenuItemSpec::Entry { label, icon, checked, danger, act } => {
                        let this = this.clone();
                        let mut entry = MenuEntry::new(label).checked(checked).on_select(move |_, cx| {
                            this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                        });
                        if let Some(icon) = icon {
                            entry = entry.icon(icon);
                        }
                        if danger {
                            entry = entry.destructive();
                        }
                        menu.entry(entry)
                    }
                };
            }
            menu
        })
    })
    .align_right();
    // (In a block of its own, so a row centres it as it does its other controls.)
    div().flex_none().child(menu)
}

impl Render for QueueView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if self.client.gate().is_held() {
            return div().id("queue-page").debug_selector(|| "held-area".into()).size_full().bg(c.sidebar);
        }
        if let Some(focus) = self.wants_focus.take() {
            window.focus(&focus, cx);
        }
        self.viewport = window.viewport_size();
        self.number_width = self.widest_number(window, cx);
        // Which of an item's two fields has the keyboard: where it goes back to after a menu.
        for field in [&self.title, &self.body].into_iter().filter(|_| self.sheet.is_some()) {
            let focus = gpui::Focusable::focus_handle(field.read(cx), cx);
            if focus.is_focused(window) {
                self.text_focus = Some(focus);
            }
        }
        // A chip's menu is open: a press anywhere else closes it, and does nothing more.
        let viewport = self.viewport;
        let scrim = self.picker.is_some().then(|| {
            deferred(anchored().position(point(px(0.), px(0.))).child(div().id("picker-scrim").debug_selector(|| "picker-scrim".into()).w(viewport.width).h(viewport.height).occlude().on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.act(Act::ClosePicker, cx)))))
                .with_priority(1)
        });
        let listing = matches!(self.shown, Shown::List(_));
        // (Its search, chips, filters and menus act on the list: they come with it, never over a
        // page still reading.)
        let head = (listing && self.queue().is_some()).then(|| self.list_head(cx));
        let loading = match self.rows.as_slice() {
            [Row::Note { key, words, busy: true }, Row::End] => Some((key.clone(), words.clone())),
            _ => None,
        };
        self.follow_writing(window, cx);
        let page = if let Shown::Item(_) = self.shown {
            self.item_page(window, cx)
        } else if let Some((key, words)) = loading {
            div().debug_selector({ let key = key.clone(); move || key }).size_full().flex().items_center().justify_center()
                .child(kuvo_ui::small::LoadingLabel::new(SharedString::from(key), words)).into_any_element()
        } else {
            div().debug_selector(|| "queue-list".into()).size_full()
                .child(list(self.list.clone(), cx.processor(|this, ix, _, cx| this.row(ix, cx))).size_full()).into_any_element()
        };
        let problem = self.problem.clone().map(|problem| {
            // (In the page's flow, above the list: it covers nothing.)
            column(
                div()
                    .debug_selector(|| "queue-problem".into())
                    .mt(space::S4)
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .px(space::S4)
                    .py(space::S3)
                    .rounded(radius::NAV)
                    .bg(c.card)
                    .border_1()
                    .border_color(c.danger)
                    .shadow(cx.theme().card_shadow())
                    .child(Icon::new(IconName::Warning).color(c.danger))
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(problem))
                    .child(Button::icon_only("queue-problem-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                        this.problem = None;
                        cx.notify();
                    }))),
            )
        });
        let expanded = self.enlarged && self.return_to_draft.is_none() && self.sheet == Some(Sheet::New);
        let sheet = self.sheet.clone().filter(|_| self.return_to_draft.is_none()).map(|sheet| {
            let item = sheet == Sheet::New;
            let content = self.sheet_content(sheet, window, cx);
            let layer = crate::overlay::backdrop("queue-sheet-layer", crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_sheet(cx)), cx).flex().justify_center()
                .when(item, |d| d.items_start()).when(!item, |d| d.items_center())
                .child(content);
            // (Not enlarged, a new item's sheet stands where it stood on the page, under the title
            // bar.)
            let layer = if expanded { layer.p(px(40.)) } else { layer.p(space::S6).when(item, |d| d.pt(px(crate::title_bar::HEIGHT + 44.))) };
            crate::overlay::over_window(layer)
        });
        div()
            .id("queue-page")
            .debug_selector(|| if listing { "queue-page".into() } else { "item-page".into() })
            .track_focus(&self.focus)
            .when(listing, |d| d.key_context("QueueList").on_action(cx.listener(|this, _: &super::item_page::FindItems, _, cx| this.act(Act::Search(true), cx))))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.sidebar)
            .children(problem)
            .children(head)
            .child(div().flex_1().min_h_0().child(page))
            .children(sheet)
            .children(self.relation_sheet(cx))
            .children(scrim)
    }
}
