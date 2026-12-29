//! The Work Queue as someone uses it, against the stand-in box (nothing real is reached): the queue
//! under the box's statuses with its counts, status chips that combine with the label you're in,
//! the search the box answers and the filters, what's closed listed from its chip; an item's page; New Item with each chip's menu and its number keys; changing
//! an item's status, priority, assignee, due day and labels; closing, deleting and restoring; only
//! what the box says may be done offered; and making, changing and removing labels, each through
//! the box's routes with the box's answer drawn after, or why not in its words. Clicks and keys go
//! through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::queue::{Field, QueueView, Scope, Sheet, Shown};
use kuvo_box::work_queue::ItemChange;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1800.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// The Work Queue, open on the whole queue.
fn queue<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, Entity<QueueView>, &'a mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-queue");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page().cloned()).expect("the Work Queue"));
    (workspace, page, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Picks a label in the Filter menu: its items alone, or all of them again where it was picked.
fn by_label(cx: &mut VisualTestContext, name: &str) {
    click(cx, "queue-filter");
    click(cx, &format!("menu-item-{name}"));
}

/// Whether the Filter menu offers a label (closed again after a look).
fn offers_label(cx: &mut VisualTestContext, name: &str) -> bool {
    in_the_filter(cx, &format!("menu-item-{name}"))
}

/// Whether the Filter menu says a label has `open` items open.
fn label_says(cx: &mut VisualTestContext, name: &str, open: u64) -> bool {
    in_the_filter(cx, &format!("menu-item-{name}-detail-{open} open"))
}

fn in_the_filter(cx: &mut VisualTestContext, selector: &str) -> bool {
    if !shown(cx, "queue-filter") {
        return false;
    }
    click(cx, "queue-filter");
    let there = shown(cx, selector);
    keys(cx, "escape");
    there
}

/// The ⋯ menu's New Label….
fn new_label(cx: &mut VisualTestContext) {
    click(cx, "queue-more");
    click(cx, "menu-item-New Label…");
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn top(cx: &mut VisualTestContext, selector: &str) -> Pixels {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).top()
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

/// The bodies sent to `route`, in order.
fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<Value> {
    stand_in.seen_at(method, route).into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect()
}

/// What the stand-in box answers `route` with now.
fn said(stand_in: &StandIn, route: &str) -> Value {
    serde_json::from_slice(&kuvo_box::transport::Transport::send(stand_in, &kuvo_box::transport::Request::get(route)).expect("answered").body).expect("JSON")
}

/// An item of the box's view, as the box says it now.
fn item_said(stand_in: &StandIn, id: &str) -> Value {
    said(stand_in, &format!("kuvo/work-queue/items/{id}"))["item"].clone()
}

/// The menu open under a chip, if one is.
fn menu(page: &Entity<QueueView>, cx: &mut VisualTestContext) -> Option<Field> {
    page.read_with(cx, |page, _| page.picker().map(|picker| picker.field))
}

#[gpui::test]
fn the_queue_lists_the_boxs_items_under_its_statuses_with_whats_closed_folded(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = queue(cx, &stand_in);
    // (Tall enough for every lane, the deleted one too.)
    cx.simulate_resize(size(px(1280.), px(2100.)));
    cx.run_until_parked();
    assert_eq!(title(&workspace, cx).as_deref(), Some("Work Queue"));
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::List(Scope::All));

    // The box's open statuses, in its order, each with the items the box lists in it, in its order.
    let rows = ["group-needs-you", "item-wqi_232", "group-in-review", "item-wqi_235", "group-in-progress", "item-wqi_231", "group-waiting", "item-wqi_242", "group-todo", "item-wqi_233", "item-wqi_234", "group-backlog", "item-wqi_237"];
    let order: Vec<Pixels> = rows.iter().map(|row| top(cx, row)).collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "in the box's order: {order:?}");
    // A row says where its item stands, how pressing it is, what kind of work it is, who it's for
    // and when it's due; one a session is at work on has a spinner, in one line (what's being done
    // is on its page).
    for part in ["item-wqi_231-status-in-progress", "item-wqi_231-priority-high", "item-wqi_231-label-lbl_bug", "item-wqi_231-assignee", "item-wqi_231-due", "item-working-wqi_231", "item-wqi_232-priority-urgent"] {
        assert!(shown(cx, part), "{part}");
    }
    assert_eq!(bounds(cx, "item-wqi_231").unwrap().size.height, bounds(cx, "item-wqi_234").unwrap().size.height, "no second line");
    // A coding agent wears its own mark. No row names a computer: an item is every computer's.
    assert!(shown(cx, "agent-mark-claude") && !shown(cx, "item-wqi_242-computer") && !shown(cx, "item-wqi_236-computer"));
    // Normal is no mark; an item with nothing set shows none of them.
    assert!(!shown(cx, "item-wqi_234-priority-normal") && !shown(cx, "item-wqi_234-assignee") && !shown(cx, "item-wqi_234-due") && !shown(cx, "item-working-wqi_234"));
    // More labels than a row shows fold to how many more.
    assert!(shown(cx, "item-wqi_235-label-lbl_docs") && shown(cx, "item-wqi_235-label-lbl_launch") && shown(cx, "item-wqi_235-more-labels") && !shown(cx, "item-wqi_235-label-lbl_design"));
    // The counts are the box's: on the status chips (the bands say none again) and beside the
    // labels in the Filter menu.
    for count in ["queue-chip-todo-count-6", "queue-chip-done-count-12", "queue-chip-canceled-count-2", "queue-chip-open-count-19"] {
        assert!(shown(cx, count), "{count}");
    }
    assert!(label_says(cx, "Design", 5));
    assert!(!shown(cx, "group-todo-count-6"));

    // What's closed isn't listed until its chip is picked, nor what's deleted until it's asked for.
    assert!(!shown(cx, "group-done") && !shown(cx, "group-canceled") && !shown(cx, "group-deleted") && !shown(cx, "item-wqi_251"));
    // Any group folds away: nothing above it moves, nor its own band; only what's below it.
    let (band, above, below) = (bounds(cx, "group-todo").unwrap(), bounds(cx, "group-waiting").unwrap(), top(cx, "group-backlog"));
    click(cx, "group-todo");
    assert!(!shown(cx, "item-wqi_234") && shown(cx, "item-wqi_237"));
    assert_eq!(bounds(cx, "group-todo").unwrap(), band, "the band stays where it was pressed");
    assert_eq!(bounds(cx, "group-waiting").unwrap(), above);
    assert!(top(cx, "group-backlog") < below, "what's below moved up");
    click(cx, "group-todo");
    assert!(shown(cx, "item-wqi_234"));
}

/// A row's highlight is inset as the bands are: as far from the band or row above as from the one
/// below; and its number sits right by its status, its column only as wide as the widest number
/// (#5159).
#[gpui::test]
fn a_rows_highlight_is_inset_like_the_bands_and_its_number_sits_by_its_status(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = queue(cx, &stand_in);
    // (In Review holds one item, under its band and over In Progress's; To Do two in a row.)
    let (band, only, next) = (bounds(cx, "group-in-review").unwrap(), bounds(cx, "item-wqi_235").unwrap(), bounds(cx, "group-in-progress").unwrap());
    let (first, second) = (bounds(cx, "item-wqi_233").unwrap(), bounds(cx, "item-wqi_234").unwrap());
    let gaps = [only.top() - band.bottom(), next.top() - only.bottom(), second.top() - first.bottom()];
    assert!(gaps.iter().all(|gap| *gap == gaps[0]) && gaps[0] >= px(4.), "one gap above and below each: {gaps:?}");
    // Each number right by its status, a short one as a long one (an issue's own name).
    for (item, status) in [("wqi_233", "todo"), ("wqi_234", "todo"), ("wqi_231", "in-progress")] {
        let (words, mark) = (bounds(cx, &format!("item-{item}-number-words")).unwrap(), bounds(cx, &format!("item-{item}-status-{status}")).unwrap());
        assert!(mark.left() - words.right() <= px(12.), "{item}'s status right after its number: {words:?} {mark:?}");
    }
    // (Every row's column is the same width: statuses and titles start at one place.)
    assert_eq!(bounds(cx, "item-wqi_234-status-todo").unwrap().left(), bounds(cx, "item-wqi_233-status-todo").unwrap().left());
    assert_eq!(bounds(cx, "item-wqi_231-status-in-progress").unwrap().left(), bounds(cx, "item-wqi_233-status-todo").unwrap().left());
}

/// The box's answer for `route` (its counts), as the stand-in gives it now.
fn counts_said(stand_in: &StandIn, route: &str) -> Value {
    said(stand_in, route)["counts"].clone()
}

/// #5493: the status pills are one row that scrolls sideways (never a second line, the last one
/// reachable), the same gap between every pill with each separator centred in its gap, the same
/// space over the row as under it, and its left edge on the search's and the list's.
#[gpui::test]
fn the_status_pills_are_one_even_row_that_scrolls_sideways(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let pills = ["open", "needs-you", "in-review", "in-progress", "waiting", "todo", "backlog", "done", "canceled"].map(|id| format!("queue-chip-{id}"));
    let at = |cx: &mut VisualTestContext, id: &str| bounds(cx, id).unwrap_or_else(|| panic!("{id}"));
    let (search, row, first) = (at(cx, "queue-search"), at(cx, "queue-chips"), at(cx, "group-needs-you"));
    assert_eq!((row.left(), first.left()), (search.left(), search.left()), "on the search's and the list's left edge");
    assert_eq!(row.top() - search.bottom(), first.top() - row.bottom(), "as far over the row as under it");
    assert!(row.size.height <= px(30.), "one row: {row:?}");
    let gaps = |cx: &mut VisualTestContext| -> Vec<Pixels> {
        pills.windows(2).map(|pair| at(cx, &pair[1]).left() - at(cx, &pair[0]).right()).collect()
    };
    let gaps_now = gaps(cx);
    assert!(gaps_now.iter().all(|gap| *gap == gaps_now[0]), "the same gap between every pill: {gaps_now:?}");
    for (divider, (before, after)) in [("queue-chips-divider-0", ("queue-chip-open", "queue-chip-needs-you")), ("queue-chips-divider-1", ("queue-chip-backlog", "queue-chip-done"))] {
        let (line, (a, b)) = (at(cx, divider), (at(cx, before), at(cx, after)));
        assert_eq!(line.center().x, a.right() + (b.left() - a.right()) / 2., "{divider} centred in its gap");
    }
    // Narrow: still one row, scrolled sideways to the last pill.
    cx.simulate_resize(size(px(640.), px(1800.)));
    cx.run_until_parked();
    let row = at(cx, "queue-chips");
    assert!(row.size.height <= px(30.), "still one row when narrow: {row:?}");
    assert!(at(cx, "queue-chip-canceled").right() > row.right(), "the last pill is past the row's end");
    scroll_chips_to_the_end(cx);
    let (row, last) = (at(cx, "queue-chips"), at(cx, "queue-chip-canceled"));
    assert!(last.right() <= row.right() + px(0.5) && last.left() >= row.left(), "scrolled to the last pill: {last:?} in {row:?}");
}

/// The page has no header or row of tabs: the title bar says where you are once, and over the list
/// are only the search, the status chips and what narrows it (#5360).
#[gpui::test]
fn the_page_has_no_header_or_tabs_and_the_title_names_the_label_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _page, cx) = queue(cx, &stand_in);
    for gone in ["tab-all", "tab-all-on", "tab-todo", "queue-tabs-more", "status-todo", "status-done"] {
        assert!(!shown(cx, gone), "{gone}");
    }
    assert!(!(0..100).any(|n| shown(cx, &format!("queue-total-{n} items"))));
    // The search is the first thing over the list, the chips right under it.
    assert!(top(cx, "queue-search") - top(cx, "queue-head") <= px(24.), "nothing above the search");
    assert!(top(cx, "queue-chips") > bounds(cx, "queue-search").unwrap().bottom());
    assert!(top(cx, "group-needs-you") > bounds(cx, "queue-chips").unwrap().bottom());

    by_label(cx, "Design");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Design"));
    // In the title and on its chip over the list, never on each row.
    assert!(shown(cx, "filter-label"));
    assert!(shown(cx, "item-wqi_233") && !shown(cx, "item-wqi_233-label-lbl_design") && shown(cx, "item-wqi_233-label-lbl_bug"));
    // (A status picked is a filter, not a place: the title stays the label's.)
    click(cx, "queue-chip-todo");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Design"));
    click(cx, "filter-chip-label-remove");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Work Queue"));
    assert!(shown(cx, "queue-chip-todo-on"), "the status picked stays");
    // An item's page leads up to the label's list it was opened from, said once, and that to the
    // whole queue.
    by_label(cx, "Design");
    click(cx, "item-wqi_233");
    assert!(shown(cx, "item-bar") && !shown(cx, "item-back"));
    let up = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.up(cx).map(|up| up.name.to_string()));
    assert_eq!(up(cx).as_deref(), Some("Design"));
    click(cx, "window-up");
    assert_eq!((title(&workspace, cx).as_deref(), up(cx).as_deref()), (Some("Design"), Some("Work Queue")));
    assert!(shown(cx, "filter-label") && shown(cx, "queue-chip-todo-on"), "narrowed as it was");
    click(cx, "window-up");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Work Queue"));
    assert!(!shown(cx, "item-bar") && !shown(cx, "window-up"));
}

/// Statuses are chips over the list that combine with the label you're in: picking one never
/// clears the other, the box narrows by both, and every count is the box's (#5360).
#[gpui::test]
fn status_chips_combine_with_the_label_youre_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/work-queue").last().map(|seen| seen.path.clone()).unwrap_or_default();
    assert!(shown(cx, "queue-chip-open-on") && !shown(cx, "queue-narrowed"));

    // A status chip: its items alone, with no band over them (its chip says it), from the box.
    click(cx, "queue-chip-todo");
    assert_eq!(page.read_with(cx, |page, _| (page.shown().clone(), page.statuses().to_vec())), (Shown::List(Scope::All), vec!["todo".to_owned()]));
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&statuses=todo");
    assert!(shown(cx, "queue-chip-todo-on") && !shown(cx, "queue-chip-open-on"));
    assert!(shown(cx, "item-wqi_234") && shown(cx, "item-wqi_243") && !shown(cx, "item-wqi_231") && !shown(cx, "group-todo"));
    assert!(shown(cx, "queue-narrowed-6 items") && shown(cx, "queue-chip-todo-count-6"));

    // A label from the Filter menu keeps the chip: both go to the box.
    by_label(cx, "Design");
    assert_eq!(page.read_with(cx, |page, _| (page.shown().clone(), page.statuses().to_vec())), (Shown::List(Scope::Label("lbl_design".into())), vec!["todo".to_owned()]));
    let route = "kuvo/work-queue?owner=all&counts=1&rows=100&labels=lbl_design&statuses=todo";
    assert_eq!(asked(&stand_in), route);
    assert!(shown(cx, "item-wqi_233") && shown(cx, "item-wqi_243") && !shown(cx, "item-wqi_235") && !shown(cx, "item-wqi_234"));
    // The counts shown are the box's fields: the chips' (`statuses`), the line's
    // (`selected_statuses`), the Filter menu's (`labels_open`, of the whole queue).
    let counts = counts_said(&stand_in, route);
    let whole = counts_said(&stand_in, "kuvo/work-queue?owner=all&counts=1");
    let n = |value: &Value| value.as_u64().expect("a count");
    for (chip, count) in [("todo", n(&counts["statuses"]["todo"])), ("in-review", n(&counts["statuses"]["in-review"])), ("backlog", n(&counts["statuses"]["backlog"]))] {
        assert!(shown(cx, &format!("queue-chip-{chip}-count-{count}")), "{chip}: {count}");
    }
    assert!(shown(cx, &format!("queue-chip-open-count-{}", n(&counts["open_matching"]))));
    let items = n(&counts["selected_statuses"]["todo"]);
    assert!(shown(cx, &format!("queue-narrowed-{items} items")), "{items} items");
    assert!(label_says(cx, "Design", n(&whole["labels_open"]["lbl_design"])));
    assert!(label_says(cx, "Bug", n(&whole["labels_open"]["lbl_bug"])));

    // A second chip: both statuses, each under its band again.
    click(cx, "queue-chip-in-review");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&labels=lbl_design&statuses=in-review,todo");
    assert!(shown(cx, "group-in-review") && shown(cx, "group-todo") && shown(cx, "item-wqi_235") && shown(cx, "item-wqi_233"));
    // The Open chip takes the statuses off, and the label stays: what's open in it.
    click(cx, "queue-chip-open");
    assert_eq!(page.read_with(cx, |page, _| (page.shown().clone(), page.statuses().len())), (Shown::List(Scope::Label("lbl_design".into())), 0));
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&labels=lbl_design");
    assert!(shown(cx, "queue-chip-open-on") && shown(cx, "filter-label") && shown(cx, "group-todo") && shown(cx, "group-in-review"));
    // Clear Filters takes off all that narrows it, the label too: the whole queue again.
    click(cx, "queue-chip-todo");
    click(cx, "queue-clear");
    assert_eq!(page.read_with(cx, |page, _| (page.shown().clone(), page.statuses().len())), (Shown::List(Scope::All), 0));
    assert!(!shown(cx, "queue-narrowed"));

    // A closed status: its chip lists it; the Open chip goes back.
    click(cx, "queue-chip-done");
    assert!(shown(cx, "item-wqi_251") && !shown(cx, "item-wqi_234") && !shown(cx, "group-done"));
    click(cx, "queue-chip-open");
    assert!(page.read_with(cx, |page, _| page.statuses().is_empty()) && shown(cx, "item-wqi_234") && !shown(cx, "item-wqi_251"));
    // A label's chips picked together: Back goes to the place before, the chips staying.
    click(cx, "queue-chip-backlog");
    by_label(cx, "Docs");
    keys(cx, "secondary-[");
    assert_eq!(page.read_with(cx, |page, _| (page.shown().clone(), page.statuses().to_vec())), (Shown::List(Scope::All), vec!["backlog".to_owned()]));
}

/// What goes with the chips (#5360): Deleted is shown from the whole queue's ⋯ menu, with chips on
/// too (the box asked for it with them); a new item starts in a status picked; a closed sub-item is
/// listed by its chip, its open parent counting it meanwhile; and an empty list inside a label says
/// which status is empty there.
#[gpui::test]
fn deleted_new_items_sub_items_and_empty_lists_go_with_the_chips(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // #231 is in progress; #251, its sub-item, is done.
    stand_in.work_item_fixture("wqi_231", json!({ "relations": [{ "item": "wqi_251", "kind": "parent-of" }] }), None);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/work-queue").last().map(|seen| seen.path.clone()).unwrap_or_default();
    // With what's open: the parent says its done sub-item, which Done's chip lists.
    assert!(shown(cx, "item-wqi_231") && shown(cx, "item-wqi_231-sub-items-1-of-1") && !shown(cx, "item-wqi_251") && !shown(cx, "group-done"));

    // Deleted, from ⋯, with Done's chip on: both asked of the box, both listed.
    click(cx, "queue-chip-done");
    assert!(shown(cx, "item-wqi_251"));
    click(cx, "queue-more");
    click(cx, "menu-item-Show Deleted");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&statuses=done,removed");
    assert!(shown(cx, "item-wqi_252") && shown(cx, "group-deleted") && shown(cx, "item-wqi_262"));
    // A new item starts in the status picked, so it's in the list it's made from.
    click(cx, "queue-chip-canceled");
    click(cx, "queue-new");
    assert_eq!(page.read_with(cx, |page, _| page.draft().status.clone()).as_deref(), Some("done"));
    keys(cx, "escape");

    // A label's ⋯ menu is its own: no Show Deleted, and nothing deleted is listed in it.
    by_label(cx, "Design");
    assert!(!shown(cx, "group-deleted"));
    click(cx, "queue-more");
    assert!(shown(cx, "menu-item-Edit Design…") && !shown(cx, "menu-item-Show Deleted"));
    keys(cx, "escape");
    // Nothing in it in a status picked: said of the label.
    click(cx, "queue-chip-open");
    click(cx, "queue-chip-needs-you");
    assert_eq!(page.read_with(cx, |page, _| page.statuses().to_vec()), vec!["needs-you".to_owned()]);
    assert!(shown(cx, "queue-empty") && shown(cx, "queue-narrowed-0 items"));
}

/// A label with more open items than fit on the first page, and one closed item with the label.
fn paged_design(stand_in: &StandIn) {
    stand_in.many_done(97);
    for ix in 0..97 {
        stand_in.work_item_fixture(&format!("wqi_d{ix}"), json!({ "status": "todo", "labels": ["lbl_design"], "doneAt": null }), None);
    }
    stand_in.work_item_fixture("wqi_251", json!({ "labels": ["lbl_design"] }), None);
}

/// The open items without a label (#5694): under none of the labels, they have an entry of their
/// own, No Label, last of them, with the box's count; picked, it lists them as the box does with
/// the chips on too. A box that doesn't count them has no such entry.
#[gpui::test]
fn open_items_without_a_label_have_an_entry_of_their_own(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let whole = counts_said(&stand_in, "kuvo/work-queue?owner=all&counts=1");
    let n = whole["no_label_open"].as_u64().expect("the box counts them");
    assert!(n > 0, "the sample has some: {whole}");
    assert!(label_says(cx, "No Label", n), "No Label, {n} open");
    // Last of the labels.
    click(cx, "queue-filter");
    let entry = bounds(cx, "menu-item-No Label").expect("its entry");
    for label in ["Design", "Bug", "Docs"] {
        assert!(bounds(cx, &format!("menu-item-{label}")).expect("a label's entry").top() < entry.top(), "{label} is above it");
    }
    keys(cx, "escape");
    let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/work-queue").last().map(|seen| seen.path.clone()).unwrap_or_default();
    by_label(cx, "No Label");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::List(Scope::NoLabel));
    let title = _workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()));
    assert_eq!(title.as_deref(), Some("No Label"), "the title names it");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&labels=none");
    let listed = said(&stand_in, "kuvo/work-queue?owner=all&counts=1&rows=100&labels=none");
    let ids: Vec<String> = listed["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap().to_owned()).collect();
    assert!(!ids.is_empty() && listed["items"].as_array().unwrap().iter().all(|item| item["labels"].as_array().is_none_or(Vec::is_empty)), "only items without a label: {ids:?}");
    assert!(shown(cx, &format!("item-{}", ids[0])), "{} is listed", ids[0]);
    assert!(!shown(cx, "item-wqi_233"), "a labelled item isn't");
    assert!(label_says(cx, "No Label", n), "the count stays the whole queue's");
    // With a chip too: both go to the box.
    click(cx, "queue-chip-todo");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&labels=none&statuses=todo");
}

#[gpui::test]
fn no_label_survives_removing_the_last_label(cx: &mut TestAppContext) {
    let stand_in = StandIn::empty(Replies::Never);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    new_label(cx);
    cx.simulate_input("Bug");
    keys(cx, "enter");
    click(cx, "queue-new");
    cx.simulate_input("Investigate");
    keys(cx, "secondary-enter");
    by_label(cx, "Bug");
    click(cx, "queue-more");
    click(cx, "menu-item-Remove Bug…");
    keys(cx, "enter");
    assert!(!offers_label(cx, "Bug") && label_says(cx, "No Label", 1));
    by_label(cx, "No Label");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::List(Scope::NoLabel));
}

/// A box that doesn't count the items without a label: no No Label entry.
#[gpui::test]
fn an_older_box_has_no_entry_for_items_without_a_label(cx: &mut TestAppContext) {
    let older = StandIn::at(Replies::Never, NOW);
    older.queue_before_no_label();
    let (_workspace, _page, cx) = queue(cx, &older);
    assert!(offers_label(cx, "Design") && !offers_label(cx, "No Label"));
}

/// The Filter menu's labels say the box's counts of the whole queue, unaltered by filters or paging.
#[gpui::test]
fn the_labels_say_the_whole_queues_open_counts(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    paged_design(&stand_in);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(shown(cx, "queue-chip-open-count-116") && label_says(cx, "Design", 102));
    by_label(cx, "Design");
    click(cx, "queue-chip-done");
    assert!(label_says(cx, "Design", 102) && label_says(cx, "Bug", 2));
}

#[gpui::test]
fn the_search_is_the_boxs_and_shows_its_counts_of_what_it_found(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);

    // What's typed is sent to the box, which searches what items say, their labels and notes: one
    // found by its description alone shows; what's open, until Done's chip is picked.
    click(cx, "queue-search");
    cx.simulate_input("DOCS");
    assert_eq!(stand_in.seen_at("GET", "kuvo/work-queue").last().map(|seen| seen.path.clone()).as_deref(), Some("kuvo/work-queue?owner=all&counts=1&rows=100&q=DOCS"));
    for found in ["item-wqi_235", "item-wqi_239", "item-wqi_240"] {
        assert!(shown(cx, found), "{found}");
    }
    assert!(!shown(cx, "item-wqi_231") && !shown(cx, "item-wqi_237") && !shown(cx, "group-todo") && !shown(cx, "item-wqi_250"));
    // The counts over the list are the box's, of what it found.
    for count in ["queue-chip-backlog-count-2", "queue-chip-done-count-2", "queue-chip-todo-count-0", "queue-chip-open-count-3", "queue-narrowed-3 open items match “DOCS”"] {
        assert!(shown(cx, count), "{count}");
    }
    click(cx, "queue-chip-done");
    assert!(shown(cx, "item-wqi_250") && shown(cx, "item-wqi_252") && !shown(cx, "item-wqi_235") && shown(cx, "queue-narrowed-2 items match “DOCS”"));
    click(cx, "queue-chip-open");
    // A number finds its item.
    click(cx, "queue-search");
    keys(cx, "secondary-a backspace");
    cx.simulate_input("#234");
    assert!(shown(cx, "item-wqi_234") && !shown(cx, "item-wqi_239"));
    cx.simulate_input("zzz");
    assert!(shown(cx, "queue-empty"));
    // Escape clears it: the whole queue again, with its counts.
    keys(cx, "escape");
    assert!(shown(cx, "item-wqi_231") && shown(cx, "queue-chip-backlog-count-7") && !shown(cx, "queue-narrowed"));
    // So does Clear Search.
    cx.simulate_input("docs");
    assert!(shown(cx, "queue-narrowed") && !shown(cx, "item-wqi_231"));
    click(cx, "queue-clear");
    assert!(shown(cx, "item-wqi_231") && !shown(cx, "queue-narrowed"));
}

#[gpui::test]
fn a_narrowed_list_follows_the_queue_as_it_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-filter");
    click(cx, "menu-item-Wren");
    assert!(shown(cx, "item-wqi_236") && shown(cx, "queue-chip-open-count-1"));
    let asks = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/work-queue").iter().filter(|seen| seen.path.contains("owners=bot_wren")).count();
    let before = asks(&stand_in);
    // An agent closes it meanwhile, and the queue is read again (as the area reads it): the list
    // under the filter is the box's answer to another ask, so it's asked again, not left as it was.
    let client = BoxClient::new(stand_in.clone());
    client
        .change_work_item("wqi_236", &kuvo_box::work_queue::ItemChange { status: Some("done".into()), ..Default::default() })
        .expect("the stand-in takes the change");
    let said = client.work_queue_view().expect("the stand-in's queue");
    page.update(cx, |page, cx| page.set_said(kuvo::areas::Reading::Ready(said), cx));
    cx.run_until_parked();
    assert_eq!(asks(&stand_in), before + 1);
    assert!(shown(cx, "queue-chip-open-count-0") && shown(cx, "queue-chip-todo-count-0"), "its counts are the box's, of the list as it is now");
}

#[gpui::test]
fn the_filters_are_the_boxs_and_its_counts_are_of_what_it_lists(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/work-queue").last().map(|seen| seen.path.clone()).unwrap_or_default();
    // A filter the box's view offers is sent to the box, on as a chip to take off; what's listed
    // and every count over it are the box's answer.
    click(cx, "queue-filter");
    click(cx, "menu-item-Wren");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&owners=bot_wren");
    assert!(shown(cx, "filter-0") && shown(cx, "item-wqi_236") && !shown(cx, "item-wqi_231") && !shown(cx, "group-backlog"));
    for count in ["queue-chip-todo-count-1", "queue-chip-backlog-count-0", "queue-chip-open-count-1", "queue-narrowed-1 open item"] {
        assert!(shown(cx, count), "{count}");
    }
    // Another of the same kind widens it; one of another kind narrows it.
    click(cx, "queue-filter");
    click(cx, "menu-item-Scout");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&owners=bot_wren,bot_scout");
    assert!(shown(cx, "item-wqi_236") && shown(cx, "item-wqi_235") && shown(cx, "queue-chip-open-count-5"));
    click(cx, "queue-filter");
    click(cx, "menu-item-GitHub issues");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&sources=github&owners=bot_wren,bot_scout");
    assert!(shown(cx, "queue-empty") && shown(cx, "queue-chip-open-count-0"));
    assert_eq!(page.read_with(cx, |page, _| page.filters().len()), 3);
    click(cx, "queue-clear");
    assert!(!shown(cx, "queue-narrowed") && !shown(cx, "filter-0") && shown(cx, "item-wqi_231") && shown(cx, "queue-chip-todo-count-6") && shown(cx, "queue-chip-open-count-19"));
    // A source is its kind, as the box counts them: issues and pull requests are two filters.
    click(cx, "queue-filter");
    click(cx, "menu-item-GitHub pull requests");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&sources=github-pr");
    assert!(shown(cx, "item-wqi_247") && !shown(cx, "item-wqi_233") && !shown(cx, "item-wqi_250"));
    click(cx, "queue-filter");
    click(cx, "menu-item-GitHub issues");
    assert!(shown(cx, "item-wqi_247") && shown(cx, "item-wqi_233") && !shown(cx, "item-wqi_234"));
    click(cx, "queue-clear");
    // An owner is one the box names. (Every computer's items are in the one list: no filter
    // narrows to a computer.)
    click(cx, "queue-filter");
    assert!(!shown(cx, "menu-item-This Mac") && !shown(cx, "menu-item-devbox"));
    click(cx, "menu-item-Scout");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&owners=bot_scout");
    assert!(shown(cx, "item-wqi_235") && !shown(cx, "item-wqi_231") && shown(cx, "queue-chip-in-review-count-1"));
    // With a search, both go to the box together.
    click(cx, "queue-search");
    cx.simulate_input("post");
    assert_eq!(asked(&stand_in), "kuvo/work-queue?owner=all&counts=1&rows=100&q=post&owners=bot_scout");
    assert!(shown(cx, "item-wqi_235"));
}

#[gpui::test]
fn the_owner_filter_lists_bots_and_coding_agents_and_no_session_or_group_chat(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-filter");
    for owner in ["Mira", "Scout", "Wren", "Claude Code"] {
        assert!(shown(cx, &format!("menu-item-{owner}")), "{owner}");
    }
    for owner in ["Rate limits for the API", "Launch crew", "Design review"] {
        assert!(!shown(cx, &format!("menu-item-{owner}")), "{owner}");
    }
    // A coding agent by its name finds its work; the session stays on the item.
    // (Past the labels and the bots: the menu scrolls.)
    let menu = bounds(cx, "menu-item-Mira").expect("Mira").center();
    cx.simulate_event(gpui::ScrollEvent { position: menu, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))), ..Default::default() });
    cx.run_until_parked();
    click(cx, "menu-item-Claude Code");
    assert!(shown(cx, "item-wqi_232") && !shown(cx, "item-wqi_231") && shown(cx, "queue-chip-open-count-1"));
    assert_eq!(page.read_with(cx, |page, _| page.filters().iter().map(kuvo::queue::Filter::words).collect::<Vec<_>>()), ["Owner: Claude Code"]);
    click(cx, "item-wqi_232");
    assert!(shown(cx, "item-session-ses_limits"));
}

/// Each bot in the queue's menus has its face before its name, as its row in the sidebar has it now
/// (Scout's computer is off); your own the person's mark, a coding agent its logo. The names
/// start on one line with the labels'.
#[gpui::test]
fn the_queues_menus_show_each_bots_face_beside_its_name(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let beside = |cx: &mut VisualTestContext, face: &str, row: &str| {
        let (row, drawn) = (bounds(cx, row).unwrap_or_else(|| panic!("{row}")), bounds(cx, face).unwrap_or_else(|| panic!("{row} has no {face}")));
        assert!(row.contains(&drawn.center()) && (drawn.center().y - row.center().y).abs() <= px(1.), "{face}: {drawn:?} in {row:?}");
        drawn
    };
    // ("Your own" is there once an item is.)
    click(cx, "queue-new");
    cx.simulate_input("Mine");
    keys(cx, "secondary-enter");
    click(cx, "queue-filter");
    let faces = [("owner-face-bot_mira", "Mira"), ("owner-face-bot_scout-offline", "Scout"), ("owner-face-bot_wren", "Wren"), ("owner-face-claude-code", "Claude Code"), ("menu-item-Your own-icon", "Your own")];
    let middle = bounds(cx, "menu-leading-1").expect("the first label's dot").center().x;
    for (face, name) in faces {
        let drawn = beside(cx, face, &format!("menu-item-{name}"));
        assert!((drawn.center().x - middle).abs() < px(1.), "{name}'s mark is under the labels' dots: {drawn:?}, {middle:?}");
    }
    let starts: Vec<Pixels> = (0..40).filter_map(|ix| bounds(cx, &format!("menu-label-{ix}"))).map(|label| label.left()).collect();
    assert!(starts.len() > faces.len() && starts.iter().all(|start| *start == starts[0]), "{starts:?}");
    keys(cx, "escape");
    // Who an item is for.
    click(cx, "item-wqi_234");
    click(cx, "chip-assignee");
    for (face, id) in [("bot_mira", "bot_mira"), ("bot_scout-offline", "bot_scout"), ("codex-cli", "codex-cli")] {
        beside(cx, &format!("pick-face-{face}"), &format!("pick-{id}"));
    }
}

/// COMPAT(2027-03-11): a box that names an owner by its conversation, not by the bot.
#[gpui::test]
fn an_older_boxs_bots_have_their_faces_in_the_filter_too(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.older_queue();
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "queue-filter");
    assert!(shown(cx, "owner-face-bot_mira") && shown(cx, "owner-face-bot_wren"));
}

/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
#[gpui::test]
fn an_older_boxs_sessions_are_not_owners_to_filter_by_either(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.older_queue();
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "queue-filter");
    assert!(shown(cx, "menu-item-Mira") && shown(cx, "menu-item-Wren"));
    assert!(!shown(cx, "menu-item-Rate limits for the API") && !shown(cx, "menu-item-Launch crew"));
    click(cx, "menu-item-Wren");
    assert!(shown(cx, "item-wqi_236") && !shown(cx, "item-wqi_231"));
}

#[gpui::test]
fn an_items_page_shows_what_the_box_says_of_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = queue(cx, &stand_in);
    assert!(stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_231").is_empty(), "nothing is asked of an item until it's opened");
    click(cx, "queue-chip-in-progress");
    click(cx, "item-wqi_231");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Item("wqi_231".into()));
    assert_eq!(title(&workspace, cx).as_deref(), Some("Keep what was typed when the sign-up email is taken"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_231").len(), 1);

    // Its title, that it's at work, its chips, how far it is, what it says, and what's kept with it.
    for part in ["item-head", "item-state", "chip-status", "chip-priority", "chip-assignee", "chip-due", "side-labels", "item-body", "item-session-ses_signup", "item-link-https://example.com/tone-guide", "item-file-before.png", "item-note-0", "item-note-2", "item-activity"] {
        assert!(shown(cx, part), "{part}");
    }
    assert!(!shown(cx, "item-progress"));
    let whole = page.read_with(cx, |page, _| page.whole().cloned().expect("read whole"));
    assert_eq!((whole.notes.len(), whole.files.len(), whole.links.len()), (3, 2, 2));
    // Its activity in the order it happened: created first, then its comments as they were written.
    assert!(top(cx, "activity-0") < top(cx, "item-note-0") && top(cx, "item-note-0") < top(cx, "item-note-2"));
    // Its properties and the sessions working on it are a column beside what it says.
    assert!(bounds(cx, "item-side").unwrap().left() > bounds(cx, "item-body").unwrap().right());

    // A session working on it opens where sessions are; Back comes back to the item.
    click(cx, "item-session-ses_signup");
    assert_eq!(workspace.read_with(cx, |workspace, _| (workspace.area(), workspace.opened().map(str::to_owned))), (Area::Sessions, Some("ses_signup".into())));
    keys(cx, "secondary-[");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Queue);
    assert!(shown(cx, "item-page") && shown(cx, "item-head"));
    // Its way back goes to the list it was opened from.
    click(cx, "window-up");
    assert_eq!(page.read_with(cx, |page, _| (page.shown().clone(), page.statuses().to_vec())), (Shown::List(Scope::All), vec!["in-progress".to_owned()]));

    // One with nothing written says so, and shows no empty sections.
    click(cx, "queue-chip-open");
    click(cx, "item-wqi_234");
    assert!(shown(cx, "item-no-body") && !shown(cx, "item-progress") && !shown(cx, "item-note-0") && !shown(cx, "item-state"));
}

#[gpui::test]
fn an_item_on_a_computer_thats_away_says_so_and_offers_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // Nothing may be done to it, the box says: its row has no menu, and a mark that says why (the
    // box's words, when rested on) where the menu would be.
    assert!(shown(cx, "item-wqi_234-more") && !shown(cx, "item-wqi_234-why") && !shown(cx, "item-wqi_242-more") && shown(cx, "item-wqi_242-why"));
    assert!(item_said(&stand_in, "wqi_242")["can"]["why"].as_str().is_some_and(|why| why.starts_with("studio-mini isn't answering now")));
    // Its page: as that computer last told it, without what only it keeps, and nothing offered.
    // No card names its computer; why nothing can be done is one line, in the box's words.
    click(cx, "item-wqi_242");
    assert!(!shown(cx, "item-elsewhere") && shown(cx, "item-why") && !shown(cx, "item-body") && !shown(cx, "item-no-body"));
    assert!(page.read_with(cx, |page, _| page.whole().is_some_and(|whole| whole.told)));
    assert!(!shown(cx, "item-finish") && !shown(cx, "item-edit") && !shown(cx, "item-more") && !shown(cx, "link-item"));
    // Its status is said, and opens no menu.
    click(cx, "chip-status");
    assert_eq!(menu(&page, cx), None);
    assert!(!shown(cx, "chip-assignee") && !shown(cx, "chip-due"), "what's unset and can't be set isn't drawn");
    // A chip that can't be changed is drawn as a fact, not a control.
    assert!(shown(cx, "chip-status-fact") && shown(cx, "chip-priority-fact"));
    assert_eq!(page.read_with(cx, |page, _| page.page_line("item-why")).as_deref(), Some("studio-mini isn't answering now (it may be asleep, off or offline): it can be changed once it's back."));
    assert!(stand_in.seen_at("PATCH", "kuvo/work-queue/items/wqi_242").is_empty());

    // One on a computer that answers is read there, whole, and changed there: nothing says where.
    click(cx, "window-up");
    click(cx, "item-wqi_236");
    assert!(!shown(cx, "item-elsewhere") && !shown(cx, "item-why") && shown(cx, "item-no-body") && shown(cx, "item-finish") && !shown(cx, "chip-status-fact"));
    // Who it's for is said, and isn't changed from here (`can.assign`): this box's view lists its own
    // bots, and that computer's item is assigned there. Its other chips open.
    assert!(shown(cx, "chip-assignee-fact"));
    click(cx, "chip-assignee");
    assert_eq!(menu(&page, cx), None);
    click(cx, "chip-priority");
    assert_eq!(menu(&page, cx), Some(Field::Priority));
    keys(cx, "escape");

    // One on a computer that runs an older Kuvo, and one on a machine shared outside your
    // setup: read there, and neither takes a change from here. Each says why, as the box does.
    for (item, why) in [("wqi_228", "old-mini needs a newer version of Kuvo to change this from here. It updates by itself: try again once it has."), ("wqi_229", "shared-box needs a newer version of Kuvo to change this from here. It updates by itself: try again once it has.")] {
        click(cx, "window-up");
        assert!(shown(cx, &format!("item-{item}-why")) && !shown(cx, &format!("item-{item}-more")));
        click(cx, &format!("item-{item}-why-retry"));
        assert!(!shown(cx, "item-page"));
        click(cx, &format!("item-{item}"));
        assert_eq!(page.read_with(cx, |page, _| page.page_line("item-why")).as_deref(), Some(why));
        let path = format!("kuvo/work-queue/items/{item}");
        let reads = stand_in.seen_at("GET", &path).len();
        click(cx, "item-why-retry");
        assert_eq!(stand_in.seen_at("GET", &path).len(), reads + 1);
        assert!(stand_in.seen_at("PATCH", &path).is_empty());
        assert!(shown(cx, "chip-status-fact") && !shown(cx, "item-finish") && !shown(cx, "item-edit") && !shown(cx, "item-more"));
        click(cx, "chip-status");
        assert_eq!(menu(&page, cx), None);
    }
}

#[gpui::test]
fn each_chip_on_an_items_page_changes_it_through_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let sent = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").last().cloned();
    click(cx, "item-wqi_234");

    // Its status: a menu of the box's statuses, a number beside each; 3 picks the third.
    click(cx, "chip-status");
    assert_eq!(menu(&page, cx), Some(Field::Status));
    assert!(shown(cx, "picker-status") && shown(cx, "pick-todo-on") && shown(cx, "pick-done"));
    keys(cx, "3");
    assert_eq!(sent(&stand_in), Some(json!({ "status": "in-progress" })));
    assert_eq!(menu(&page, cx), None);
    assert_eq!(item_said(&stand_in, "wqi_234")["status"], "in-progress");

    // Its priority, by a click.
    click(cx, "chip-priority");
    click(cx, "pick-urgent");
    assert_eq!(sent(&stand_in), Some(json!({ "priority": "urgent" })));

    // Who it's for: typing narrows the menu, Return picks.
    click(cx, "chip-assignee");
    assert!(shown(cx, "pick-none-on") && shown(cx, "pick-bot_mira") && shown(cx, "pick-codex-cli"));
    cx.simulate_input("sco");
    assert!(shown(cx, "pick-bot_scout") && !shown(cx, "pick-bot_mira") && !shown(cx, "pick-none"));
    keys(cx, "enter");
    assert_eq!(sent(&stand_in), Some(json!({ "assignee": { "kind": "bot", "id": "bot_scout" } })));
    // Down and Return, to no one again.
    click(cx, "chip-assignee");
    keys(cx, "up up enter");
    assert_eq!(sent(&stand_in), Some(json!({ "assignee": null })));

    // When it's due: tomorrow by its number, a day typed, then none.
    click(cx, "chip-due");
    keys(cx, "2");
    assert_eq!(sent(&stand_in), Some(json!({ "due": "2026-11-15" })));
    click(cx, "chip-due");
    assert!(shown(cx, "pick-tomorrow-on"));
    click(cx, "picker-line");
    cx.simulate_input("2026-12-01");
    keys(cx, "enter");
    assert_eq!(sent(&stand_in), Some(json!({ "due": "2026-12-01" })));
    click(cx, "chip-due");
    assert!(shown(cx, "pick-set-on"));
    click(cx, "pick-none");
    assert_eq!(sent(&stand_in), Some(json!({ "due": null })));
    // A day the box can't read: why not, in its words, and nothing changed.
    click(cx, "chip-due");
    click(cx, "picker-line");
    cx.simulate_input("soon");
    keys(cx, "enter");
    assert!(shown(cx, "queue-problem") && item_said(&stand_in, "wqi_234").get("due").is_none());

    // Its labels: several, the menu staying open; picking one again takes it off.
    click(cx, "side-labels");
    keys(cx, "1");
    assert_eq!(sent(&stand_in), Some(json!({ "labels": ["lbl_bug"] })));
    assert_eq!(menu(&page, cx), Some(Field::Labels));
    assert!(shown(cx, "pick-lbl_bug-on"));
    keys(cx, "2");
    assert_eq!(sent(&stand_in), Some(json!({ "labels": ["lbl_bug", "lbl_design"] })));
    keys(cx, "1");
    assert_eq!(sent(&stand_in), Some(json!({ "labels": ["lbl_design"] })));
    // Escape closes the menu, and only it.
    keys(cx, "escape");
    assert_eq!(menu(&page, cx), None);
    assert!(shown(cx, "item-page") && shown(cx, "item-head"));
    // A press anywhere else closes a menu too, and does nothing more.
    click(cx, "chip-status");
    click(cx, "item-finish");
    assert_eq!(menu(&page, cx), None);
    assert_eq!(item_said(&stand_in, "wqi_234")["status"], "in-progress");

    // Mark Done closes it; done, it's offered no more, and Mark Canceled is.
    click(cx, "item-finish");
    assert_eq!(sent(&stand_in), Some(json!({ "status": "done" })));
    assert!(item_said(&stand_in, "wqi_234")["doneAt"].is_number() && !shown(cx, "item-finish"));
    click(cx, "item-more");
    click(cx, "menu-item-Mark Canceled");
    assert_eq!(item_said(&stand_in, "wqi_234")["status"], "canceled");
    // Back in the queue it's under Canceled, listed once that chip is picked.
    click(cx, "window-up");
    assert!(!shown(cx, "item-wqi_234"));
    click(cx, "queue-chip-canceled");
    assert!(shown(cx, "item-wqi_234-status-canceled") && shown(cx, "item-wqi_234-priority-urgent") && shown(cx, "item-wqi_234-label-lbl_design"));
}

#[gpui::test]
fn an_items_title_and_description_are_written_in_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = queue(cx, &stand_in);
    let sent = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
    click(cx, "item-wqi_234");
    let seen = item_said(&stand_in, "wqi_234")["updated"]["at"].as_f64().unwrap();
    // The title is written where it is, and saved when the keyboard leaves it: no sheet.
    click(cx, "item-title");
    keys(cx, "secondary-a backspace");
    cx.simulate_input("Dark mode for Settings");
    assert!(sent(&stand_in).is_empty() && !shown(cx, "queue-sheet"));
    click(cx, "item-no-body");
    assert_eq!(sent(&stand_in), vec![json!({ "title": "Dark mode for Settings", "ifUpdated": seen })]);
    assert_eq!(title(&workspace, cx).as_deref(), Some("Dark mode for Settings"));
    // The description the same way; ⌘↩ saves it too.
    assert!(shown(cx, "item-body-editor"));
    cx.simulate_input("Every section, and the sheets.");
    keys(cx, "secondary-enter");
    let now = item_said(&stand_in, "wqi_234");
    let saved = sent(&stand_in).last().cloned().unwrap();
    assert_eq!(saved["body"], "Every section, and the sheets.");
    assert!(saved["ifUpdated"].as_f64().is_some_and(|at| at > seen), "over the item as the title's save left it");
    assert_eq!(now["body"], "Every section, and the sheets.");
    assert!(shown(cx, "item-body") && !shown(cx, "item-body-editor"));
    // Nothing changed, nothing is sent.
    click(cx, "item-title");
    click(cx, "item-body");
    keys(cx, "secondary-enter");
    assert_eq!(sent(&stand_in).len(), 2);
    // Saving and the changes on the page are history.
    let activity = page.read_with(cx, |page, _| page.activity());
    assert!(activity.iter().any(|entry| matches!(entry, kuvo::queue::Entry::Happened { words, .. } if words == "You renamed it")), "{activity:?}");
    assert!(activity.iter().any(|entry| matches!(entry, kuvo::queue::Entry::Happened { words, .. } if words == "You changed the description")), "{activity:?}");
    // A title the box won't take: why not, in its words, and the words stay.
    click(cx, "item-title");
    keys(cx, "secondary-a backspace");
    keys(cx, "secondary-enter");
    assert!(shown(cx, "queue-problem"));
}

/// A note or a reply says who wrote it with a face, as the list beside it does: a bot's own (on a
/// computer that's off too), a session's agent's logo, an initial for one no list has; yours has
/// none. It's all from the lists the app has: nothing more is asked.
#[gpui::test]
fn a_note_shows_the_face_of_the_bot_or_session_that_wrote_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_notes_by_everyone();
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-chip-in-progress");
    let asked = |stand_in: &StandIn| ["kuvo/bots", "kuvo/sessions"].map(|route| stand_in.seen_at("GET", route).len());
    let before = asked(&stand_in);
    cx.simulate_resize(size(px(1280.), px(3000.)));
    click(cx, "item-wqi_231");
    let faces = [
        ("item-note-1", "bot_mira"),
        ("item-note-1-reply-1", "codex-cli"),
        ("item-note-4", "bot_scout"),
        ("item-note-5", "claude-code"),
        ("item-note-6", "session"),
        ("item-note-7", "name"),
        ("item-note-8", "name"),
        ("item-note-9", "name"),
    ];
    let every = |cx: &mut VisualTestContext| {
        for (note, whose) in faces {
            let face = bounds(cx, &format!("{note}-by-{whose}")).unwrap_or_else(|| panic!("{note} has no face of {whose}"));
            let (card, name) = (bounds(cx, note).unwrap(), bounds(cx, &format!("{note}-name")).unwrap());
            assert!(face.right() <= name.left() && face.size == size(px(18.), px(18.)), "{note}: {face:?} {name:?}");
            assert!(name.right() < card.right() && name.size.height < px(24.), "{note}'s name stays on its line: {name:?} in {card:?}");
        }
        // (Yours start where what they say does.)
        for yours in ["item-note-0", "item-note-1-reply-0"] {
            assert_eq!(bounds(cx, &format!("{yours}-name")).unwrap().left(), bounds(cx, "item-note-1-by-bot_mira").unwrap().left(), "{yours}");
        }
    };
    every(cx);
    // The sessions working on it wear theirs too, with the dot of one at work at the row's end.
    let row = bounds(cx, "item-session-ses_signup-by-claude-code").expect("the session's logo");
    assert!(bounds(cx, "session-working-ses_signup").unwrap().left() > row.right() && shown(cx, "item-session-ses_cms-by-session"));
    // Written again in its place, a note keeps its face.
    page.update(cx, |page, cx| page.edit_note("wqi_231-note-2", cx));
    cx.run_until_parked();
    assert!(shown(cx, "note-editing") && shown(cx, "item-note-1-by-bot_mira"));
    page.update(cx, |page, cx| page.cancel_note(cx));
    // As in a narrow window.
    cx.simulate_resize(size(px(720.), px(3600.)));
    cx.run_until_parked();
    every(cx);
    assert_eq!(asked(&stand_in), before);
}

/// Each of an item's notes can be edited in its place and deleted once asked (#5261): Edit and
/// Delete show on the pointer, as the page's other rows show theirs; the box keeps each note's
/// number, and the activity says what changed without the words.
#[gpui::test]
fn a_note_is_edited_in_place_and_deleted_once_asked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let sent = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/work-queue/items/wqi_231");
    let point_at = |cx: &mut VisualTestContext, selector: &str| {
        let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.run_until_parked();
    };
    click(cx, "queue-chip-in-progress");
    click(cx, "item-wqi_231");
    let (first, second, third) = ("wqi_231-note-1", "wqi_231-note-2", "wqi_231-note-3");
    // Edit: its words in a box in its place; ⌘↩ saves them.
    point_at(cx, "item-note-1");
    click(cx, &format!("note-edit-{second}"));
    assert!(shown(cx, "note-editing") && shown(cx, "note-save"));
    keys(cx, "secondary-a backspace");
    cx.simulate_input("The email field keeps its value now.");
    keys(cx, "secondary-enter");
    assert_eq!(sent(&stand_in), vec![json!({ "noteEdit": { "id": second, "text": "The email field keeps its value now." } })]);
    assert!(!shown(cx, "note-editing"));
    let notes = |page: &Entity<QueueView>, cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.whole().map(|whole| whole.notes.iter().map(|note| (note.id.clone(), note.number, note.text.clone())).collect::<Vec<_>>()).unwrap_or_default());
    assert_eq!(notes(&page, cx)[1].2, "The email field keeps its value now.");
    // Cancel leaves one as it was.
    point_at(cx, "item-note-0");
    click(cx, &format!("note-edit-{first}"));
    cx.simulate_input(" More.");
    click(cx, "note-cancel");
    assert!(!shown(cx, "note-editing"));
    // So does Escape, from the box.
    point_at(cx, "item-note-0");
    click(cx, &format!("note-edit-{first}"));
    assert!(shown(cx, "note-editing"));
    keys(cx, "escape");
    assert!(!shown(cx, "note-editing") && shown(cx, "item-note-0"));
    assert_eq!(sent(&stand_in).len(), 1);
    // Delete asks first: Cancel keeps it, Delete deletes it.
    point_at(cx, "item-note-0");
    click(cx, &format!("note-delete-{first}"));
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::DeleteNote { item: "wqi_231".into(), note: first.into() }));
    click(cx, "sheet-cancel");
    assert_eq!(sent(&stand_in).len(), 1);
    point_at(cx, "item-note-0");
    click(cx, &format!("note-delete-{first}"));
    click(cx, "sheet-save");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "noteDelete": { "id": first } })));
    assert!(page.read_with(cx, |page, _| page.sheet().is_none()));
    // The others keep the numbers the box gave them.
    let left = notes(&page, cx);
    assert_eq!(left.iter().map(|(id, number, _)| (id.as_str(), *number)).collect::<Vec<_>>(), [(second, 2), (third, 3)]);
    let activity = page.read_with(cx, |page, _| page.activity());
    for words in ["You edited a comment", "You deleted a comment"] {
        assert!(activity.iter().any(|entry| matches!(entry, kuvo::queue::Entry::Happened { words: said, .. } if said == words)), "{words}: {activity:?}");
    }
    // A refusal says why, in the box's words, and the box is read again.
    let reads = stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_231").len();
    point_at(cx, "item-note-0");
    click(cx, &format!("note-edit-{second}"));
    keys(cx, "secondary-a backspace");
    keys(cx, "secondary-enter");
    assert!(shown(cx, "queue-problem") && shown(cx, "note-editing"));
    assert!(stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_231").len() > reads);
}

#[gpui::test]
fn a_save_over_an_item_changed_meanwhile_keeps_what_was_written(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    click(cx, "item-no-body");
    cx.simulate_input("My plan for it.");
    // Meanwhile an agent changes it.
    BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { priority: Some("high".into()), ..ItemChange::default() }).expect("changed meanwhile");
    keys(cx, "secondary-enter");
    // Not saved over it: said in one quiet line, and what was written is still there to save.
    assert_eq!(item_said(&stand_in, "wqi_234")["body"], "");
    assert!(shown(cx, "item-meanwhile") && page.read_with(cx, |page, _| page.changed_meanwhile()));
    assert_eq!(page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned()), "My plan for it.");
    assert!(shown(cx, "chip-priority") && item_said(&stand_in, "wqi_234")["priority"] == "high");
    // Saved on purpose, over the item as it is now.
    click(cx, "item-save-anyway");
    assert_eq!(item_said(&stand_in, "wqi_234")["body"], "My plan for it.");
    assert!(!shown(cx, "item-meanwhile"));
}

#[gpui::test]
fn only_what_the_box_says_may_be_done_is_offered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // An item of your own: everything.
    click(cx, "item-wqi_234-more");
    assert!(shown(cx, "menu-item-Mark Done") && shown(cx, "menu-item-Mark Canceled") && shown(cx, "menu-item-Backlog") && shown(cx, "menu-item-Delete"));
    keys(cx, "escape");

    // An issue: its words and its closing are GitHub's. From its row, no closing.
    click(cx, "item-wqi_233-more");
    assert!(!shown(cx, "menu-item-Mark Done") && !shown(cx, "menu-item-Mark Canceled") && shown(cx, "menu-item-Backlog") && shown(cx, "menu-item-Delete"));
    keys(cx, "escape");
    // On its page: no Mark Done, nothing to write in place, and its status's menu has the open ones alone.
    click(cx, "item-wqi_233");
    assert!(shown(cx, "item-head") && !shown(cx, "item-finish") && !shown(cx, "item-edit"));
    // Why, in the box's words, in a line of its own.
    assert!(shown(cx, "item-why"));
    assert_eq!(page.read_with(cx, |page, _| page.page_line("item-why")).as_deref(), Some("Its title, its description and closing it are GitHub's."));
    click(cx, "chip-status");
    assert!(shown(cx, "pick-backlog") && shown(cx, "pick-needs-you") && !shown(cx, "pick-done") && !shown(cx, "pick-canceled"));
    click(cx, "pick-backlog");
    assert_eq!(item_said(&stand_in, "wqi_233")["status"], "backlog");
    click(cx, "item-more");
    assert!(shown(cx, "menu-item-Delete") && !shown(cx, "menu-item-Mark Canceled"));
    keys(cx, "escape");

    // One GitHub closed: where it stands is GitHub's too. Only a delete is offered.
    click(cx, "window-up");
    click(cx, "queue-chip-done");
    click(cx, "item-wqi_250");
    assert_eq!(page.read_with(cx, |page, _| page.page_line("item-why")).as_deref(), Some("It's closed on GitHub: it's back where it stood once it's reopened there."));
    click(cx, "chip-status");
    assert_eq!(menu(&page, cx), None);
    click(cx, "chip-priority");
    assert_eq!(menu(&page, cx), None);
    assert!(!shown(cx, "item-finish") && !shown(cx, "item-edit") && !shown(cx, "chip-assignee"));
    click(cx, "item-more");
    assert!(shown(cx, "menu-item-Delete") && !shown(cx, "menu-item-Mark Canceled"));
    keys(cx, "escape");
    assert!(stand_in.seen_at("PATCH", "kuvo/work-queue/items/wqi_250").is_empty());

    // One on its way to another computer: only its delete, and why is said where that's said.
    click(cx, "window-up");
    click(cx, "queue-chip-open");
    click(cx, "item-wqi_241-more");
    assert!(shown(cx, "menu-item-Delete") && !shown(cx, "menu-item-Mark Done") && !shown(cx, "menu-item-Todo"));
    keys(cx, "escape");
    click(cx, "item-wqi_241");
    assert!(shown(cx, "item-handing") && !shown(cx, "item-why") && !shown(cx, "item-finish") && !shown(cx, "item-edit"));
    assert_eq!(page.read_with(cx, |page, _| page.page_line("item-handing")).as_deref(), Some("It's on its way to Wren on another computer: it can be changed there once it's arrived."));
    click(cx, "chip-status");
    assert_eq!(menu(&page, cx), None);
    // An item of your own has nothing to explain.
    click(cx, "window-up");
    click(cx, "item-wqi_234");
    assert!(!shown(cx, "item-why"));
}

#[gpui::test]
fn a_new_item_starts_as_the_box_says(cx: &mut TestAppContext) {
    // What an item added with nothing said starts as is the box's (`new`): New Item shows that.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.new_items_start("backlog", "low");
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-new");
    assert_eq!(page.read_with(cx, |page, _| (page.draft().status.clone(), page.draft().priority.clone())), (Some("backlog".into()), Some("low".into())));
    click(cx, "chip-priority");
    assert!(shown(cx, "pick-low-on"));
    keys(cx, "escape");
    cx.simulate_input("Later, maybe");
    keys(cx, "secondary-enter");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/items"), vec![json!({ "title": "Later, maybe", "status": "backlog", "priority": "low" })]);
    assert!(shown(cx, "item-wqi_263-status-backlog") && shown(cx, "item-wqi_263-priority-low"));
}

/// A label is changed and removed from the ⋯ menu of its own list, which says which one it means.
#[gpui::test]
fn a_labels_own_list_offers_to_change_and_remove_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-more");
    assert!(shown(cx, "menu-item-New Label…") && !shown(cx, "menu-item-Edit Docs…"), "none is meant in the whole queue");
    keys(cx, "escape");
    by_label(cx, "Docs");
    click(cx, "queue-more");
    assert!(shown(cx, "menu-item-Edit Docs…") && shown(cx, "menu-item-Remove Docs…"));
    click(cx, "menu-item-Edit Docs…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::EditLabel("lbl_docs".into())));
}

#[gpui::test]
fn deleting_an_item_and_bringing_it_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234-more");
    click(cx, "menu-item-Delete");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/work-queue/items/wqi_234").len(), 1);
    assert!(!shown(cx, "item-wqi_234"), "gone from its status");
    assert!(shown(cx, "queue-chip-todo-count-5") && !shown(cx, "group-deleted"), "counted again by the box");

    // It's kept under Deleted, listed from the ⋯ menu, with the way back and nothing else.
    click(cx, "queue-more");
    click(cx, "menu-item-Show Deleted");
    assert!(shown(cx, "group-deleted-count-2") && top(cx, "group-deleted") > top(cx, "group-backlog"));
    assert!(shown(cx, "item-wqi_234") && shown(cx, "item-wqi_234-restore") && !shown(cx, "item-wqi_234-more"));
    click(cx, "item-wqi_234-restore");
    assert_eq!(stand_in.seen_at("POST", "kuvo/work-queue/items/wqi_234/restore").len(), 1);
    assert!(top(cx, "item-wqi_234") < top(cx, "group-backlog"), "back in its status");
    assert!(!shown(cx, "item-wqi_234-restore"));

    // A deleted item's page says so, offers only to bring it back, and does.
    click(cx, "item-wqi_262");
    assert!(shown(cx, "item-deleted") && !shown(cx, "item-finish") && !shown(cx, "item-edit") && !shown(cx, "item-more"));
    assert_eq!(page.read_with(cx, |page, _| page.page_line("item-deleted")).as_deref(), Some("Deleted 1d ago. It's deleted: bring it back to change it."));
    click(cx, "chip-status");
    assert_eq!(menu(&page, cx), None);
    click(cx, "item-restore");
    assert!(!shown(cx, "item-deleted") && shown(cx, "item-finish"));
    assert!(item_said(&stand_in, "wqi_262").get("removed").is_none());
}

#[gpui::test]
fn a_new_item_is_written_and_its_chips_picked_by_their_menus(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let posted = |stand_in: &StandIn| bodies(stand_in, "POST", "kuvo/work-queue/items");
    click(cx, "queue-new");
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::New));
    for chip in ["chip-status", "chip-priority", "chip-assignee", "chip-due", "chip-labels", "create-more"] {
        assert!(shown(cx, chip), "{chip}");
    }
    // Sent as written: with no title the box says why not, in its words, and the sheet stays.
    keys(cx, "secondary-enter");
    assert!(shown(cx, "sheet-error") && shown(cx, "queue-sheet"));
    assert_eq!(posted(&stand_in), vec![json!({ "title": "", "status": "todo", "priority": "normal" })]);

    // The keyboard is in the title; Return goes on to the description.
    cx.simulate_input("A status page");
    keys(cx, "enter");
    cx.simulate_input("Uptime, and what's wrong now.");
    assert!(shown(cx, "queue-sheet") && posted(&stand_in).len() == 1);

    // Each chip opens its menu, and a number picks: the second status, the first priority.
    click(cx, "chip-status");
    assert!(shown(cx, "picker-status") && shown(cx, "pick-todo-on") && shown(cx, "pick-canceled"));
    keys(cx, "2");
    assert_eq!(menu(&page, cx), None);
    click(cx, "chip-priority");
    assert!(shown(cx, "pick-normal-on"));
    keys(cx, "1");
    // After a menu the keyboard is back where it was: in the description.
    cx.simulate_input(" More soon.");
    assert_eq!(page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned()), "Uptime, and what's wrong now. More soon.");
    // Who it's for (the first is no one; each coding agent by its own mark), and when it's due.
    click(cx, "chip-assignee");
    assert!(shown(cx, "agent-mark-claude") && shown(cx, "agent-mark-codex") && shown(cx, "agent-mark-cursor"));
    keys(cx, "2");
    click(cx, "chip-due");
    assert!(shown(cx, "pick-today") && shown(cx, "pick-tomorrow") && shown(cx, "pick-week") && shown(cx, "pick-none-on"));
    keys(cx, "1");
    // Labels: several, and one made from what's typed; Escape closes the menu, not the sheet.
    click(cx, "chip-labels");
    keys(cx, "1");
    assert_eq!(menu(&page, cx), Some(Field::Labels));
    cx.simulate_input("Perf");
    assert!(shown(cx, "pick-make") && !shown(cx, "pick-lbl_bug"));
    keys(cx, "enter");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/labels"), vec![json!({ "add": "Perf" })]);
    assert!(shown(cx, "pick-lbl_n1-on") && shown(cx, "pick-lbl_bug-on"));
    keys(cx, "escape");
    assert_eq!(menu(&page, cx), None);
    assert!(shown(cx, "queue-sheet"));
    assert_eq!(page.read_with(cx, |page, _| page.draft().clone()), kuvo::queue::Draft { status: Some("in-review".into()), priority: Some("urgent".into()), labels: vec!["lbl_bug".into(), "lbl_n1".into()], assignee: Some(("bot".into(), "bot_mira".into())), due: Some("2026-11-14".into()) });

    // ⌘↩ makes it: everything picked is sent, and whose queue it goes in is the box's to decide.
    keys(cx, "secondary-enter");
    assert!(!shown(cx, "queue-sheet"));
    assert_eq!(
        posted(&stand_in).last(),
        Some(&json!({ "title": "A status page", "body": "Uptime, and what's wrong now. More soon.", "status": "in-review", "priority": "urgent", "labels": ["lbl_bug", "lbl_n1"], "assignee": { "kind": "bot", "id": "bot_mira" }, "due": "2026-11-14" }))
    );
    // It's in the queue as the box made it: numbered by the box, under In review.
    assert!(top(cx, "item-wqi_263") > top(cx, "item-wqi_235") && top(cx, "item-wqi_263") < top(cx, "group-in-progress"));
    for part in ["item-wqi_263-status-in-review", "item-wqi_263-priority-urgent", "item-wqi_263-label-lbl_bug", "item-wqi_263-assignee", "item-wqi_263-due"] {
        assert!(shown(cx, part), "{part}");
    }

    // Escape closes the sheet with nothing sent.
    click(cx, "queue-new");
    cx.simulate_input("Never mind");
    keys(cx, "escape");
    assert!(!shown(cx, "queue-sheet"));
    assert_eq!(posted(&stand_in).len(), 2);
}

#[gpui::test]
fn create_more_keeps_the_sheet_open_for_the_next_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // With a status's chip on, a new item starts there.
    click(cx, "queue-chip-backlog");
    click(cx, "queue-new");
    assert_eq!(page.read_with(cx, |page, _| page.draft().status.clone()).as_deref(), Some("backlog"));
    click(cx, "create-more");
    click(cx, "sheet-title-field");
    cx.simulate_input("One");
    keys(cx, "secondary-enter");
    // Made, and said so; the sheet stays, its text cleared, the keyboard back in the title.
    assert!(shown(cx, "queue-sheet") && shown(cx, "sheet-created") && shown(cx, "item-wqi_263"));
    assert_eq!(page.read_with(cx, |page, cx| page.item_fields().0.read(cx).text().to_owned()), "");
    cx.simulate_input("Two");
    click(cx, "sheet-save");
    assert!(shown(cx, "queue-sheet") && shown(cx, "item-wqi_264"));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/items"), vec![json!({ "title": "One", "status": "backlog", "priority": "normal" }), json!({ "title": "Two", "status": "backlog", "priority": "normal" })]);
    keys(cx, "escape");
    assert!(!shown(cx, "queue-sheet"));
}

#[gpui::test]
fn labels_are_made_changed_and_removed_through_the_box(cx: &mut TestAppContext) {
    // A box with none: there are no labels until you make one, and it says so.
    let stand_in = StandIn::empty(Replies::Never);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let sent = |stand_in: &StandIn| bodies(stand_in, "POST", "kuvo/work-queue/labels");
    assert!(!shown(cx, "queue-filter"), "nothing to filter by");
    // New Item's Labels menu says there are none, and makes the first from what's typed.
    click(cx, "queue-new");
    click(cx, "chip-labels");
    assert!(shown(cx, "picker-empty") && !shown(cx, "pick-make"));
    cx.simulate_input("Bug");
    click(cx, "pick-make");
    assert_eq!(sent(&stand_in), vec![json!({ "add": "Bug" })]);
    assert!(shown(cx, "pick-lbl_n1-on"));
    assert_eq!(page.read_with(cx, |page, _| page.draft().labels.clone()), vec!["lbl_n1".to_owned()]);
    keys(cx, "escape escape");
    assert!(!shown(cx, "queue-sheet"));

    // The ⋯ menu's New Label… makes one, in a colour picked.
    assert!(offers_label(cx, "Bug"));
    new_label(cx);
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::NewLabel));
    cx.simulate_input("Design");
    click(cx, "color-violet");
    assert!(shown(cx, "color-violet-on"));
    keys(cx, "enter");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "add": "Design", "color": "violet" })));
    assert!(!shown(cx, "queue-sheet") && offers_label(cx, "Design"));
    // A name the box won't take: its words, in the sheet.
    click(cx, "queue-more");
    click(cx, "menu-item-New Label…");
    cx.simulate_input("design");
    keys(cx, "enter");
    assert!(shown(cx, "sheet-error") && shown(cx, "queue-sheet"));
    keys(cx, "escape");

    // Its own list's ⋯ menu renames and recolours it.
    by_label(cx, "Design");
    click(cx, "queue-more");
    click(cx, "menu-item-Edit Design…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::EditLabel("lbl_n2".into())));
    assert!(shown(cx, "color-violet-on"));
    keys(cx, "secondary-a backspace");
    cx.simulate_input("Look");
    click(cx, "color-sky");
    click(cx, "sheet-save");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "change": "lbl_n2", "name": "Look", "color": "sky" })));
    assert_eq!(said(&stand_in, "kuvo/work-queue/labels")["labels"][1], json!({ "id": "lbl_n2", "name": "Look", "color": "sky" }));

    // Removing it is asked first, and takes its list with it.
    assert!(shown(cx, "queue-empty") && label_says(cx, "Look", 0));
    click(cx, "queue-more");
    click(cx, "menu-item-Remove Look…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::RemoveLabel("lbl_n2".into())));
    assert!(shown(cx, "sheet-removes"));
    assert_eq!(sent(&stand_in).len(), 4, "nothing is removed until it's said");
    click(cx, "sheet-save");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "remove": "lbl_n2" })));
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::List(Scope::All));
    assert!(!offers_label(cx, "Look") && offers_label(cx, "Bug"));
}

#[gpui::test]
fn removing_a_label_takes_it_off_every_item(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(shown(cx, "item-wqi_231-label-lbl_bug") && shown(cx, "item-wqi_233-label-lbl_bug"));
    by_label(cx, "Bug");
    click(cx, "queue-more");
    click(cx, "menu-item-Remove Bug…");
    // Cancel leaves it.
    click(cx, "sheet-cancel");
    assert!(offers_label(cx, "Bug") && bodies(&stand_in, "POST", "kuvo/work-queue/labels").is_empty());
    click(cx, "queue-more");
    click(cx, "menu-item-Remove Bug…");
    keys(cx, "enter");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/labels"), vec![json!({ "remove": "lbl_bug" })]);
    assert!(!offers_label(cx, "Bug") && !shown(cx, "item-wqi_231-label-lbl_bug") && !shown(cx, "item-wqi_233-label-lbl_bug"));
    // The items stay, with their other labels.
    assert!(shown(cx, "item-wqi_231") && shown(cx, "item-wqi_233-label-lbl_design") && label_says(cx, "Design", 5));
}

#[gpui::test]
fn a_long_list_of_labels_scrolls_and_narrows_as_its_typed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.many_labels();
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-new");
    click(cx, "chip-labels");
    // The menu stays its own height, inside the window; what's past its end is reached by typing.
    let (menu, window) = (bounds(cx, "picker-labels").expect("the menu"), cx.update(|window, _| window.viewport_size()));
    assert!(menu.size.height < px(400.) && menu.bottom() <= window.height);
    assert!(bounds(cx, "pick-lbl_m13").is_none_or(|row| row.top() >= menu.bottom() || !menu.contains(&row.center())));
    cx.simulate_input("edit");
    assert!(shown(cx, "pick-lbl_m13") && !shown(cx, "pick-lbl_bug"));
    keys(cx, "enter");
    assert_eq!(page.read_with(cx, |page, _| page.draft().labels.clone()), vec!["lbl_m13".to_owned()]);
    // Typed over, a number is part of the name: it picks nothing.
    cx.simulate_input("a11y 2");
    assert_eq!(page.read_with(cx, |page, cx| page.picker_field().read(cx).text().to_owned()), "a11y 2");
    assert_eq!(page.read_with(cx, |page, _| page.draft().labels.len()), 1);
}

#[gpui::test]
fn a_due_day_is_red_only_where_the_box_says_its_late(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // Late is the box's word (`overdue`): yesterday's, still open, is red; one to come isn't.
    assert!(shown(cx, "item-wqi_235-due-late") && shown(cx, "item-wqi_231-due") && !shown(cx, "item-wqi_231-due-late"));
    assert_eq!((item_said(&stand_in, "wqi_235")["overdue"].clone(), item_said(&stand_in, "wqi_251").get("overdue").cloned()), (json!(true), None));
    // A closed item whose day is gone by isn't late, nor is a deleted one: the app works none of it out.
    click(cx, "queue-more");
    click(cx, "menu-item-Show Deleted");
    assert!(shown(cx, "item-wqi_262-due") && !shown(cx, "item-wqi_262-due-late"));
    click(cx, "queue-chip-done");
    assert!(shown(cx, "item-wqi_251-due") && !shown(cx, "item-wqi_251-due-late"));
    // On its page too.
    click(cx, "item-wqi_251");
    assert!(shown(cx, "chip-due"));
}

#[gpui::test]
fn a_changes_answer_keeps_the_sessions_already_known(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // A change's answer names its sessions "New Session", none at work; the view says them again
    // when it's read, which fails here: what the app knew of them stays.
    stand_in.queue_readable(false);
    click(cx, "item-wqi_231-more");
    click(cx, "menu-item-In review");
    assert_eq!(item_said(&stand_in, "wqi_231")["status"], "in-review");
    assert!(shown(cx, "item-wqi_231-status-in-review") && shown(cx, "item-working-wqi_231"), "still at work, as it was");
    let sessions = page.read_with(cx, |page, _| match page.said() {
        kuvo::areas::Reading::Ready(said) => said.items.iter().find(|item| item.id == "wqi_231").map(|item| item.sessions.clone()).unwrap_or_default(),
        _ => Vec::new(),
    });
    assert_eq!(sessions.iter().map(|session| (session.title.as_str(), session.working)).collect::<Vec<_>>(), vec![("Fix the sign-up form wiping on a taken email", true), ("Move the blog to the new CMS", false)]);
    // Closed, the box unlinks everyone: none is kept then.
    click(cx, "item-wqi_231-more");
    click(cx, "menu-item-Mark Done");
    // (Done's list is the box's, read once it can be.)
    stand_in.queue_readable(true);
    click(cx, "queue-chip-done");
    assert!(shown(cx, "item-wqi_231-status-done") && !shown(cx, "item-working-wqi_231"));
}

#[gpui::test]
fn assigning_your_own_item_to_a_bot_moves_it_to_that_bots_queue(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-new");
    cx.simulate_input("Mine for now");
    keys(cx, "secondary-enter");
    assert_eq!(item_said(&stand_in, "wqi_263")["owner"], "usr_you");
    click(cx, "item-wqi_263");
    // For a bot of this box, the box hands it on: it's in that bot's queue from then.
    click(cx, "chip-assignee");
    click(cx, "pick-bot_mira");
    let item = item_said(&stand_in, "wqi_263");
    assert_eq!((item["owner"].as_str(), item["handedBy"].as_str()), (Some("ses_mira"), Some("usr_you")));
    assert!(page.read_with(cx, |page, _| page.activity()).iter().any(|entry| matches!(entry, kuvo::queue::Entry::Happened { words, .. } if words == "You assigned it to Mira")));

    // Your own list is an owner the box names ("Your own"): one to filter by, as any other.
    click(cx, "window-up");
    click(cx, "queue-new");
    cx.simulate_input("Mine still");
    keys(cx, "secondary-enter");
    click(cx, "queue-filter");
    click(cx, "menu-item-Your own");
    assert!(shown(cx, "item-wqi_264") && !shown(cx, "item-wqi_263") && !shown(cx, "item-wqi_231"));
}

#[gpui::test]
fn a_label_is_made_from_the_menu_on_an_items_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    click(cx, "side-labels");
    cx.simulate_input("Infra");
    assert!(shown(cx, "pick-make") && !shown(cx, "pick-lbl_bug"));
    keys(cx, "enter");
    // Made by the box, then put on the item; the menu stays for more.
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/labels"), vec![json!({ "add": "Infra" })]);
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234"), vec![json!({ "labels": ["lbl_n1"] })]);
    assert_eq!(menu(&page, cx), Some(Field::Labels));
    assert!(shown(cx, "pick-lbl_n1-on"));
    // A name the box won't take is said in the menu, in its words.
    cx.simulate_input("  ");
    cx.simulate_input("infra");
    assert!(!shown(cx, "pick-make"), "one of that name is there already");
    keys(cx, "escape");
    click(cx, "window-up");
    assert!(shown(cx, "item-wqi_234-label-lbl_n1"));
}

#[gpui::test]
fn a_status_this_app_has_never_heard_of_is_listed_as_the_box_says(cx: &mut TestAppContext) {
    // A newer box lists a status of its own: its group and chip are there, in its place, and it's
    // one of the statuses an item can be given.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.newer_status();
    let (_workspace, page, cx) = queue(cx, &stand_in);
    for part in ["group-blocked", "item-wqi_227", "item-wqi_227-status-blocked", "queue-chip-blocked-count-1"] {
        assert!(shown(cx, part), "{part}");
    }
    assert!(top(cx, "group-waiting") < top(cx, "group-blocked") && top(cx, "group-blocked") < top(cx, "group-todo"));
    click(cx, "item-wqi_234");
    click(cx, "chip-status");
    click(cx, "pick-blocked");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234"), vec![json!({ "status": "blocked" })]);
    assert_eq!(menu(&page, cx), None);
    click(cx, "window-up");
    assert!(shown(cx, "item-wqi_234-status-blocked"));
    // Its group holds both now, under the box's name for it, with the box's count; its chip too.
    assert!(shown(cx, "queue-chip-blocked-count-2") && top(cx, "item-wqi_227") > top(cx, "group-blocked") && top(cx, "item-wqi_234") < top(cx, "group-todo"));
    click(cx, "queue-chip-blocked");
    assert!(shown(cx, "queue-chip-blocked-on") && shown(cx, "item-wqi_227") && shown(cx, "item-wqi_234") && !shown(cx, "item-wqi_233"));
}

#[gpui::test]
fn which_statuses_close_an_item_and_a_labels_colours_are_the_boxs(cx: &mut TestAppContext) {
    // A newer box lists a closed status (Shelved) and a label colour (teal) this app has never
    // heard of: Shelved is a closed chip with Done and Canceled, is offered wherever closing is, and teal is
    // one of the colours a label may be. The app keeps no list of its own of either.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.newer_closed_status();
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(!shown(cx, "group-shelved") && !shown(cx, "item-wqi_225"));
    assert!(shown(cx, "queue-chip-shelved-count-1"));
    assert!(shown(cx, "queue-chip-open-count-19"), "the box's count of what's open");
    scroll_chips_to_the_end(cx);
    click(cx, "queue-chip-shelved");
    assert!(shown(cx, "item-wqi_225-status-shelved"));
    scroll_chips(cx, 2000.);
    click(cx, "queue-chip-open");

    // From a row: each closed status, by the box's name.
    click(cx, "item-wqi_234-more");
    assert!(shown(cx, "menu-item-Mark Done") && shown(cx, "menu-item-Mark Canceled") && shown(cx, "menu-item-Mark Shelved"));
    click(cx, "menu-item-Mark Shelved");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").last(), Some(&json!({ "status": "shelved" })));

    // On its page, shelved: Mark Done is its button, and Mark Canceled is in its menu; Mark
    // Shelved is offered no more.
    scroll_chips_to_the_end(cx);
    click(cx, "queue-chip-shelved");
    click(cx, "item-wqi_234");
    assert!(shown(cx, "item-finish"));
    click(cx, "item-more");
    assert!(shown(cx, "menu-item-Mark Canceled") && !shown(cx, "menu-item-Mark Shelved"));
    keys(cx, "escape");
    click(cx, "window-up");

    // A label in the box's colours, teal among them.
    new_label(cx);
    cx.simulate_input("Ops");
    click(cx, "color-teal");
    keys(cx, "enter");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/labels").last(), Some(&json!({ "add": "Ops", "color": "teal" })));
}

#[gpui::test]
fn an_item_in_a_status_the_view_doesnt_list_isnt_hidden(cx: &mut TestAppContext) {
    // One kept as it came from a newer box, in a status this box's view doesn't list: it has a
    // group of its own, after the rest, under the name it came by.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.unlisted_status();
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "group-todo");
    click(cx, "group-backlog");
    assert!(shown(cx, "group-triage") && shown(cx, "item-wqi_226") && shown(cx, "item-wqi_226-status-triage"));
    assert!(top(cx, "group-triage") > top(cx, "group-backlog"));
    click(cx, "item-wqi_226");
    assert!(shown(cx, "item-head") && shown(cx, "chip-status"));
}

#[gpui::test]
fn every_day_is_counted_from_the_boxs_today_never_this_computers(cx: &mut TestAppContext) {
    // The box says it's the 16th (its own zone, or its own clock); this computer's is the 14th.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.box_today("2026-11-16");
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // A row's due words follow the box: the 16th is today, and the 13th is no "Yesterday".
    assert!(shown(cx, "item-wqi_231-due:Today") && shown(cx, "item-wqi_235-due:Nov 13") && !shown(cx, "item-wqi_235-due:Yesterday"));
    // So do the chip on its page and the menu's days: Today, Tomorrow and In a week from the 16th.
    click(cx, "item-wqi_234");
    let sent = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").last().cloned();
    click(cx, "chip-due");
    keys(cx, "1");
    assert_eq!(sent(&stand_in), Some(json!({ "due": "2026-11-16" })));
    assert!(shown(cx, "chip-due:Today"));
    click(cx, "chip-due");
    assert!(shown(cx, "pick-today-on"));
    keys(cx, "2");
    assert_eq!(sent(&stand_in), Some(json!({ "due": "2026-11-17" })));
    assert!(shown(cx, "chip-due:Tomorrow"));
    click(cx, "chip-due");
    keys(cx, "3");
    assert_eq!(sent(&stand_in), Some(json!({ "due": "2026-11-23" })));
    assert!(shown(cx, "chip-due:Nov 23"));
    // A new item's too.
    click(cx, "window-up");
    click(cx, "queue-new");
    click(cx, "chip-due");
    keys(cx, "2");
    assert!(shown(cx, "chip-due:Tomorrow"));
    cx.simulate_input("Soon");
    keys(cx, "secondary-enter");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/items").last().map(|body| body["due"].clone()), Some(json!("2026-11-17")));
}

#[gpui::test]
fn a_narrow_windows_row_shows_less_and_keeps_its_title(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(shown(cx, "item-wqi_235-label-lbl_launch"));
    let wide = bounds(cx, "item-wqi_235-title").expect("its title").size.width;
    cx.simulate_resize(size(px(1040.), px(1800.)));
    cx.run_until_parked();
    // One label, then how many more.
    assert!(shown(cx, "item-wqi_235-label-lbl_docs") && !shown(cx, "item-wqi_235-label-lbl_launch") && shown(cx, "item-wqi_235-more-labels"));
    assert!(bounds(cx, "item-wqi_235-title").expect("its title").size.width > px(120.));
    // Narrower, with the bots and sessions still beside it: no label. What says most stays: its
    // status, priority, who it's for and its due day.
    cx.simulate_resize(size(px(760.), px(1800.)));
    cx.run_until_parked();
    assert!(shown(cx, "area-sidebar") && !shown(cx, "item-wqi_235-label-lbl_docs") && !shown(cx, "item-wqi_235-more-labels"));
    for part in ["item-wqi_235-status-in-review", "item-wqi_235-priority-high", "item-wqi_235-assignee", "item-wqi_235-due-late", "item-wqi_235-more"] {
        assert!(shown(cx, part), "{part}");
    }
    // Its title still has room, and nothing runs past the window.
    let title = bounds(cx, "item-wqi_235-title").expect("its title");
    assert!(title.size.width > px(120.) && title.size.width < wide);
    assert!(bounds(cx, "item-wqi_235-more").expect("its menu").right() <= px(760.));
    // Narrower still, the status chips stay one row that scrolls sideways (#5493): none runs
    // past the window once it's scrolled to.
    cx.simulate_resize(size(px(640.), px(1800.)));
    cx.run_until_parked();
    scroll_chips_to_the_end(cx);
    assert!(bounds(cx, "queue-chip-canceled").expect("its last chip").right() <= px(640.));
}

/// #5493: the pill that's on scrolls into view when it's off-screen, as when it's chosen from
/// elsewhere rather than clicked (and Open again when the pills are cleared).
#[gpui::test]
fn the_pill_that_is_on_scrolls_into_view_when_chosen_from_elsewhere(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    cx.simulate_resize(size(px(640.), px(1800.)));
    cx.run_until_parked();
    let inside = |cx: &mut VisualTestContext, id: &str| {
        let (row, pill) = (bounds(cx, "queue-chips").expect("the pills"), bounds(cx, id).unwrap_or_else(|| panic!("{id}")));
        pill.left() >= row.left() && pill.right() <= row.right() + px(0.5)
    };
    assert!(inside(cx, "queue-chip-open") && !inside(cx, "queue-chip-canceled"), "the last pill starts out of sight");
    page.update(cx, |page, cx| page.act(kuvo::queue::Act::PickStatus("canceled".into()), cx));
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(inside(cx, "queue-chip-canceled"), "the pill chosen is in view");
    page.update(cx, |page, cx| page.act(kuvo::queue::Act::OpenOnly, cx));
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(inside(cx, "queue-chip-open"), "Open is back in view when the pills are cleared");
}

/// The status pills scrolled sideways as far as they go, as the wheel or a trackpad does.
fn scroll_chips_to_the_end(cx: &mut VisualTestContext) {
    scroll_chips(cx, -2000.);
}

/// The pills scrolled sideways by `by` (negative: towards the last).
fn scroll_chips(cx: &mut VisualTestContext, by: f32) {
    let row = bounds(cx, "queue-chips").expect("the pills");
    cx.simulate_event(gpui::ScrollEvent { position: row.center(), delta: gpui::ScrollDelta::Pixels(gpui::point(px(by), px(0.))), ..Default::default() });
    cx.run_until_parked();
}

#[gpui::test]
fn a_queue_that_cant_be_read_says_so_and_is_read_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.queue_readable(false);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // (`503`: its computer can't say it now. Loading, once in the window: never a failure, nor empty.)
    assert!(loading_once_in_the_page(cx) && !shown(cx, "queue-failed") && !shown(cx, "queue-empty"));
    assert!(!shown(cx, "group-todo") && !shown(cx, "queue-new") && !shown(cx, "queue-chips"));
    // Read again as the area is shown again.
    stand_in.queue_readable(true);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "column-queue");
    assert!(shown(cx, "group-todo") && !shown(cx, "queue-failed") && shown(cx, "queue-new"));
}

/// Its computer starts again while the Work Queue is open, and can't say its counts for a moment:
/// the list and its counts from before aren't drawn as now (nor as none) until it answers, and
/// then they're the box's again, at once.
#[gpui::test]
fn a_queue_open_across_a_restart_shows_loading_until_its_computer_answers_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _page, cx) = queue(cx, &stand_in);
    assert!(shown(cx, "group-todo") && shown(cx, "queue-chip-open-count-19") && label_says(cx, "Design", 5));

    // It started again: its counts and its Work Queue can't be read yet (as its follow hears).
    stand_in.starting(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(loading_once_in_the_page(cx), "loading, said once, while it starts");
    for before in ["group-todo", "queue-filter", "queue-chip-open-count-19", "queue-chip-todo-count-6", "queue-empty", "queue-chip-open-count-0", "queue-failed"] {
        assert!(!shown(cx, before), "{before} drawn while its computer starts");
    }
    assert!(workspace.read_with(cx, |workspace, cx| workspace.waiting_unconfirmed(Area::Queue, cx)));

    // Still starting when read again: no change, nothing drawn as confirmed meanwhile.
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(loading_once_in_the_page(cx) && !shown(cx, "queue-chip-open-count-19"));

    // The box answers its counts again: the Work Queue is read again with them, by itself.
    stand_in.starting(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "group-todo") && shown(cx, "queue-chip-open-count-19") && label_says(cx, "Design", 5));
    assert!(!shown(cx, "queue-starting") && !shown(cx, "queue-loading"));
    assert!(!workspace.read_with(cx, |workspace, cx| workspace.waiting_unconfirmed(Area::Queue, cx)));
}

/// A real failure (not a computer starting) isn't drawn as loading: it says so, with Try Again,
/// and Try Again reads it.
#[gpui::test]
fn a_queue_that_fails_outright_says_so_with_try_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.queue_broken(true);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(shown(cx, "queue-failed") && shown(cx, "queue-failed-retry"));
    assert!(!shown(cx, "queue-loading") && !shown(cx, "queue-empty") && !shown(cx, "queue-chip-open-count-0"));
    stand_in.queue_broken(false);
    click(cx, "queue-failed-retry");
    assert!(shown(cx, "group-todo") && shown(cx, "queue-chip-open-count-19") && !shown(cx, "queue-failed"));
}

/// The saved list is gone from the person's only computer: the page says so with one way on, asks
/// first with what it does, and the empty list opens. Nothing is drawn as an empty list before that.
#[gpui::test]
fn a_missing_queue_on_the_only_computer_can_start_empty(cx: &mut TestAppContext) {
    use kuvo::stand_in::queue::Missing;
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.queue_missing(Some(Missing::Fails));
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let asked = || bodies(&stand_in, "POST", "kuvo/work-queue/start-empty").iter().map(|body| body["confirm"] == true).collect::<Vec<_>>();
    assert!(shown(cx, "queue-missing") && shown(cx, "queue-start-empty"));
    for other in ["queue-failed", "queue-failed-retry", "queue-loading", "queue-empty", "queue-new", "queue-chip-open-count-0"] {
        assert!(!shown(cx, other), "{other} drawn over a missing list");
    }
    assert!(asked().iter().all(|confirmed| !confirmed), "looking changes nothing");

    // Asked first; Cancel and Escape change nothing.
    click(cx, "queue-start-empty");
    assert!(shown(cx, "sheet-title") && shown(cx, "sheet-removes"));
    click(cx, "sheet-cancel");
    click(cx, "queue-start-empty");
    keys(cx, "escape");
    assert!(!shown(cx, "sheet-title") && shown(cx, "queue-missing") && !asked().contains(&true));

    // It fails: said in the sheet, which stays; pressed again once it can, the empty list opens.
    click(cx, "queue-start-empty");
    click(cx, "sheet-save");
    assert!(shown(cx, "sheet-error") && shown(cx, "sheet-title"));
    stand_in.queue_missing(Some(Missing::Alone));
    click(cx, "sheet-save");
    assert!(!shown(cx, "sheet-title") && !shown(cx, "queue-missing") && shown(cx, "queue-new"));
    assert_eq!(asked().iter().filter(|confirmed| **confirmed).count(), 2);
}

/// Another computer may have the list, or this one's Kuvo can't start it empty: it isn't offered.
#[gpui::test]
fn a_missing_queue_that_may_come_back_never_offers_an_empty_one(cx: &mut TestAppContext) {
    use kuvo::stand_in::queue::Missing;
    for missing in [Missing::Elsewhere, Missing::Older] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.queue_missing(Some(missing));
        let (_workspace, _page, cx) = queue(cx, &stand_in);
        assert!(shown(cx, "queue-failed") && shown(cx, "queue-failed-retry") && !shown(cx, "queue-start-empty") && !shown(cx, "queue-empty"));
        // The other computer is on again: Try Again reads the list.
        stand_in.queue_missing(None);
        click(cx, "queue-failed-retry");
        assert!(shown(cx, "group-todo") && !shown(cx, "queue-failed"));
    }
}

/// While the Work Queue is read (first, or its computer starting): one quiet loading line, the
/// page's, and nothing else in the sidebar beside it (#5881: it was said twice, the second time
/// asking you to try again while the app already did).
fn loading_once_in_the_page(cx: &mut VisualTestContext) -> bool {
    let (Some(line), Some(sidebar)) = (bounds(cx, "queue-loading"), bounds(cx, "area-sidebar")) else { return false };
    line.left() >= sidebar.right() && !shown(cx, "queue-starting")
}

#[gpui::test]
fn a_box_with_no_items_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::empty(Replies::Never);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // A status with nothing in it leaves no band; its chip is there, at none.
    assert!(shown(cx, "queue-empty") && shown(cx, "queue-chip-todo-count-0") && shown(cx, "queue-chip-open-count-0") && !shown(cx, "group-todo") && !shown(cx, "group-deleted"));
    // Nothing to filter by: no filter is offered. An item can be added.
    assert!(!shown(cx, "queue-filter") && shown(cx, "queue-new"));
}

#[gpui::test]
fn every_count_drawn_is_the_boxs_never_the_apps(cx: &mut TestAppContext) {
    // A box counts what a view may not list whole: where its count and its list differ, the count
    // drawn is the box's.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.count_status("todo", 41);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(shown(cx, "queue-chip-todo-count-41") && !shown(cx, "queue-chip-todo-count-6"));
    assert!(shown(cx, "queue-chip-backlog-count-7"));
}

#[gpui::test]
fn a_change_whose_reread_fails_keeps_what_the_box_answered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // The box takes the change, then can't be read: the item stays where the box put it.
    stand_in.queue_readable(false);
    click(cx, "item-wqi_234-more");
    click(cx, "menu-item-Backlog");
    assert_eq!(item_said(&stand_in, "wqi_234")["status"], "backlog");
    assert!(top(cx, "item-wqi_234") > top(cx, "group-backlog"), "under Backlog, as the box answered");
}

/// The page as the app runs it: what it asks of the box is answered off the window's thread, so an
/// answer can come after you've gone elsewhere.
mod live {
    use super::*;
    use gpui::{AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Window, div};
    use kuvo::areas::Reading;
    use kuvo::queue::Act;
    use kuvo_box::work_queue::ItemChange;

    fn save_key(cx: &gpui::App) -> gpui::Keystroke {
        gpui::Keystroke::parse_with_os("secondary-enter", cx.platform_info().os).unwrap()
    }

    struct Host {
        page: Entity<QueueView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.page.clone())
        }
    }

    fn host<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<QueueView>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let client = BoxClient::new(stand_in.clone());
        let said = client.work_queue_view().expect("the stand-in's queue");
        let (host, cx) = cx.add_window_view(|_, cx| Host { page: cx.new(|cx| QueueView::new(client, true, cx)) });
        let page = host.read_with(cx, |host, _| host.page.clone());
        cx.simulate_resize(size(px(1280.), px(1600.)));
        page.update(cx, |page, cx| {
            page.set_now(NOW);
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        (page, cx)
    }

    fn done() -> Box<ItemChange> {
        Box::new(ItemChange { status: Some("done".into()), ..ItemChange::default() })
    }

    /// Before the box's first answer: one quiet line, and nothing that acts on a list not there yet
    /// (no tabs, search, filters or menus); they come with the list.
    #[gpui::test]
    fn the_first_load_shows_one_quiet_line_and_its_controls_come_with_the_list(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let stand_in = StandIn::at(Replies::Never, NOW);
        let client = BoxClient::new(stand_in.clone());
        let said = client.work_queue_view().expect("the stand-in's queue");
        let (host, cx) = cx.add_window_view(|_, cx| Host { page: cx.new(|cx| QueueView::new(client, true, cx)) });
        let page = host.read_with(cx, |host, _| host.page.clone());
        cx.simulate_resize(size(px(1280.), px(900.)));
        cx.run_until_parked();
        assert!(shown(cx, "queue-loading"));
        for control in ["queue-head", "queue-search", "queue-more", "queue-filter", "queue-new"] {
            assert!(!shown(cx, control), "{control} before there's a list");
        }
        page.update(cx, |page, cx| page.set_said(Reading::Ready(said), cx));
        cx.run_until_parked();
        assert!(!shown(cx, "queue-loading"));
        assert!(shown(cx, "queue-head") && shown(cx, "queue-search") && shown(cx, "queue-new"));
    }

    /// A box from before `wordsChangeAt` words an open item's ages as they change on the list alone,
    /// which it sends again then: the item is read again with them, never left saying "5h ago" for
    /// hours.
    #[gpui::test]
    fn an_open_items_ages_are_read_again_when_the_box_words_them_anew(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("item:wqi_231"), cx));
        cx.run_until_parked();
        let reads = || stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_231").len();
        let before = reads();
        assert!(before >= 1, "the item read whole");
        let mut later = BoxClient::new(stand_in.clone()).work_queue_view().expect("the stand-in's queue");
        // (The same list again: nothing to read.)
        page.update(cx, |page, cx| page.set_said(Reading::Ready(later.clone()), cx));
        cx.run_until_parked();
        assert_eq!(reads(), before);
        let row = later.items.iter_mut().find(|item| item.id == "wqi_231").expect("its row");
        row.updated.at_words = Some("6h ago".into());
        row.updated.at_short = Some("6h".into());
        page.update(cx, |page, cx| page.set_said(Reading::Ready(later), cx));
        cx.run_until_parked();
        assert_eq!(reads(), before + 1, "read again with its new ages");
    }

    #[gpui::test]
    fn an_older_search_never_lands_on_a_newer_query(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        // Two searches asked before the box answers either: the second is what's typed now.
        let field = page.read_with(cx, |page, _| page.search_field().clone());
        field.update(cx, |field, cx| field.set_text("docs", cx));
        field.update(cx, |field, cx| field.set_text("lighthouse", cx));
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, _| page.query().to_owned()), "lighthouse");
        assert!(shown(cx, "item-wqi_237") && !shown(cx, "item-wqi_239") && !shown(cx, "item-wqi_252"), "only what the newer one found");
        assert!(shown(cx, "queue-chip-backlog-count-1"));
        // Cleared before its answer comes: the whole queue, never what the search found.
        field.update(cx, |field, cx| field.set_text("docs", cx));
        field.update(cx, |field, cx| field.set_text("", cx));
        cx.run_until_parked();
        assert!(shown(cx, "item-wqi_231") && shown(cx, "queue-chip-backlog-count-7"));
    }

    #[gpui::test]
    fn a_new_search_never_shows_the_old_result_under_the_new_words(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let field = page.read_with(cx, |page, _| page.search_field().clone());
        field.update(cx, |field, cx| field.set_text("docs", cx));
        cx.run_until_parked();
        assert!(shown(cx, "item-wqi_239") && !page.read_with(cx, |page, _| page.searching()));
        // Other words typed, and drawn before the box answers: it says it's searching, with none
        // of what the search before found.
        field.update(cx, |field, cx| field.set_text("lighthouse", cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(cx, |page, _| page.searching()));
        assert!(shown(cx, "search-loading") && !shown(cx, "item-wqi_239") && !shown(cx, "group-backlog"));
        cx.run_until_parked();
        assert!(shown(cx, "item-wqi_237") && !shown(cx, "search-loading") && !shown(cx, "item-wqi_239"));
    }

    #[gpui::test]
    fn a_second_pick_while_the_first_is_on_its_way_is_kept_and_sent(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("item:wqi_234"), cx));
        cx.run_until_parked();
        // Two labels picked one after the other, the second before the box answers the first.
        click(cx, "side-labels");
        cx.simulate_keystrokes("1 2");
        cx.run_until_parked();
        // Both are on it: the second was sent when the first answered, with the first.
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234"), vec![json!({ "labels": ["lbl_bug"] }), json!({ "labels": ["lbl_bug", "lbl_design"] })]);
        assert_eq!(item_said(&stand_in, "wqi_234")["labels"], json!(["lbl_bug", "lbl_design"]));
        assert!(shown(cx, "pick-lbl_bug-on") && shown(cx, "pick-lbl_design-on"));
        // Three at once: what's wanted last is what's sent after the one on its way.
        cx.simulate_keystrokes("1 2 3");
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["labels"], json!(["lbl_docs"]));
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").len(), 4);
        // Different chips, one after the other: each is kept.
        cx.simulate_keystrokes("escape");
        page.update(cx, |page, cx| {
            page.act(Act::Set { item: "wqi_234".into(), change: Box::new(ItemChange { priority: Some("high".into()), ..ItemChange::default() }) }, cx);
            page.act(Act::Set { item: "wqi_234".into(), change: Box::new(ItemChange { due: Some(Some("2026-12-01".into())), ..ItemChange::default() }) }, cx);
            page.act(Act::Set { item: "wqi_234".into(), change: Box::new(ItemChange { status: Some("backlog".into()), ..ItemChange::default() }) }, cx);
        });
        cx.run_until_parked();
        let item = item_said(&stand_in, "wqi_234");
        assert_eq!((item["priority"].as_str(), item["due"].as_str(), item["status"].as_str()), (Some("high"), Some("2026-12-01"), Some("backlog")));
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").last(), Some(&json!({ "status": "backlog", "due": "2026-12-01" })));
    }

    const OPEN: &str = "kuvo/work-queue/items/wqi_231";

    /// wqi_231 open, its first age changing 20 seconds from now.
    fn aging<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<QueueView>, &'a mut VisualTestContext) {
        stand_in.work_item_fixture("wqi_231", json!({ "wordsChangeAt": NOW + 20_000. }), None);
        let (page, cx) = host(cx, stand_in);
        page.update(cx, |page, cx| page.show(Some("item:wqi_231"), cx));
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 1, "read as it opened");
        (page, cx)
    }

    /// The clock comes to `at` ms after the item was opened.
    fn comes_to(page: &Entity<QueueView>, cx: &mut VisualTestContext, at: f64) {
        page.update(cx, |page, _| page.set_now(NOW + at));
        cx.executor().advance_clock(std::time::Duration::from_secs(60));
        cx.run_until_parked();
    }

    /// A comment's age changes while the item's last update reads as it did, so the list brings
    /// nothing new: the item alone is read again, once, at the moment the box named.
    #[gpui::test]
    fn an_open_item_is_read_again_when_the_first_of_its_ages_changes(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = aging(cx, &stand_in);
        let lists = stand_in.seen_at("GET", "kuvo/work-queue").len();
        comes_to(&page, cx, 19_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 1, "no age has changed yet");
        stand_in.work_item_fixture("wqi_231", json!({ "wordsChangeAt": NOW + 3_600_000. }), None);
        comes_to(&page, cx, 20_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 2, "read again as it changed");
        comes_to(&page, cx, 600_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 2, "not again before the next change");
        comes_to(&page, cx, 3_600_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 3);
        assert_eq!(stand_in.seen_at("GET", "kuvo/work-queue").len(), lists, "the whole list is never read for it");
        // Back on the list, nothing is read for an item that isn't open.
        page.update(cx, |page, cx| page.show(None, cx));
        cx.run_until_parked();
        comes_to(&page, cx, 7_200_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 3);
    }

    /// The description being written, and the item it's written over, stay through a read for ages,
    /// also where the item was changed elsewhere meanwhile.
    #[gpui::test]
    fn a_read_for_ages_leaves_what_is_being_written(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = aging(cx, &stand_in);
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        cx.simulate_input("My words");
        let written = page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned());
        assert!(written.contains("My words"));
        let before = page.read_with(cx, |page, _| page.whole().cloned()).expect("the item");
        stand_in.work_item_fixture("wqi_231", json!({ "body": "Changed elsewhere", "updated": { "at": NOW + 10_000., "by": { "user": true } } }), None);
        comes_to(&page, cx, 20_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 2);
        page.read_with(cx, |page, cx| {
            assert_eq!(page.item_fields().1.read(cx).text(), written);
            assert_eq!(page.whole(), Some(&before));
        });
        assert!(bodies(&stand_in, "PATCH", OPEN).is_empty(), "nothing saved by itself");
    }

    /// The list as the box sends it again with the ages of `wqi_231` worded anew.
    fn aged_list(stand_in: &StandIn) -> kuvo_box::work_queue::QueueSaid {
        let mut list = BoxClient::new(stand_in.clone()).work_queue_view().expect("the stand-in's queue");
        let row = list.items.iter_mut().find(|item| item.id == "wqi_231").expect("its row");
        row.updated.at_words = Some("6h ago".into());
        row.updated.at_short = Some("6h".into());
        list
    }

    /// Where the box names the moment, that's the one read: the list coming with new ages isn't
    /// another.
    #[gpui::test]
    fn an_open_item_with_its_moment_named_isnt_read_for_the_lists_ages_too(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = aging(cx, &stand_in);
        let list = aged_list(&stand_in);
        page.update(cx, |page, cx| page.set_said(Reading::Ready(list), cx));
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 1, "the list alone reads nothing");
        stand_in.work_item_fixture("wqi_231", json!({ "wordsChangeAt": NOW + 3_600_000. }), None);
        comes_to(&page, cx, 20_000.);
        assert_eq!(stand_in.seen_at("GET", OPEN).len(), 2, "once, at its moment");
    }

    /// However the open item comes to be read again (its area shown again, an older box's list
    /// wording its ages anew, its computer not bringing the rest at first), what's being written
    /// and the item it's written over stay; saving then says it changed, and keeps the words.
    #[gpui::test]
    fn every_read_again_leaves_what_is_being_written(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let aged = aged_list(&stand_in);
        page.update(cx, |page, cx| page.show(Some("item:wqi_231"), cx));
        cx.run_until_parked();
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        cx.simulate_input("My words");
        let written = page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned());
        assert!(written.contains("My words"));
        let before = page.read_with(cx, |page, _| page.whole().cloned()).expect("the item");
        let stays = |cx: &mut VisualTestContext, read: usize, how: &str| {
            assert_eq!(stand_in.seen_at("GET", OPEN).len(), read, "{how}: read again");
            page.read_with(cx, |page, cx| {
                assert_eq!(page.item_fields().1.read(cx).text(), written, "{how}");
                assert_eq!(page.whole(), Some(&before), "{how}");
            });
        };
        stand_in.work_item_fixture("wqi_231", json!({ "body": "Changed elsewhere", "updated": { "at": NOW + 10_000., "by": { "user": true } } }), None);
        page.update(cx, |page, cx| page.read(cx));
        cx.run_until_parked();
        stays(cx, 2, "its area shown again");
        page.update(cx, |page, cx| page.set_said(Reading::Ready(aged), cx));
        cx.run_until_parked();
        stays(cx, 3, "an older box's list");
        stand_in.work_item_fixture("wqi_231", json!({ "partial": true }), None);
        page.update(cx, |page, cx| page.read(cx));
        cx.run_until_parked();
        stays(cx, 4, "without the rest");
        stand_in.work_item_fixture("wqi_231", json!({ "partial": null }), None);
        cx.executor().advance_clock(std::time::Duration::from_millis(1500));
        cx.run_until_parked();
        stays(cx, 5, "with the rest, a moment later");
        assert!(bodies(&stand_in, "PATCH", OPEN).is_empty(), "nothing saved by itself");
        // Saved over it: refused, said, and what's there now is read, the words still in their field.
        keys(cx, "secondary-enter");
        cx.run_until_parked();
        assert!(shown(cx, "item-meanwhile"));
        page.read_with(cx, |page, cx| {
            assert_eq!(page.item_fields().1.read(cx).text(), written);
            assert_eq!(page.whole().map(|whole| whole.body.as_str()), Some("Changed elsewhere"));
        });
    }

    /// A description whose computer doesn't answer the save stays in its field, to save again.
    #[gpui::test]
    fn a_save_that_isnt_answered_keeps_what_was_written(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("item:wqi_231"), cx));
        cx.run_until_parked();
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        cx.simulate_input("My words");
        let written = page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned());
        stand_in.set_down(true);
        keys(cx, "secondary-enter");
        cx.run_until_parked();
        assert!(shown(cx, "item-body-editor"), "still there to save again");
        assert_eq!(page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned()), written);
        // It answers again: saved as written.
        stand_in.set_down(false);
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        keys(cx, "secondary-enter");
        cx.run_until_parked();
        assert!(!shown(cx, "item-body-editor"));
        page.read_with(cx, |page, cx| {
            assert_eq!(page.whole().map(|whole| whole.body.clone()), Some(written.trim().to_owned()));
            assert_eq!(page.item_fields().1.read(cx).text(), written.trim());
        });
    }

    #[gpui::test]
    fn escape_while_a_sheet_is_saving_leaves_it_until_the_box_answers(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| {
            page.act(Act::New, cx);
            page.act(Act::CreateMore(true), cx);
        });
        cx.run_until_parked();
        cx.simulate_input("One");
        // ⌘↩, then Escape before the box answers: the sheet isn't closed under its own save, so
        // with Create more it's still there for the next one, saying what it made.
        cx.simulate_keystrokes("secondary-enter escape");
        cx.run_until_parked();
        assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/items").len(), 1);
        assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::New));
        assert!(shown(cx, "sheet-created"));
        // Answered, Escape closes it.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), None);
    }

    #[gpui::test]
    fn words_typed_quickly_and_filters_ask_the_box_one_at_a_time(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/work-queue").into_iter().map(|seen| seen.path.trim_start_matches("kuvo/work-queue?owner=all&counts=1&rows=100").to_owned()).filter(|path| !path.is_empty()).collect::<Vec<_>>();
        // Four letters before the box answers the first: a request for the first, and one for what's
        // typed when it answers, never one a letter; what's drawn is the last's.
        let field = page.read_with(cx, |page, _| page.search_field().clone());
        for typed in ["d", "do", "doc", "docs"] {
            field.update(cx, |field, cx| field.set_text(typed, cx));
        }
        cx.run_until_parked();
        assert_eq!(asked(&stand_in), vec!["&q=d".to_owned(), "&q=docs".to_owned()]);
        assert!(shown(cx, "item-wqi_239") && shown(cx, "queue-chip-backlog-count-2") && !page.read_with(cx, |page, _| page.searching()));
        // Two filters put on one after the other, the same way: an older answer never lands on the
        // newer filters.
        field.update(cx, |field, cx| field.set_text("", cx));
        page.update(cx, |page, cx| {
            page.act(Act::AddFilter(kuvo::queue::Filter::Owner { owner: "bot_wren".into(), name: "Wren".into() }), cx);
            page.act(Act::AddFilter(kuvo::queue::Filter::Owner { owner: "bot_scout".into(), name: "Scout".into() }), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(shown(cx, "search-loading") && !shown(cx, "item-wqi_239"));
        cx.run_until_parked();
        assert_eq!(asked(&stand_in).last().map(String::as_str), Some("&owners=bot_wren,bot_scout"));
        assert!(shown(cx, "item-wqi_236") && shown(cx, "item-wqi_235") && !shown(cx, "item-wqi_231") && shown(cx, "queue-chip-open-count-5"));
    }

    #[gpui::test]
    fn nothing_more_is_offered_for_an_item_while_a_change_to_it_is_on_its_way(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        assert!(shown(cx, "item-wqi_234-more"));
        // A change sent, and drawn before the box answers: its row's ••• waits, and a delete asked
        // for anyway isn't sent over the change.
        page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_234".into(), change: Box::new(ItemChange { priority: Some("high".into()), ..ItemChange::default() }) }, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(shown(cx, "item-wqi_234-more-off") && !shown(cx, "item-wqi_234-more") && shown(cx, "item-wqi_235-more"));
        page.update(cx, |page, cx| page.act(Act::Delete("wqi_234".into()), cx));
        cx.run_until_parked();
        assert!(stand_in.seen_at("DELETE", "kuvo/work-queue/items/wqi_234").is_empty());
        assert_eq!(item_said(&stand_in, "wqi_234")["priority"], "high");
        assert!(shown(cx, "item-wqi_234-more") && !shown(cx, "item-wqi_234-more-off"));
        // On its page the same: Mark Done and its ••• wait.
        page.update(cx, |page, cx| page.show(Some("item:wqi_234"), cx));
        cx.run_until_parked();
        assert!(shown(cx, "item-more"));
        page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_234".into(), change: Box::new(ItemChange { priority: Some("low".into()), ..ItemChange::default() }) }, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(shown(cx, "item-more-off") && !shown(cx, "item-more"));
        cx.run_until_parked();
        assert!(shown(cx, "item-more"));
        // A deleted one's Restore waits the same way while it's being brought back.
        click(cx, "item-more");
        click(cx, "menu-item-Delete");
        page.update(cx, |page, cx| {
            page.act(Act::Restore("wqi_234".into()), cx);
            page.act(Act::Restore("wqi_234".into()), cx);
        });
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("POST", "kuvo/work-queue/items/wqi_234/restore").len(), 1);
    }

    #[gpui::test]
    fn an_item_read_after_youve_gone_to_another_is_never_drawn_as_that_one(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        // One opened, and before the box answers, another.
        page.update(cx, |page, cx| {
            page.show(Some("item:wqi_231"), cx);
            page.show(Some("item:wqi_234"), cx);
        });
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, _| page.whole().map(|whole| whole.item.id.clone())), Some("wqi_234".into()));
        assert!(shown(cx, "item-no-body") && !shown(cx, "item-progress"), "the second one's page, with none of the first's");
    }

    #[gpui::test]
    fn a_refusal_that_comes_after_youve_gone_shows_over_no_other_items_page(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("item:wqi_242"), cx));
        cx.run_until_parked();
        // A change to one whose computer isn't answering (asked as an older view offered it),
        // twice, then on to another item before the box says so.
        page.update(cx, |page, cx| {
            page.act(Act::Set { item: "wqi_242".into(), change: done() }, cx);
            page.act(Act::Set { item: "wqi_242".into(), change: done() }, cx);
            page.show(Some("item:wqi_234"), cx);
        });
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("PATCH", "kuvo/work-queue/items/wqi_242").len(), 1, "one at a time for an item");
        assert!(!shown(cx, "queue-problem") && shown(cx, "item-finish"));
        // Nothing was left busy: its own change still goes.
        click(cx, "item-finish");
        assert_eq!(item_said(&stand_in, "wqi_234")["status"], "done");
        // The same refusal on its own page is said, in the box's words.
        page.update(cx, |page, cx| page.show(Some("item:wqi_242"), cx));
        cx.run_until_parked();
        page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_242".into(), change: done() }, cx));
        cx.run_until_parked();
        assert!(shown(cx, "queue-problem"));
    }

    #[gpui::test]
    fn a_sheets_answer_is_its_own_openings(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        // New Item saved, and before the box answers: on to a status's list, and New Label opened.
        page.update(cx, |page, cx| page.act(Act::New, cx));
        cx.run_until_parked();
        cx.simulate_input("A status page");
        page.update(cx, |page, cx| {
            page.save_sheet(cx);
            page.act(Act::PickStatus("backlog".into()), cx);
            page.act(Act::NewLabel, cx);
        });
        cx.run_until_parked();
        // The item was added and is in the list, and the sheet open now is still open, untouched.
        assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/items").len(), 1);
        assert!(page.read_with(cx, |page, _| matches!(page.said(), Reading::Ready(said) if said.items.iter().any(|item| item.title == "A status page"))));
        assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::NewLabel));
        assert!(!shown(cx, "sheet-error"));
        // It saves as itself (nothing was left saving).
        cx.simulate_input("Infra");
        keys(cx, "enter");
        assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/labels"), vec![json!({ "add": "Infra" })]);
        assert!(!shown(cx, "queue-sheet"));
    }

    #[gpui::test]
    fn item_save_restores_files_with_their_keys_and_keeps_new_files_distinct(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Evidence");
        let first = folder.path().join("one.txt");
        let second = folder.path().join("two.txt");
        std::fs::write(&first, "one").unwrap();
        std::fs::write(&second, "two").unwrap();
        let composer = page.read_with(cx, |page, _| page.item_composer().clone());
        composer.update(cx, |composer, cx| {
            composer.attach_named([first.clone(), second.clone()], cx);
            composer.detach(0, cx);
        });
        cx.run_until_parked();
        let before = written(&page, cx).1;
        let page = restart(cx, &stand_in, folder.path());
        show(&page, cx, Some("item:wqi_234"));
        assert_eq!(written(&page, cx).1, before);
        let composer = page.read_with(cx, |page, _| page.item_composer().clone());
        composer.read_with(cx, |composer, _| assert_eq!(composer.item_attachments().collect::<Vec<_>>(), [(1, &second)]));
        let third = folder.path().join("three.txt");
        std::fs::write(&third, "three").unwrap();
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        composer.update(cx, |composer, cx| composer.attach_named([third], cx));
        cx.run_until_parked();
        assert!(written(&page, cx).1.contains("draft/2/three.txt"));
        keys(cx, "secondary-enter");
        let item = item_said(&stand_in, "wqi_234");
        assert_eq!(item["files"].as_array().unwrap().len(), 2);
        assert!(!item["body"].as_str().unwrap().contains("draft/"));
        assert!(!kept_on_disk(cx, folder.path()).contains("two.txt"));
    }

    #[gpui::test]
    fn item_save_sends_the_last_property_picked_during_a_save_even_after_leaving(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("My plan");
        cx.update(|window, cx| {
            window.dispatch_keystroke(save_key(cx), cx);
            page.update(cx, |page, cx| {
                for priority in ["low", "high"] {
                    let change = ItemChange { priority: Some(priority.into()), ..Default::default() };
                    page.act(Act::Set { item: "wqi_234".into(), change: Box::new(change) }, cx);
                }
                page.show(Some("item:wqi_231"), cx);
            });
        });
        cx.run_until_parked();
        let sent = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["body"], "My plan");
        assert_eq!(sent[1]["priority"], "high");
        assert_eq!(item_said(&stand_in, "wqi_234")["priority"], "high");
    }

    #[gpui::test]
    fn item_save_waits_for_a_property_already_on_its_way(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("My plan");
        cx.update(|window, cx| {
            let change = ItemChange { priority: Some("high".into()), ..Default::default() };
            page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_234".into(), change: Box::new(change) }, cx));
            window.dispatch_keystroke(save_key(cx), cx);
        });
        cx.run_until_parked();
        let sent = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["priority"], "high");
        assert_eq!(sent[1]["ifUpdated"], NOW);
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "My plan");
    }

    #[gpui::test]
    fn item_save_reopening_on_the_file_save_answer_never_edits_the_old_body(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("See the log");
        let path = folder.path().join("trace.txt");
        std::fs::write(&path, "log").unwrap();
        let composer = page.read_with(cx, |page, _| page.item_composer().clone());
        composer.update(cx, |composer, cx| composer.attach_named([path], cx));
        cx.run_until_parked();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&page, |page, event: &kuvo::queue::QueueEvent, cx| {
                if matches!(event, kuvo::queue::QueueEvent::Changed) {
                    page.update(cx, |page, cx| page.write_body(cx));
                }
            })
        });
        keys(cx, "secondary-enter");
        let saved = item_said(&stand_in, "wqi_234");
        assert!(saved["body"].as_str().unwrap().contains("kuvo-attachment:file/"));
        assert_eq!(written(&page, cx).1, saved["body"]);
    }

    #[gpui::test]
    fn item_save_does_not_send_a_waiting_title_while_typing_in_it_again(cx: &mut TestAppContext) {
        use gpui::Focusable;
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Plan");
        cx.update(|window, cx| {
            let enter = save_key(cx);
            window.dispatch_keystroke(enter.clone(), cx);
            let title = page.read(cx).item_fields().0.clone();
            for text in ["Starting", ""] {
                window.focus(&title.focus_handle(cx), cx);
                window.refresh();
                window.draw(cx).clear(cx);
                title.update(cx, |field, cx| field.set_text(text, cx));
                if !text.is_empty() {
                    window.dispatch_keystroke(enter.clone(), cx);
                }
            }
        });
        cx.run_until_parked();
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").len(), 1);
        cx.simulate_input("Finished");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Finished");
    }

    #[gpui::test]
    fn item_save_a_property_never_advances_a_draft_over_someone_elses_words(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Mine");
        BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { body: Some("Theirs".into()), ..Default::default() }).unwrap();
        cx.update(|window, cx| {
            window.dispatch_keystroke(save_key(cx), cx);
            page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_234".into(), change: done() }, cx));
        });
        cx.run_until_parked();
        assert!(shown(cx, "item-meanwhile"));
        assert_eq!(written(&page, cx).1, "Mine");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Theirs");
        click(cx, "item-save-anyway");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Mine");
        assert_eq!(item_said(&stand_in, "wqi_234")["status"], "done");
    }

    #[gpui::test]
    fn item_save_leaving_while_a_picture_is_being_pasted_keeps_it_with_the_words(cx: &mut TestAppContext) {
        use gpui::{Image, ImageFormat};
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| cx.set_global(kuvo::pasted::PastedFolder(folder.path().to_owned())));
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Evidence");
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(3, 2).write_to(&mut out, image::ImageFormat::Png).unwrap();
        let picture = kuvo_ui::Pasted::Picture(Image::from_bytes(ImageFormat::Png, out.into_inner()));
        cx.update(|_, cx| {
            let composer = page.read(cx).item_composer().clone();
            composer.update(cx, |composer, cx| composer.paste(picture, cx));
            page.update(cx, |page, cx| page.show(Some("item:wqi_231"), cx));
        });
        cx.run_until_parked();
        let sent = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["files"].as_array().map(Vec::len), Some(1));
        assert!(sent[0]["body"].as_str().unwrap().starts_with("Evidence"));
    }

    /// A picture that can't be taken in: the description isn't saved without it. It stays as
    /// written, and says so; saved again, it goes without.
    #[gpui::test]
    fn a_description_whose_picture_cant_be_added_stays_and_says_so(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let _folder = pasted_into(cx);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Evidence");
        copy_picture(cx, false);
        keys_at_once(cx, &["secondary-v", "secondary-enter"]);
        cx.run_until_parked();
        let sent = || bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
        assert!(sent().is_empty() && shown(cx, "queue-problem"));
        assert_eq!(written(&page, cx).1, "Evidence");
        click(cx, "item-composer");
        keys(cx, "secondary-enter");
        assert_eq!(sent().len(), 1);
        assert!(sent()[0]["body"] == "Evidence" && sent()[0].get("files").is_none());
    }

    /// What's written in a comment's box while it's on its way isn't lost as it arrives.
    #[gpui::test]
    fn words_written_while_a_comment_is_on_its_way_stay(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "comment-box");
        cx.simulate_input("First.");
        keys_at_once(cx, &["secondary-enter", "x->x"]);
        cx.run_until_parked();
        let sent = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["comment"]["text"], "First.");
        assert_eq!(page.read_with(cx, |page, cx| page.comment_words(cx)), Some(("x".to_owned(), None)));
    }

    #[gpui::test]
    fn item_save_keeps_a_cleared_description_until_saved(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.work_item_fixture("wqi_234", json!({"body":"Out of date"}), None);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-body");
        keys(cx, "secondary-a backspace");
        let page = restart(cx, &stand_in, folder.path());
        show(&page, cx, Some("item:wqi_234"));
        assert_eq!(written(&page, cx).1, "");
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "");
    }

    #[gpui::test]
    fn item_save_return_opens_the_description(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "enter");
        cx.simulate_input("My plan");
        assert!(shown(cx, "item-body-editor"));
        assert_eq!(written(&page, cx).1, "My plan");
    }

    #[gpui::test]
    fn item_save_leaving_the_queue_saves_the_field(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (workspace, _page, cx) = queue(cx, &stand_in);
        click(cx, "item-wqi_234");
        click(cx, "item-no-body");
        cx.simulate_input("My plan");
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Sessions, window, cx));
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "My plan");
    }

    #[gpui::test]
    fn item_save_leaves_the_field_before_confirming_note_deletion(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_231"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Revised");
        page.update(cx, |page, cx| page.act(Act::DeleteNote("wqi_231-note-1".into()), cx));
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_231")["title"], "Revised");
        click(cx, "sheet-save");
        assert_eq!(bodies(&stand_in, "PATCH", OPEN).len(), 2);
        assert!(!shown(cx, "item-meanwhile"));
    }

    #[gpui::test]
    fn item_save_opening_a_session_saves_the_title(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (workspace, _page, cx) = queue(cx, &stand_in);
        click(cx, "item-wqi_234");
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("New title");
        workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_dark", window, cx));
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "New title");
    }

    #[gpui::test]
    fn item_save_back_to_draft_leaves_the_referenced_items_error_on_its_page(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Keep me");
        stand_in.set_down(true);
        keys(cx, "secondary-enter");
        stand_in.set_down(false);
        show(&page, cx, Some("item:wqi_231"));
        page.update(cx, |page, cx| page.act(Act::New, cx));
        cx.run_until_parked();
        cx.simulate_input("Draft");
        page.update(cx, |page, cx| page.open_reference("wqi_234".into(), cx));
        cx.run_until_parked();
        assert!(shown(cx, "queue-problem"));
        page.update(cx, |page, cx| page.act(Act::Back, cx));
        cx.run_until_parked();
        assert!(!shown(cx, "queue-problem"));
        assert_eq!(written(&page, cx).0, "Draft");
    }

    #[gpui::test]
    fn item_save_mark_done_after_an_agent_updates_the_open_item(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        let client = BoxClient::new(stand_in.clone());
        client.change_work_item("wqi_234", &ItemChange { priority: Some("high".into()), ..Default::default() }).unwrap();
        let list = client.work_queue_view().unwrap();
        page.update(cx, |page, cx| page.set_said(Reading::Ready(list), cx));
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, _| page.whole().unwrap().item.priority.clone()), "high");
        click(cx, "item-no-body");
        click(cx, "item-finish");
        let saved = item_said(&stand_in, "wqi_234");
        assert_eq!(saved["status"], "done");
        assert_eq!(saved["priority"], "high");
        assert!(!shown(cx, "queue-problem"));
    }

    #[gpui::test]
    fn item_save_priority_survives_a_concurrent_edit_without_overwriting_the_agents_words(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Mine");
        BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { body: Some("Theirs".into()), ..Default::default() }).unwrap();
        let change = ItemChange { priority: Some("high".into()), ..Default::default() };
        page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_234".into(), change: Box::new(change) }, cx));
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["priority"], "high");
        assert!(!shown(cx, "queue-problem"));
        keys(cx, "secondary-enter");
        assert!(shown(cx, "item-meanwhile"));
        assert_eq!(written(&page, cx).1, "Mine");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Theirs");
    }

    #[gpui::test]
    fn item_save_failed_file_refresh_keeps_the_last_description_read_only(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.work_item_fixture("wqi_234", json!({"body":"Before"}), None);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-body");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("After");
        let path = folder.path().join("trace.txt");
        std::fs::write(&path, "log").unwrap();
        let composer = page.read_with(cx, |page, _| page.item_composer().clone());
        composer.update(cx, |composer, cx| composer.attach_named([path], cx));
        cx.run_until_parked();
        let down = stand_in.clone();
        let events = cx.update(|_, cx| {
            cx.subscribe(&page, move |_, event: &kuvo::queue::QueueEvent, _| {
                if matches!(event, kuvo::queue::QueueEvent::Changed) { down.set_down(true); }
            })
        });
        keys(cx, "secondary-enter");
        drop(events);
        assert!(shown(cx, "item-body"));
        assert_eq!(page.read_with(cx, |page, _| page.whole().map(|whole| whole.body.clone())), Some("Before".into()));
        click(cx, "item-body");
        assert!(!shown(cx, "item-body-editor"));
        stand_in.set_down(false);
        click(cx, "item-why-retry");
        click(cx, "item-body");
        assert!(shown(cx, "item-body-editor"));
        let saved = item_said(&stand_in, "wqi_234");
        assert!(saved["body"].as_str().unwrap().starts_with("After"));
        assert_eq!(written(&page, cx).1, saved["body"]);
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").len(), 1);
    }

    #[gpui::test]
    fn item_save_an_unreadable_file_keeps_the_draft_and_still_sends_the_priority(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| cx.set_global(kuvo::pasted::PastedFolder(folder.path().to_owned())));
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("My plan");
        let path = folder.path().join("missing.txt");
        let composer = page.read_with(cx, |page, _| page.item_composer().clone());
        composer.update(cx, |composer, cx| composer.attach_named([path.clone()], cx));
        cx.run_until_parked();
        let draft = written(&page, cx).1;
        cx.update(|window, cx| {
            window.dispatch_keystroke(save_key(cx), cx);
            let change = ItemChange { priority: Some("high".into()), ..Default::default() };
            page.update(cx, |page, cx| page.act(Act::Set { item: "wqi_234".into(), change: Box::new(change) }, cx));
        });
        cx.run_until_parked();
        let saved = item_said(&stand_in, "wqi_234");
        assert_eq!(saved["priority"], "high");
        assert_eq!(saved["body"], "");
        assert!(shown(cx, "queue-problem") && shown(cx, "item-body-editor"));
        assert_eq!(written(&page, cx).1, draft);
        assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [path]);
    }

    /// What an item's page fields say now: its title and its description.
    fn written(page: &Entity<QueueView>, cx: &mut VisualTestContext) -> (String, String) {
        page.read_with(cx, |page, cx| {
            let (title, body) = page.item_fields();
            (title.read(cx).text().to_owned(), body.read(cx).text().to_owned())
        })
    }

    fn show(page: &Entity<QueueView>, cx: &mut VisualTestContext, key: Option<&str>) {
        page.update(cx, |page, cx| page.show(key, cx));
        cx.run_until_parked();
    }

    /// New Item over an item's page writes in fields of its own: the title being written on the
    /// page goes to its item as the page is left, and what's written for the new one never does.
    #[gpui::test]
    fn new_item_over_an_items_page_keeps_each_ones_words(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Mine");
        page.update(cx, |page, cx| page.act(Act::New, cx));
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Mine", "saved as the page was left");
        assert_eq!(written(&page, cx), (String::new(), String::new()), "the new one starts empty");
        cx.simulate_input("A new one");
        keys(cx, "escape");
        assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), None);
        assert_eq!(written(&page, cx).0, "Mine");
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").len(), 1, "the new one's words never saved over it");
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Mine");
    }

    /// Leaving an item's page while a field is still being written saves it, for its own item.
    #[gpui::test]
    fn leaving_an_items_page_while_writing_saves_its_words(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Left mid-word");
        show(&page, cx, None);
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Left mid-word");
        // A description, left for another item: saved for its own, the other's page its own.
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("Half a plan");
        let other = item_said(&stand_in, "wqi_231")["body"].as_str().unwrap_or_default().to_owned();
        show(&page, cx, Some("item:wqi_231"));
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Half a plan");
        assert_eq!(item_said(&stand_in, "wqi_231")["body"], other.as_str());
        assert_eq!(written(&page, cx).1, other);
    }

    /// An item opened from New Item shows its own words, and "Back to draft" finds the draft's.
    #[gpui::test]
    fn a_referenced_items_page_and_the_draft_keep_their_own_words(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.act(Act::New, cx));
        cx.run_until_parked();
        cx.simulate_input("Draft title");
        keys(cx, "tab");
        cx.simulate_input("Draft words");
        page.update(cx, |page, cx| page.open_reference("wqi_231".into(), cx));
        cx.run_until_parked();
        let title = item_said(&stand_in, "wqi_231")["title"].as_str().unwrap_or_default().to_owned();
        assert_eq!(written(&page, cx).0, title, "the item's own title");
        page.update(cx, |page, cx| page.act(Act::Back, cx));
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::New));
        assert_eq!(written(&page, cx), ("Draft title".to_owned(), "Draft words".to_owned()));
        assert!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_231").is_empty());
        assert_eq!(item_said(&stand_in, "wqi_231")["title"], title.as_str());
    }

    /// A title that couldn't be saved stays through a description saved after it, and goes once
    /// it's saved; the problem said over the page goes with it.
    #[gpui::test]
    fn a_title_not_saved_stays_through_a_description_saved_after_it(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let before = item_said(&stand_in, "wqi_234")["title"].clone();
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("A better title");
        stand_in.set_down(true);
        keys(cx, "secondary-enter");
        assert!(shown(cx, "queue-problem"));
        stand_in.set_down(false);
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], before);
        click(cx, "item-no-body");
        cx.simulate_input("Its plan");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Its plan");
        assert_eq!(written(&page, cx).0, "A better title", "still there to save");
        assert!(shown(cx, "queue-problem"), "its own problem isn't over yet");
        // Saved: over the item as the description's save left it, and the problem goes.
        click(cx, "item-title");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "A better title");
        assert!(!shown(cx, "queue-problem"));
    }

    /// A description refused as changed meanwhile keeps its words and its line through a title
    /// saved after it.
    #[gpui::test]
    fn a_description_refused_stays_through_a_title_saved_after_it(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("My plan for it.");
        BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { priority: Some("high".into()), ..ItemChange::default() }).expect("changed meanwhile");
        keys(cx, "secondary-enter");
        assert!(shown(cx, "item-meanwhile"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Renamed");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Renamed");
        assert!(shown(cx, "item-meanwhile") && page.read_with(cx, |page, _| page.changed_meanwhile()));
        assert_eq!(written(&page, cx).1, "My plan for it.");
        click(cx, "item-save-anyway");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "My plan for it.");
        assert!(!shown(cx, "item-meanwhile"));
    }

    /// A save answered after another item was opened touches only its own item: refused, its line
    /// and its words are on its own page when it's shown again; failed, its problem is said there.
    #[gpui::test]
    fn a_save_answered_after_another_item_opened_touches_only_its_own(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let other = item_said(&stand_in, "wqi_231")["body"].as_str().unwrap_or_default().to_owned();
        let save_and_go = |page: &Entity<QueueView>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.dispatch_keystroke(save_key(cx), cx);
                page.update(cx, |page, cx| page.show(Some("item:wqi_231"), cx));
            });
            cx.run_until_parked();
        };
        show(&page, cx, Some("item:wqi_234"));
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        cx.simulate_input("My plan for it.");
        BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { priority: Some("high".into()), ..ItemChange::default() }).expect("changed meanwhile");
        save_and_go(&page, cx);
        assert!(!shown(cx, "item-meanwhile") && !page.read_with(cx, |page, _| page.changed_meanwhile()));
        assert_eq!(written(&page, cx).1, other, "the other item's own description");
        show(&page, cx, Some("item:wqi_234"));
        assert!(shown(cx, "item-meanwhile"));
        assert_eq!(written(&page, cx).1, "My plan for it.");
        click(cx, "item-save-anyway");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "My plan for it.");
        // Not saved at all: nothing is said over the other item; its own page says why.
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Another plan.");
        stand_in.set_down(true);
        save_and_go(&page, cx);
        assert!(!shown(cx, "queue-problem"));
        stand_in.set_down(false);
        page.update(cx, |page, cx| page.read(cx));
        cx.run_until_parked();
        assert_eq!(written(&page, cx).1, other);
        show(&page, cx, Some("item:wqi_234"));
        assert!(shown(cx, "queue-problem") && shown(cx, "item-body-editor"));
        assert_eq!(written(&page, cx).1, "Another plan.");
        assert_eq!(item_said(&stand_in, "wqi_231")["body"], other.as_str());
    }

    /// Words not saved on an item that can't be written now are put aside: the page shows what
    /// the item says, and is read again as it changes; once it can be written, they're back.
    #[gpui::test]
    fn words_kept_on_an_item_that_cant_be_written_wait_for_it(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let before = item_said(&stand_in, "wqi_234")["title"].as_str().unwrap_or_default().to_owned();
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Mine");
        stand_in.set_down(true);
        keys(cx, "secondary-enter");
        stand_in.set_down(false);
        assert_eq!(written(&page, cx).0, "Mine");
        // On its way to another computer: what it says shows, and it's read as it changes.
        stand_in.work_item_fixture("wqi_234", json!({ "handing": { "to": "ses_wren", "name": "Wren" } }), None);
        show(&page, cx, None);
        show(&page, cx, Some("item:wqi_234"));
        assert!(shown(cx, "item-handing"));
        assert_eq!(written(&page, cx).0, before);
        stand_in.work_item_fixture("wqi_234", json!({ "title": "Renamed there", "updated": { "at": NOW + 10_000., "by": { "user": true } } }), None);
        page.update(cx, |page, cx| page.read(cx));
        cx.run_until_parked();
        assert_eq!(written(&page, cx).0, "Renamed there");
        // It can be written again: the words are back, to save.
        stand_in.work_item_fixture("wqi_234", json!({ "handing": null, "updated": { "at": NOW + 20_000., "by": { "user": true } } }), None);
        page.update(cx, |page, cx| page.read(cx));
        cx.run_until_parked();
        assert!(!shown(cx, "item-handing"));
        assert_eq!(written(&page, cx).0, "Mine");
    }

    /// Words not saved are there again after the app restarts (or its window is closed), on their
    /// own item, and save over the item as it was when they were written.
    #[gpui::test]
    fn words_not_saved_are_there_again_after_a_restart(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let seen = item_said(&stand_in, "wqi_234")["updated"]["at"].as_f64().unwrap();
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Before the restart");
        // The app quits (what's kept is written down) and starts again, reading it anew.
        cx.update(|_, cx| {
            kuvo::unsent::write_now(cx).expect("written");
            kuvo::unsent::init(folder.path().to_owned(), None, cx);
        });
        let host = cx.update(|window, _| window.root::<Host>()).flatten().expect("the window");
        let client = BoxClient::new(stand_in.clone());
        let said = client.work_queue_view().expect("the stand-in's queue");
        let page = host.update(cx, |host, cx| {
            host.page = cx.new(|cx| QueueView::new(client, true, cx));
            cx.notify();
            host.page.clone()
        });
        page.update(cx, |page, cx| {
            page.set_now(NOW);
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").is_empty());
        show(&page, cx, Some("item:wqi_231"));
        assert_ne!(written(&page, cx).0, "Before the restart");
        show(&page, cx, Some("item:wqi_234"));
        assert_eq!(written(&page, cx).0, "Before the restart");
        click(cx, "item-title");
        keys(cx, "secondary-enter");
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234"), vec![json!({ "title": "Before the restart", "ifUpdated": seen })]);
        // Saved, it's no longer kept.
        cx.update(|_, cx| kuvo::unsent::write_now(cx).expect("written"));
        let file = std::fs::read_to_string(folder.path().join("unsent.json")).unwrap_or_default();
        assert!(!file.contains("Before the restart"), "{file}");
    }

    /// The app quits and starts again, with a new page over the same box.
    fn restart(cx: &mut VisualTestContext, stand_in: &StandIn, folder: &std::path::Path) -> Entity<QueueView> {
        cx.update(|_, cx| {
            kuvo::unsent::write_now(cx).expect("written");
            kuvo::unsent::init(folder.to_owned(), None, cx);
        });
        let host = cx.update(|window, _| window.root::<Host>()).flatten().expect("the window");
        let client = BoxClient::new(stand_in.clone());
        let said = client.work_queue_view().expect("the stand-in's queue");
        let page = host.update(cx, |host, cx| {
            host.page = cx.new(|cx| QueueView::new(client, true, cx));
            cx.notify();
            host.page.clone()
        });
        page.update(cx, |page, cx| {
            page.set_now(NOW);
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        page
    }

    fn kept_on_disk(cx: &mut VisualTestContext, folder: &std::path::Path) -> String {
        cx.update(|_, cx| kuvo::unsent::write_now(cx).expect("written"));
        std::fs::read_to_string(folder.join("unsent.json")).unwrap_or_default()
    }

    /// A description saved with a picture is the item's as the box keeps it: its field takes the
    /// saved words with the box's own link to the picture, and nothing of it is kept as unsaved.
    #[gpui::test]
    fn a_description_saved_with_a_picture_is_the_items_own_after(cx: &mut TestAppContext) {
        use gpui::{ClipboardItem, Image, ImageFormat};
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let pasted = tempfile::tempdir().unwrap();
        cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(30, 20).write_to(&mut out, image::ImageFormat::Png).unwrap();
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-no-body");
        cx.simulate_input("See this ");
        cx.write_to_clipboard(ClipboardItem::from(Image::from_bytes(ImageFormat::Png, out.into_inner())));
        keys(cx, "secondary-v");
        keys(cx, "secondary-enter");
        let saved = item_said(&stand_in, "wqi_234")["body"].as_str().unwrap_or_default().to_owned();
        assert!(saved.starts_with("See this") && !saved.contains("draft/"), "{saved}");
        assert_eq!(written(&page, cx).1, saved, "the field holds what the item says");
        assert!(!shown(cx, "item-body-editor"));
        let file = kept_on_disk(cx, folder.path());
        assert!(!file.contains("See this"), "{file}");
        // Written again, it's over the item as saved, its picture's link as the box has it.
        page.update(cx, |page, cx| page.write_body(cx));
        cx.run_until_parked();
        keys(cx, "secondary-enter");
        assert!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").len() == 1, "nothing changed, nothing sent");
    }

    /// A field written in again while its save was on its way saves what's written next over the
    /// item as that save left it: a change made meanwhile is never written over.
    #[gpui::test]
    fn words_written_again_while_a_save_is_out_save_over_the_item_as_it_left_it(cx: &mut TestAppContext) {
        use gpui::Focusable;
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("First");
        // Saved, and the title pressed again before the box answers.
        cx.update(|window, cx| {
            window.dispatch_keystroke(save_key(cx), cx);
            let title = page.read(cx).item_fields().0.clone();
            window.focus(&title.focus_handle(cx), cx);
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "First");
        cx.simulate_input(" again");
        BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { title: Some("Theirs".into()), ..ItemChange::default() }).expect("changed meanwhile");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Theirs", "never written over");
        assert!(shown(cx, "item-meanwhile"));
        assert_eq!(written(&page, cx).0, "First again");
    }

    /// The title written further while its save was out goes again before the description
    /// waiting behind it: one save at a time for an item, so neither refuses the other.
    #[gpui::test]
    fn a_title_sent_again_goes_before_the_description_waiting_behind_it(cx: &mut TestAppContext) {
        use gpui::Focusable;
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("One");
        cx.update(|window, cx| {
            let enter = save_key(cx);
            window.dispatch_keystroke(enter.clone(), cx);
            let (title, body) = page.read(cx).item_fields();
            let (title, body) = (title.clone(), body.clone());
            title.update(cx, |field, cx| field.set_text("One two", cx));
            page.update(cx, |page, cx| page.write_body(cx));
            for _ in 0..2 {
                window.refresh();
                window.draw(cx).clear(cx);
            }
            assert!(body.focus_handle(cx).is_focused(window));
            body.update(cx, |field, cx| field.set_text("Plan", cx));
            window.dispatch_keystroke(enter, cx);
        });
        cx.run_until_parked();
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "One two");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Plan");
        assert!(!shown(cx, "item-meanwhile") && !page.read_with(cx, |page, _| page.changed_meanwhile()));
    }

    /// A title not saved, kept over the item as a description's save left it, is kept on disk over
    /// that too: after a restart it saves without being refused.
    #[gpui::test]
    fn a_title_kept_through_a_description_saved_saves_after_a_restart(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Kept title");
        stand_in.set_down(true);
        keys(cx, "secondary-enter");
        stand_in.set_down(false);
        click(cx, "item-no-body");
        cx.simulate_input("Its plan");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["body"], "Its plan");
        let page = restart(cx, &stand_in, folder.path());
        show(&page, cx, Some("item:wqi_234"));
        assert_eq!(written(&page, cx).0, "Kept title");
        click(cx, "item-title");
        keys(cx, "secondary-enter");
        assert_eq!(item_said(&stand_in, "wqi_234")["title"], "Kept title");
        assert!(!shown(cx, "item-meanwhile"));
    }

    /// A title that couldn't be saved, put back as it was and saved, is over: so is its problem.
    #[gpui::test]
    fn a_title_put_back_after_a_failed_save_clears_its_problem(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        show(&page, cx, Some("item:wqi_234"));
        let before = written(&page, cx).0;
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input("Not this");
        stand_in.set_down(true);
        keys(cx, "secondary-enter");
        stand_in.set_down(false);
        assert!(shown(cx, "queue-problem"));
        click(cx, "item-title");
        keys(cx, "secondary-a backspace");
        cx.simulate_input(&before);
        keys(cx, "secondary-enter");
        assert!(!shown(cx, "queue-problem"));
        assert!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").is_empty());
    }
}

#[gpui::test]
fn queue_editor_images_paste_into_new_and_edit_item_descriptions(cx: &mut TestAppContext) {
    use gpui::{ClipboardItem, Image, ImageFormat};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let pasted = tempfile::tempdir().unwrap();
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(300, 200).write_to(&mut out, image::ImageFormat::Png).unwrap();
    let bytes = out.into_inner();
    let drop_path = pasted.path().join("dropped.png");
    std::fs::write(&drop_path, &bytes).unwrap();
    let drop_image = |cx: &mut VisualTestContext| {
        use gpui::{ExternalPaths, FileDropEvent, InputEvent as _};
        let position = bounds(cx, "item-composer").unwrap().center();
        cx.update(|window, cx| { window.dispatch_event(FileDropEvent::Entered { position, paths: ExternalPaths([drop_path.clone()].into_iter().collect()) }.to_platform_input(), cx); });
        cx.run_until_parked();
        cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(cx); });
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| { window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx); });
        cx.run_until_parked();
    };
    click(cx, "queue-new");
    cx.simulate_input("With a picture");
    keys(cx, "enter");
    cx.write_to_clipboard(ClipboardItem::from(Image::from_bytes(ImageFormat::Png, bytes.clone())));
    keys(cx, "secondary-v");
    let composer = page.read_with(cx, |page, _| page.item_composer().clone());
    let paths = composer.read_with(cx, |composer, _| composer.attached().to_vec());
    assert_eq!(paths.len(), 1);
    assert_eq!(std::fs::read(&paths[0]).unwrap(), bytes);
    let picture = format!("picture-draft/0/{}", paths[0].display());
    assert!(shown(cx, &picture));
    assert!(page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().contains("kuvo-attachment:draft/0/")));
    let tile = bounds(cx, &picture).unwrap();
    assert_eq!(tile.size.width, bounds(cx, "item-composer").unwrap().size.width);
    cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string("Replace this".into()));
    click(cx, "copy-queue-image");
    assert!(matches!(cx.read_from_clipboard().as_ref().and_then(kuvo_ui::Pasted::from_clipboard), Some(kuvo_ui::Pasted::Picture(_))));
    click(cx, "expand-queue-image");
    assert!(shown(cx, "picture-viewer"));
    keys(cx, "escape");
    assert!(shown(cx, "queue-sheet"));
    assert!(!shown(cx, "picture-viewer"));
    let tile = bounds(cx, &picture).unwrap();
    cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "remove-queue-image");
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()));
    keys(cx, "secondary-v");
    drop_image(cx);
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().len()), 2);
    keys(cx, "secondary-enter");
    let sent = bodies(&stand_in, "POST", "kuvo/work-queue/items");
    assert_eq!(sent.last().unwrap()["files"].as_array().unwrap().len(), 2);
    assert!(sent.last().unwrap()["files"][0]["uri"].as_str().unwrap().starts_with("data:image/png;base64,"));
    click(cx, "item-wqi_234");
    click(cx, "item-no-body");
    // (The item's description is its own, with its own files.)
    let composer = page.read_with(cx, |page, _| page.item_composer().clone());
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()));
    cx.write_to_clipboard(ClipboardItem::from(Image::from_bytes(ImageFormat::Png, bytes)));
    keys(cx, "secondary-v");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().len()), 1);
    drop_image(cx);
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().len()), 2);
    keys(cx, "secondary-enter");
    let sent = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
    assert_eq!(sent.last().unwrap()["files"].as_array().unwrap().len(), 2);
}

/// A picture on the clipboard (`readable`: one that can be kept), pasted where the keyboard is.
fn copy_picture(cx: &mut VisualTestContext, readable: bool) {
    use gpui::{ClipboardItem, Image, ImageFormat};
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(300, 200).write_to(&mut out, image::ImageFormat::Png).unwrap();
    let image = if readable { Image::from_bytes(ImageFormat::Png, out.into_inner()) } else { Image::from_bytes(ImageFormat::Bmp, b"not a picture".to_vec()) };
    cx.write_to_clipboard(ClipboardItem::from(image));
}

/// `keys` pressed one after the other, before anything a paste started has had time to finish.
/// (Each its own event, as from a keyboard; `keys` waits for everything after each.)
fn keys_at_once(cx: &mut VisualTestContext, keys: &[&str]) {
    for key in keys {
        cx.update(|window, cx| {
            let key = gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap();
            window.dispatch_keystroke(key, cx);
        });
    }
}

fn pasted_into(cx: &mut VisualTestContext) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(folder.path().to_path_buf())));
    folder
}

/// Create pressed while a pasted picture is still being taken in: the item goes once it's there,
/// with it, and once.
#[gpui::test]
fn a_new_item_waits_for_the_picture_being_pasted(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let _folder = pasted_into(cx);
    let sent = || bodies(&stand_in, "POST", "kuvo/work-queue/items");
    click(cx, "queue-new");
    cx.simulate_input("With a picture");
    keys(cx, "enter");
    copy_picture(cx, true);
    keys_at_once(cx, &["secondary-v", "secondary-enter", "secondary-enter"]);
    assert!(sent().is_empty(), "not without its picture");
    cx.run_until_parked();
    assert_eq!(sent().len(), 1, "once");
    assert_eq!(sent()[0]["files"].as_array().map(Vec::len), Some(1), "{:?}", sent());
    assert!(sent()[0]["body"].as_str().unwrap().contains("kuvo-attachment:draft/0/"));
    assert!(!shown(cx, "queue-sheet"));
}

/// The picture can't be taken in: the item isn't created without it. Its text stays, it says so,
/// and Create again goes without the picture. Cancel while it waits creates nothing.
#[gpui::test]
fn a_new_item_whose_picture_cant_be_added_stays_and_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let _folder = pasted_into(cx);
    let sent = || bodies(&stand_in, "POST", "kuvo/work-queue/items");
    click(cx, "queue-new");
    cx.simulate_input("With a picture");
    keys(cx, "enter");
    cx.simulate_input("Words to keep");
    copy_picture(cx, false);
    keys_at_once(cx, &["secondary-v", "secondary-enter"]);
    cx.run_until_parked();
    assert!(sent().is_empty() && shown(cx, "queue-sheet"));
    let (text, note) = page.read_with(cx, |page, cx| (page.item_fields().1.read(cx).text().to_owned(), page.item_composer().read(cx).note().map(|note| note.text.to_string())));
    assert_eq!(text, "Words to keep");
    assert!(note.is_some_and(|note| note.contains("wasn’t created")));
    keys(cx, "secondary-enter");
    assert_eq!(sent().len(), 1);
    assert!(sent()[0].get("files").is_none());

    // Let go of while it waits: nothing is created once the picture is there.
    click(cx, "queue-new");
    cx.simulate_input("Not this one");
    keys(cx, "enter");
    copy_picture(cx, true);
    keys_at_once(cx, &["secondary-v", "secondary-enter", "escape"]);
    cx.run_until_parked();
    assert!(!shown(cx, "queue-sheet") && sent().len() == 1);
}

/// A comment and a reply sent while a picture is still being taken in go with it, once.
#[gpui::test]
fn a_comment_and_a_reply_wait_for_the_picture_being_pasted(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let _folder = pasted_into(cx);
    click(cx, "item-wqi_234");
    let sent = || bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").into_iter().filter(|body| body.get("comment").is_some()).collect::<Vec<_>>();
    for (n, opens) in [(1, "comment-box"), (2, "reply-0-open")] {
        click(cx, opens);
        cx.simulate_input("See this");
        copy_picture(cx, true);
        keys_at_once(cx, &["secondary-v", "secondary-enter", "secondary-enter"]);
        assert_eq!(sent().len(), n - 1, "{opens}: not without its picture");
        cx.run_until_parked();
        assert_eq!(sent().len(), n, "{opens}: once");
        let last = sent().pop().unwrap();
        assert_eq!(last["files"].as_array().map(Vec::len), Some(1), "{opens}: {last}");
        assert!(last["comment"].to_string().contains("See this"));
    }
}

/// Its picture can't be taken in: the comment stays as written and isn't sent without it, also
/// where another item was opened meanwhile. Opened again, it's there.
#[gpui::test]
fn a_comment_whose_picture_cant_be_added_stays_and_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let _folder = pasted_into(cx);
    let sent = |id: &str| bodies(&stand_in, "PATCH", &format!("kuvo/work-queue/items/{id}")).into_iter().filter(|body| body.get("comment").is_some()).count();
    for leaves in [false, true] {
        click(cx, "item-wqi_234");
        click(cx, "comment-box");
        cx.simulate_input("Words to keep");
        copy_picture(cx, false);
        keys_at_once(cx, &["secondary-v", "secondary-enter"]);
        if leaves {
            page.update(cx, |page, cx| page.act(kuvo::queue::Act::Open("wqi_231".into()), cx));
            cx.run_until_parked();
            assert_eq!(page.read_with(cx, |page, cx| page.comment_words(cx)), Some((String::new(), None)), "another item's comment is its own");
            page.update(cx, |page, cx| page.act(kuvo::queue::Act::Open("wqi_234".into()), cx));
        }
        cx.run_until_parked();
        assert_eq!(sent("wqi_234") + sent("wqi_231"), 0);
        let (text, note) = page.read_with(cx, |page, cx| page.comment_words(cx)).expect("its comment");
        assert_eq!(text, "Words to keep", "left meanwhile: {leaves}");
        assert!(note.is_some_and(|note| note.contains("wasn’t sent")), "left meanwhile: {leaves}");
        page.update(cx, |page, cx| page.act(kuvo::queue::Act::Open("wqi_231".into()), cx));
        page.update(cx, |page, cx| page.act(kuvo::queue::Act::Back, cx));
        cx.run_until_parked();
    }
}

/// Another item opened while the comment waits: it still goes to the item it was written on.
#[gpui::test]
fn a_comment_left_waiting_for_its_picture_still_goes_to_its_item(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let _folder = pasted_into(cx);
    click(cx, "item-wqi_234");
    click(cx, "comment-box");
    cx.simulate_input("See this");
    copy_picture(cx, true);
    keys_at_once(cx, &["secondary-v", "secondary-enter"]);
    page.update(cx, |page, cx| page.act(kuvo::queue::Act::Open("wqi_231".into()), cx));
    cx.run_until_parked();
    let sent = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").into_iter().filter(|body| body.get("comment").is_some()).collect::<Vec<_>>();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["files"].as_array().map(Vec::len), Some(1));
    assert!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_231").is_empty());
}

#[gpui::test]
fn a_computer_without_attachments_offers_none_in_its_item_forms(cx: &mut TestAppContext) {
    use gpui::{ClipboardItem, Image, ImageFormat};
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&["work-queue.attachments"]);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let pasted = tempfile::tempdir().unwrap();
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(3, 2).write_to(&mut out, image::ImageFormat::Png).unwrap();
    click(cx, "queue-new");
    assert!(!shown(cx, "sheet-attach"));
    cx.simulate_input("No pictures here");
    keys(cx, "enter");
    cx.write_to_clipboard(ClipboardItem::from(Image::from_bytes(ImageFormat::Png, out.into_inner())));
    keys(cx, "secondary-v");
    let composer = page.read_with(cx, |page, _| page.item_composer().clone());
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()), "nothing attached");
    assert!(!shown(cx, "attachments"));
    assert_eq!(page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned()), "", "and no picture's name written");
    keys(cx, "secondary-enter");
    let sent = bodies(&stand_in, "POST", "kuvo/work-queue/items");
    assert!(sent.last().unwrap().get("files").is_none());
}

#[gpui::test]
fn queue_editor_tab_order_and_large_editor(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-new");
    let compact = bounds(cx, "queue-sheet").unwrap();
    cx.simulate_input("A title");
    keys(cx, "tab");
    cx.simulate_input("A description");
    keys(cx, "shift-tab");
    cx.simulate_input(" updated");
    assert_eq!(page.read_with(cx, |page, cx| {
        let (title, body) = page.item_fields();
        (title.read(cx).text().to_owned(), body.read(cx).text().to_owned())
    }), ("A title updated".to_owned(), "A description".to_owned()));
    assert!(shown(cx, "sheet-attach"));
    click(cx, "sheet-size");
    let large = bounds(cx, "queue-sheet").unwrap();
    assert!(large.size.height > compact.size.height + px(200.));
    assert_eq!(large.origin.x, px(40.));
    assert_eq!(large.size.width, px(1200.));
    click(cx, "sheet-size");
    assert_eq!(bounds(cx, "queue-sheet").unwrap().size.width, compact.size.width);
}

#[gpui::test]
fn queue_editor_known_numbers_are_offered_and_can_be_inserted_from_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_queue_mention_fixture("🖼 #234 ", json!([{ "start": 3, "end": 7, "number": 234 }]));
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-new");
    cx.simulate_input("Add the review");
    keys(cx, "tab");
    cx.simulate_input("🖼 #234");
    cx.run_until_parked();
    assert!(shown(cx, "reference-choice-234"));
    keys(cx, "enter");
    assert_eq!(page.read_with(cx, |page, cx| page.item_fields().1.read(cx).text().to_owned()), "🖼 #234 ");
    assert!(!shown(cx, "reference-choice-234"));
    keys(cx, "secondary-enter");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/work-queue/items").last().unwrap()["body"], "🖼 #234");
}

#[gpui::test]
fn queue_editor_kept_picture_opens_from_page_and_edit_and_uses_its_saved_name(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(600, 95).write_to(&mut png, image::ImageFormat::Png).unwrap();
    stand_in.work_item_fixture("wqi_231", json!({
        "body": "Before [Image 1] after.\n\n![Review 2.png](kuvo-attachment:file/review2)\n\nFinish",
        "files": [
            { "name": "Review 2.png", "size": 2_048, "type": "image/png", "anchor": "review2", "at": 2 },
            { "name": "Screenshot.png", "size": 2_048, "type": "image/png", "at": 3 },
        ],
    }), Some(("Review 2.png", png.get_ref().clone())));
    stand_in.work_item_fixture("wqi_231", json!({}), Some(("Screenshot.png", png.into_inner())));
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_231");
    click(cx, "picture-wqi_231/2/Review 2.png");
    assert!(shown(cx, "picture-viewer"));
    keys(cx, "escape");
    // Pressed on its words, the description is written in place, where the picture opens too.
    let words = bounds(cx, "item-body").unwrap().origin + gpui::point(px(8.), px(8.));
    cx.simulate_click(words, Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "item-body-editor"));
    click(cx, "picture-wqi_231/2/Review 2.png");
    assert!(shown(cx, "picture-viewer"));
    keys(cx, "escape");
    assert!(shown(cx, "item-body-editor"));
    let tile = bounds(cx, "picture-wqi_231/2/Review 2.png").unwrap();
    cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "remove-queue-image");
    keys(cx, "secondary-enter");
    let edited = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_231");
    assert!(!edited.last().unwrap()["body"].as_str().unwrap().contains("kuvo-attachment:file/review2"));
}

#[gpui::test]
fn queue_editor_empty_links_shows_add_link_in_place_of_heading(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_234", json!({ "canLinkItems": true }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    assert!(!shown(cx, "item-relation-0"));
    click(cx, "link-item");
    assert!(shown(cx, "link-choice-wqi_231"));
}

#[gpui::test]
fn queue_editor_link_item_sends_the_chosen_kind_and_target(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_231", json!({
        "canLinkItems": true,
        "itemRelations": [{ "id": "wqi_234", "kind": "related", "title": "Dark mode for the settings page", "number": 234 }],
    }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_231");
    assert!(shown(cx, "item-related"));
    let row = bounds(cx, "item-relation-0").unwrap();
    assert!(row.size.height >= px(28.));
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(320));
    cx.run_until_parked();
    assert!(shown(cx, "queue-item-hover-card"));
    click(cx, "link-item");
    cx.simulate_input("#234");
    cx.run_until_parked();
    click(cx, "blocks");
    click(cx, "link-choice-wqi_234");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_231").last().unwrap(), &json!({
        "itemRelation": { "item": "wqi_234", "kind": "blocks" },
    }));
}

#[gpui::test]
fn queue_editor_attach_button_takes_any_file_with_a_long_description(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Trace bundle.bin");
    std::fs::write(&path, b"sample trace").unwrap();
    click(cx, "queue-new");
    cx.simulate_input("Investigate the trace");
    keys(cx, "tab");
    page.update(cx, |page, cx| {
        page.item_fields().1.update(cx, |field, cx| field.set_text("A trace log with a long description.\n".repeat(80), cx));
    });
    cx.run_until_parked();
    click(cx, "sheet-attach");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        Some(vec![path.clone()])
    });
    cx.run_until_parked();
    assert!(shown(cx, "sheet-save"));
    click(cx, &format!("save-draft/0/{}", path.display()));
    let copy = folder.path().join("Saved Trace.bin");
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();
    assert_eq!(std::fs::read(copy).unwrap(), b"sample trace");
    click(cx, "sheet-save");
    let sent = bodies(&stand_in, "POST", "kuvo/work-queue/items");
    assert_eq!(sent.last().unwrap()["files"][0]["name"], "Trace bundle.bin");
}

#[gpui::test]
fn queue_editor_item_page_renders_a_clickable_reference_chip(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_231", json!({
        "body": "See #234. Ranked #1.",
        "bodyMentions": [{ "start": 4, "end": 8, "number": 234, "item": "wqi_234" }],
        "itemRelations": [{ "id": "wqi_234", "kind": "mentions", "title": "Dark mode for the settings page", "number": 234 }],
    }), None);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_231");
    assert!(!shown(cx, "item-chip-1"));
    assert!(shown(cx, "item-relation-0"));
    let tile = bounds(cx, "item-chip-234").unwrap();
    cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
    cx.run_until_parked();
    assert!(stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_234").is_empty());
    cx.executor().advance_clock(std::time::Duration::from_millis(320));
    cx.run_until_parked();
    assert!(shown(cx, "queue-item-hover-card"));
    assert!(!stand_in.seen_at("GET", "kuvo/work-queue/items/wqi_234").is_empty());
    click(cx, "item-chip-234");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Item("wqi_234".into()));
}

#[gpui::test]
fn chat_references_open_the_same_item_preview_and_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let text = "Please check #234 and #866666.";
    stand_in.work_item_fixture("wqi_234", json!({ "owner": "ses_signup" }), None);
    stand_in.work_queue_mention_fixture(text, json!([
        { "start": 13, "end": 17, "number": 234 },
        { "start": 22, "end": 29, "number": 866666 },
    ]));
    stand_in.add_message("ses_signup", json!({
        "type": "user", "id": "msg-work-queue", "time": { "created": NOW }, "text": text,
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "item-chip-866666"));
    let tile = bounds(cx, "item-chip-234").unwrap();
    cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(320));
    cx.run_until_parked();
    assert!(shown(cx, "queue-item-hover-card"));
    click(cx, "item-chip-234");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Queue);
    assert!(shown(cx, "item-page"));
}

/// While the Work Queue's computer is starting, which items a chat names isn't known yet: that's
/// asked again until it is, never kept as "none" (#6888).
#[gpui::test]
fn items_named_in_a_chat_get_their_chips_once_the_starting_work_queue_can_say_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let text = "Please check #234.";
    stand_in.work_item_fixture("wqi_234", json!({ "owner": "ses_signup" }), None);
    stand_in.work_queue_mention_fixture(text, json!([{ "start": 13, "end": 17, "number": 234 }]));
    stand_in.add_message("ses_signup", json!({
        "type": "user", "id": "msg-starting", "time": { "created": NOW }, "text": text,
    }));
    stand_in.starting(true);
    // (Its follows run on threads of their own from the moment the window opens.)
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    // (A live window: what it asks again goes by its own clock.)
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_signup", window, cx);
    });
    let wait = |cx: &mut VisualTestContext, seconds: u64| {
        for _ in 0..seconds {
            cx.executor().advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
    };
    let asked = || stand_in.seen().iter().filter(|seen| seen.path.starts_with("kuvo/work-queue?owner=ses_signup&")).count();
    wait(cx, 1);
    let first = asked();
    assert!(first > 0);
    assert!(!shown(cx, "item-chip-234"));
    // It asks again, less and less often.
    wait(cx, 60);
    assert!((first + 3..=first + 6).contains(&asked()), "{first}, then {}", asked());
    assert!(!shown(cx, "item-chip-234"));
    stand_in.starting(false);
    wait(cx, 31);
    assert!(shown(cx, "item-chip-234"));
    // Known, it isn't asked again.
    let known = asked();
    wait(cx, 40);
    assert_eq!(asked(), known);
}

#[gpui::test]
fn a_note_reference_opens_its_bound_item_even_if_its_number_is_reused(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_231", json!({
        "body": "",
        "notes": [{
            "at": NOW, "by": { "user": true }, "text": "🖼 See #42.",
            "mentions": [{ "start": 7, "end": 10, "number": 42, "item": "wqi_234" }],
        }],
    }), None);
    stand_in.work_item_fixture("wqi_235", json!({ "number": 42 }), None);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_231");
    assert!(!shown(cx, "item-chip-42"));
    let chip = bounds(cx, "item-chip-234").unwrap();
    cx.simulate_mouse_move(chip.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(320));
    cx.run_until_parked();
    assert!(shown(cx, "queue-item-hover-card"));
    click(cx, "item-chip-234");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Item("wqi_234".into()));
}

#[gpui::test]
fn removing_a_page_picture_sends_its_marker_without_replacing_the_description(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let anchor = "0123456789abcdef01234567";
    let url = format!("kuvo-attachment:file/{anchor}");
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(600, 95).write_to(&mut png, image::ImageFormat::Png).unwrap();
    stand_in.work_item_fixture("wqi_231", json!({
        "body": format!("Before\n\n![Review.png]({url})\n\nAfter"),
        "files": [{ "name": "Review.png", "size": 2_048, "type": "image/png", "anchor": anchor, "at": 2 }],
    }), Some(("Review.png", png.into_inner())));
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_231");
    let tile = bounds(cx, "picture-wqi_231/2/Review.png").unwrap();
    cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "remove-queue-image");
    let patches = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_231");
    assert_eq!(patches.last(), Some(&json!({ "removeInlineImages": [{ "url": url, "name": "Review.png" }] })));
}

#[gpui::test]
fn an_items_page_walks_the_list_it_was_opened_from(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let shown_item = |page: &Entity<QueueView>, cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.shown().clone());
    // The Design label's list: its items, under their statuses, in the box's order.
    by_label(cx, "Design");
    click(cx, "item-wqi_243");
    let walk = page.read_with(cx, |page, _| page.walk());
    assert_eq!(walk, ["wqi_235", "wqi_233", "wqi_243", "wqi_244", "wqi_245"], "only what that list shows, in its order");
    assert!(shown(cx, "item-place-3-of-5"));
    click(cx, "item-previous");
    click(cx, "item-previous");
    // Down and Up, as buttons and keys; nothing past either end.
    assert!(shown(cx, "item-place-1-of-5"));
    click(cx, "item-next");
    assert_eq!(shown_item(&page, cx), Shown::Item(walk[1].clone()));
    assert!(shown(cx, "item-place-2-of-5"));
    keys(cx, "up");
    assert_eq!(shown_item(&page, cx), Shown::Item(walk[0].clone()));
    keys(cx, "up");
    assert_eq!(shown_item(&page, cx), Shown::Item(walk[0].clone()), "the first stays the first");
    for _ in 0..walk.len() + 2 {
        keys(cx, "down");
    }
    assert_eq!(shown_item(&page, cx), Shown::Item(walk.last().unwrap().clone()), "the last stays the last");
    // Opened from elsewhere (a link): it walks its status group.
    page.update(cx, |page, cx| page.show(Some("item:wqi_237"), cx));
    cx.run_until_parked();
    let group = page.read_with(cx, |page, _| page.walk());
    assert!(group.len() > 3 && group.contains(&"wqi_237".to_owned()) && !group.contains(&"wqi_234".to_owned()), "{group:?}");
}

#[gpui::test]
fn an_items_page_copies_its_link_and_number_and_folds_its_column_when_narrow(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    click(cx, "item-copy-link");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("kuvo-code://open?item=wqi_234"));
    click(cx, "item-copy-id");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("#234"));
    assert!(bounds(cx, "item-side").unwrap().left() > bounds(cx, "item-no-body").unwrap().right());
    cx.simulate_resize(size(px(800.), px(1800.)));
    cx.run_until_parked();
    assert!(bounds(cx, "item-side").unwrap().top() > bounds(cx, "item-no-body").unwrap().bottom(), "under its description");
}

#[gpui::test]
fn comments_and_replies_are_its_activity_in_the_order_they_happened(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let sent = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
    click(cx, "item-wqi_234");
    click(cx, "chip-priority");
    click(cx, "pick-high");
    // A comment, at the end.
    click(cx, "comment-box");
    cx.simulate_input("Looks right to me.");
    keys(cx, "secondary-enter");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "comment": { "text": "Looks right to me." } })));
    let note = item_said(&stand_in, "wqi_234")["notes"][0].clone();
    assert!(shown(cx, "item-note-0") && shown(cx, "reply-0-open") && !shown(cx, "reply-0-box"), "Reply, no box yet");
    // Reply opens its box, in its card, with the keyboard in it; Escape closes an empty one.
    click(cx, "reply-0-open");
    assert!(shown(cx, "reply-0-box") && !shown(cx, "reply-0-open"));
    keys(cx, "escape");
    assert!(!shown(cx, "reply-0-box") && shown(cx, "reply-0-open") && shown(cx, "item-note-0"));
    click(cx, "reply-0-open");
    cx.simulate_input("Agreed.");
    click(cx, "reply-0-send");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "comment": { "text": "Agreed.", "replyTo": note["at"] } })));
    assert!(shown(cx, "item-note-0-reply-0") && !shown(cx, "item-note-1"));
    assert!(!shown(cx, "reply-0-box") && shown(cx, "reply-0-open"), "sent, its box closes");
    // Created, the priority set, then the comment with its reply under it.
    let activity = page.read_with(cx, |page, _| page.activity());
    let words: Vec<String> = activity.iter().map(|entry| match entry {
        kuvo::queue::Entry::Happened { words, .. } => words.clone(),
        kuvo::queue::Entry::Comment { note, replies, .. } => format!("{} ({} replies)", note.text, replies.len()),
    }).collect();
    assert_eq!(words, vec!["You created it".to_owned(), "You set priority to High".into(), "Looks right to me. (1 replies)".into()]);
    assert!(top(cx, "activity-1") < top(cx, "item-note-0") && top(cx, "item-note-0") < top(cx, "item-note-0-reply-0"));
    assert!(top(cx, "item-note-0-reply-0") < top(cx, "comment-box"), "Leave a comment… is at the end");
}

#[gpui::test]
fn a_picture_pasted_into_a_comment_or_reply_can_be_removed_before_posting(cx: &mut TestAppContext) {
    use gpui::{ClipboardItem, Image, ImageFormat};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let pasted = tempfile::tempdir().unwrap();
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(300, 200).write_to(&mut out, image::ImageFormat::Png).unwrap();
    let bytes = out.into_inner();
    let paste = |cx: &mut VisualTestContext| {
        cx.write_to_clipboard(ClipboardItem::from(Image::from_bytes(ImageFormat::Png, bytes.clone())));
        keys(cx, "secondary-v");
    };
    let sent = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/work-queue/items/wqi_234");
    click(cx, "item-wqi_234");

    // The comment box: a pasted picture has a Remove, and taking it off posts the comment without it.
    click(cx, "comment-box");
    cx.simulate_input("See this");
    paste(cx);
    assert!(shown(cx, "attached-0") && shown(cx, "detach-0"));
    click(cx, "detach-0");
    assert!(!shown(cx, "attached-0"));
    click(cx, "comment-send");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "comment": { "text": "See this" } })));

    // The reply box does the same.
    let note = item_said(&stand_in, "wqi_234")["notes"][0].clone();
    click(cx, "reply-0-open");
    cx.simulate_input("Agreed.");
    paste(cx);
    assert!(shown(cx, "attached-0") && shown(cx, "detach-0"));
    click(cx, "detach-0");
    assert!(!shown(cx, "attached-0"));
    click(cx, "reply-0-send");
    assert_eq!(sent(&stand_in).last(), Some(&json!({ "comment": { "text": "Agreed.", "replyTo": note["at"] } })));
}

#[gpui::test]
fn a_comments_picture_is_drawn_in_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(600, 95).write_to(&mut png, image::ImageFormat::Png).unwrap();
    stand_in.work_item_fixture("wqi_231", json!({
        "notes": [{ "at": NOW - 60_000., "by": { "user": true }, "text": "Here it is:\n\n![shot.png](kuvo-attachment:file/shot1)" }],
        "files": [{ "name": "shot.png", "type": "image/png", "anchor": "shot1", "size": 10, "at": 4 }],
    }), Some(("shot.png", png.into_inner())));
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_231");
    let picture = bounds(cx, "picture-wqi_231/4/shot.png").expect("drawn in its comment");
    let card = bounds(cx, "item-comment-0").expect("its comment");
    assert!(card.contains(&picture.center()));
    assert!(!shown(cx, "item-file-shot.png"), "not listed again as a file");
}

#[gpui::test]
fn sub_items_are_added_and_counted_as_theyre_done(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    assert!(shown(cx, "sub-items") && !shown(cx, "sub-item-wqi_243"));
    click(cx, "sub-item-add");
    cx.simulate_input("#243");
    cx.run_until_parked();
    click(cx, "link-choice-wqi_243");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").last(), Some(&json!({ "itemRelation": { "item": "wqi_243", "kind": "parent-of" } })));
    assert!(shown(cx, "sub-item-wqi_243") && shown(cx, "sub-items-0-of-1"));
    // It's done: counted as done.
    BoxClient::new(stand_in.clone()).change_work_item("wqi_243", &ItemChange { status: Some("done".into()), ..ItemChange::default() }).unwrap();
    click(cx, "sub-item-wqi_243");
    click(cx, "window-up");
    click(cx, "item-wqi_234");
    assert!(shown(cx, "sub-items-1-of-1"));
    // The sub-item names its parent among its related items.
    click(cx, "sub-item-wqi_243");
    assert!(shown(cx, "item-relation-0"));
}

#[gpui::test]
fn the_description_has_its_place_while_its_still_being_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // An item a session is at work on: what it says shows at once, read whole.
    click(cx, "item-wqi_231");
    assert!(shown(cx, "item-state") && shown(cx, "item-body") && !shown(cx, "item-body-loading"));
    // One whose computer answers but whose read didn't bring the rest (a busy computer): a quiet
    // placeholder where it goes, never nothing, and no card about where it is.
    click(cx, "window-up");
    stand_in.work_item_fixture("wqi_236", json!({ "partial": true, "body": "Build them every night." }), None);
    click(cx, "item-wqi_236");
    assert!(shown(cx, "item-body-loading") && shown(cx, "item-activity-loading") && !shown(cx, "item-no-body") && !shown(cx, "item-elsewhere"));
    let placeholder = bounds(cx, "item-body-loading").unwrap();
    // Read again: it's there, in the same place.
    stand_in.work_item_fixture("wqi_236", json!({ "partial": false }), None);
    page.update(cx, |page, cx| page.read(cx));
    cx.run_until_parked();
    let body = bounds(cx, "item-body").expect("its description");
    assert_eq!(body.top(), placeholder.top());
}

#[gpui::test]
fn a_status_change_moves_its_lane_in_the_same_update_as_its_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // An agent moves it on while the list shows what was read before.
    BoxClient::new(stand_in.clone()).change_work_item("wqi_234", &ItemChange { status: Some("in-review".into()), ..ItemChange::default() }).unwrap();
    stand_in.queue_readable(false);
    click(cx, "item-wqi_234");
    // Its page and the list it's in say the same, from the one read.
    assert!(shown(cx, "chip-status") && page.read_with(cx, |page, _| page.whole().map(|whole| whole.item.status.clone())) == Some("in-review".into()));
    let listed = page.read_with(cx, |page, _| match page.said() {
        kuvo::areas::Reading::Ready(said) => said.items.iter().find(|item| item.id == "wqi_234").map(|item| item.status.clone()),
        _ => None,
    });
    assert_eq!(listed.as_deref(), Some("in-review"));
    click(cx, "window-up");
    assert!(shown(cx, "item-wqi_234-status-in-review") && top(cx, "item-wqi_234") < top(cx, "group-in-progress"));
}

#[gpui::test]
fn a_lanes_band_adds_an_item_in_its_status_and_folding_keeps_it_in_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // Folding a lane: its band and everything above it stay put.
    let band = bounds(cx, "group-waiting").unwrap();
    let above = bounds(cx, "item-wqi_231").unwrap();
    click(cx, "group-waiting");
    assert!(!shown(cx, "item-wqi_242"));
    assert_eq!((bounds(cx, "group-waiting").unwrap(), bounds(cx, "item-wqi_231").unwrap()), (band, above));
    click(cx, "group-waiting");
    assert_eq!(bounds(cx, "group-waiting").unwrap(), band);
    // Every row is the same height, flat under its band.
    assert_eq!(bounds(cx, "item-wqi_233").unwrap().size.height, bounds(cx, "item-wqi_235").unwrap().size.height);
    // Its +: New Item, in that status.
    click(cx, "group-backlog-add");
    assert_eq!(page.read_with(cx, |page, _| (page.sheet().cloned(), page.draft().status.clone())), (Some(Sheet::New), Some("backlog".into())));
}

#[gpui::test]
fn a_sub_item_sits_under_its_parent_and_the_parent_says_how_many_are_done(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_234", json!({ "relations": [{ "item": "wqi_245", "kind": "parent-of" }] }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // Right under its parent, indented, though the box lists it later in the lane.
    let (parent, child) = (bounds(cx, "item-wqi_234").unwrap(), bounds(cx, "item-wqi_245").unwrap());
    // (With the gap every row has above it: its highlight inset, #5159.)
    assert!(child.top() >= parent.bottom() && child.top() - parent.bottom() <= px(4.), "{parent:?} {child:?}");
    assert!(bounds(cx, "item-wqi_245-title").unwrap().left() > bounds(cx, "item-wqi_234-title").unwrap().left());
    assert!(shown(cx, "item-wqi_234-sub-items-0-of-1") && !shown(cx, "item-wqi_245-sub-items-0-of-1"));
    // Its line leaves the parent's row from under its first column and turns in just before the
    // sub-item's own: one piece, from one row into the next.
    let tree = bounds(cx, "item-wqi_245-tree").unwrap();
    let (parent_number, child_number) = (bounds(cx, "item-wqi_234-number").unwrap(), bounds(cx, "item-wqi_245-number").unwrap());
    assert!(tree.top() < child.top() && tree.top() > parent.center().y, "{tree:?}");
    assert!((tree.bottom() - child.center().y).abs() < px(1.), "{tree:?} {child:?}");
    // (A row's first column, its priority, is 16 wide and 12 before its number.)
    let (parent_first, child_first) = (parent_number.left() - px(28.), child_number.left() - px(28.));
    assert!(tree.left() > parent_first && tree.left() < parent_first + px(16.), "under the parent's first column: {tree:?}");
    assert!(tree.right() < child_first && tree.right() > child_first - px(8.), "just before the sub-item's: {tree:?} {child_number:?}");
}

#[gpui::test]
fn a_sub_items_line_runs_from_its_parents_mark_into_each_of_its_own(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // #234 (no priority) over two sub-items; website#318, from GitHub, over one.
    stand_in.work_item_fixture("wqi_234", json!({ "relations": [{ "item": "wqi_245", "kind": "parent-of" }, { "item": "wqi_236", "kind": "parent-of" }] }), None);
    stand_in.work_item_fixture("wqi_233", json!({ "relations": [{ "item": "wqi_237", "kind": "parent-of" }] }), None);
    stand_in.work_item_fixture("wqi_237", json!({ "status": "todo" }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
    let mark_of = |cx: &mut VisualTestContext, id: &str| ["none", "low", "high", "urgent"].iter().find_map(|level| bounds(cx, &format!("item-{id}-priority-{level}"))).expect("its mark");
    for (parent, children) in [("wqi_234", &["wqi_236", "wqi_245"][..]), ("wqi_233", &["wqi_237"][..])] {
        // No priority set: nothing drawn, its place kept.
        let mark = bounds(cx, &format!("item-{parent}-priority-none")).expect("its priority's place");
        let mut reach = mark.bottom() - px(2.);
        for (at, child) in children.iter().enumerate() {
            let line = bounds(cx, &format!("item-{child}-tree")).expect("its line");
            let own = mark_of(cx, child);
            // Down from the centre of the parent's mark (or on from the one above), unbroken...
            assert!(near(line.left(), mark.center().x), "{child}: under the parent's mark {line:?} {mark:?}");
            assert!(line.top() <= reach && line.top() >= reach - px(4.), "{child}: from where the line reached {line:?} {reach:?}");
            // ...and in to 4 before what its own mark draws (12 wide in its 16), at its middle.
            assert!(near(line.right(), own.left() + px(2.) - px(4.)) && near(line.bottom(), own.center().y), "{child}: {line:?} {own:?}");
            reach = line.bottom();
            if at + 1 < children.len() {
                let on = bounds(cx, &format!("item-{child}-tree-on")).expect("on down to the next");
                assert!(near(on.left(), line.left()) && near(on.top(), line.bottom()), "{child}: {on:?}");
                reach = on.bottom();
            } else {
                assert!(!shown(cx, &format!("item-{child}-tree-on")), "{child}: the last stops");
            }
        }
    }
}

#[gpui::test]
fn rows_line_up_whatever_names_them_and_lanes_stand_a_little_apart(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_234", json!({ "relations": [{ "item": "wqi_245", "kind": "parent-of" }] }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // An outside number (website#318) takes the same width as #234: statuses and titles line up.
    let (outside, own) = (bounds(cx, "item-wqi_233-number").unwrap(), bounds(cx, "item-wqi_234-number").unwrap());
    assert_eq!((outside.left(), outside.size.width), (own.left(), own.size.width));
    assert_eq!(bounds(cx, "item-wqi_233-status-todo").unwrap().left(), bounds(cx, "item-wqi_234-status-todo").unwrap().left());
    assert_eq!(bounds(cx, "item-wqi_233-title").unwrap().left(), bounds(cx, "item-wqi_234-title").unwrap().left());
    // The sub-items' count sits in the right-hand columns, where another row's labels end.
    assert_eq!(bounds(cx, "item-wqi_234-sub-items-0-of-1").unwrap().right(), bounds(cx, "item-wqi_233-label-lbl_design").unwrap().right());
    // A thin gap between one lane's band and the next, folded or open.
    click(cx, "group-waiting");
    let gap = bounds(cx, "group-todo").unwrap().top() - bounds(cx, "group-waiting").unwrap().bottom();
    assert_eq!(gap, px(4.));
}

#[gpui::test]
fn the_search_is_over_the_list_and_takes_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    // Always there, beside New Item; ⌘F puts the keyboard in it.
    assert!(shown(cx, "queue-search") && shown(cx, "queue-new"));
    cx.update(|window, cx| window.focus(&gpui::Focusable::focus_handle(page.read(cx), cx), cx));
    keys(cx, "secondary-f");
    cx.simulate_input("docs");
    assert_eq!(page.read_with(cx, |page, _| page.query().to_owned()), "docs");
    // Escape clears it, then gives the keyboard back to the list.
    keys(cx, "escape");
    assert_eq!(page.read_with(cx, |page, _| page.query().to_owned()), "");
    keys(cx, "escape");
    cx.simulate_input("x");
    assert_eq!(page.read_with(cx, |page, _| page.query().to_owned()), "");
}

#[gpui::test]
fn an_item_opened_from_the_whole_list_counts_its_place_in_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let listed: Vec<String> = ["wqi_232", "wqi_235", "wqi_231", "wqi_242", "wqi_228", "wqi_229"].map(str::to_owned).to_vec();
    click(cx, "item-wqi_231");
    let walk = page.read_with(cx, |page, _| page.walk());
    assert_eq!(&walk[..6], &listed[..], "the list's own order: {walk:?}");
    assert!(walk.len() > 10 && !walk.contains(&"wqi_251".to_owned()), "every open row, not what's folded away");
    assert!(shown(cx, &format!("item-place-3-of-{}", walk.len())));
    click(cx, "item-next");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Item("wqi_242".into()));
    // The bar stays put while the page scrolls under it.
    let bar = bounds(cx, "item-bar").unwrap();
    let position = bounds(cx, "item-page-scroll").unwrap().center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-400.))), ..Default::default() });
    cx.run_until_parked();
    assert_eq!(bounds(cx, "item-bar").unwrap(), bar);
}

/// Done holds more than a page (#5334): the box lists its first 100 and says how many more there
/// are, the lane counts all of them, and scrolling to the end of what's listed asks for the next
/// page (`more=done:200`, then `300`), till every one is listed.
#[gpui::test]
fn scrolled_to_the_end_of_a_long_lane_the_rest_of_it_is_asked_for_a_page_at_a_time(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.many_done(250);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    page.update(cx, |page, cx| page.act(kuvo::queue::Act::PickStatus("done".into()), cx));
    cx.run_until_parked();
    let listed = |cx: &mut VisualTestContext| (0..250).filter(|ix| page.read_with(cx, |page, _| page.lists(&format!("wqi_d{ix}")))).count();
    let first = listed(cx);
    assert!(first < 250, "the first page lists part of Done: {first}");
    // The count over the list is the box's of all of it, not of the page listed (#5173).
    let done = counts_said(&stand_in, "kuvo/work-queue?owner=all&counts=1&rows=100&statuses=done")["selected_statuses"]["done"].as_u64().unwrap() as usize;
    assert!(done >= 250 && done > first, "Done counted whole: {done}");
    assert!(shown(cx, &format!("queue-narrowed-{done} items")) && shown(cx, &format!("queue-chip-done-count-{done}")), "{done} items");
    let position = bounds(cx, "queue-list").expect("the list").center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    for _ in 0..200 {
        if listed(cx) == 250 {
            break;
        }
        cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))), ..Default::default() });
        cx.run_until_parked();
    }
    assert_eq!(listed(cx), 250, "every Done item, listed as it's scrolled to");
    let asked: Vec<String> = stand_in.seen_at("GET", "kuvo/work-queue").into_iter().map(|seen| seen.path).filter(|path| path.contains("more=")).collect();
    assert!(asked.iter().any(|path| path.ends_with("&more=done:200")) && asked.iter().any(|path| path.ends_with("&more=done:300")), "{asked:?}");
    assert!(!shown(cx, "queue-more-done"), "nothing more to ask for");

    // An item looked at from down there, and another by its arrows: back, the list is where it was,
    // with all it had read.
    let list = bounds(cx, "queue-list").unwrap();
    let within = |cx: &mut VisualTestContext| -> Vec<(String, Pixels)> {
        (0..250).map(|ix| format!("item-wqi_d{ix}")).filter_map(|row| bounds(cx, &row).filter(|at| at.top() >= list.top() && at.bottom() <= list.bottom()).map(|at| (row, at.top()))).collect()
    };
    let before = within(cx);
    assert!(before.len() > 4 && !before.iter().any(|(row, _)| row == "item-wqi_d0"), "far down: {before:?}");
    click(cx, &before[2].0);
    assert!(shown(cx, "item-page"));
    click(cx, "item-previous");
    click(cx, "window-up");
    assert_eq!((listed(cx), within(cx)), (250, before));
}

/// In the tightest window an item's way up is a mark alone: hovered, it says which list it leads to.
#[gpui::test]
fn the_way_up_says_where_it_leads_also_as_a_mark(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_233", json!({ "title": "Keep what was typed when the sign-up email is taken, and say which field to change" }), None);
    let (_, _, cx) = queue(cx, &stand_in);
    by_label(cx, "Design");
    click(cx, "item-wqi_233");
    assert!(bounds(cx, "window-up").unwrap().size.width > px(40.), "by its name");
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SidebarWidth(440.), cx));
    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    let mark = bounds(cx, "window-up").expect("still there");
    assert!(mark.size.width < px(40.), "as a mark: {mark:?}");
    cx.simulate_mouse_move(mark.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "tooltip-Go to Design"));
}

/// A row's marks say what they mean on hover, in the box's words: its priority, where it stands,
/// and who it's for (the bars, rings and faces alone say it only by shape).
#[gpui::test]
fn a_rows_marks_say_what_they_mean_on_hover(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = queue(cx, &stand_in);
    for (mark, words) in [
        ("item-wqi_232-priority-urgent", "Priority: Urgent"),
        ("item-wqi_231-priority-high", "Priority: High"),
        ("item-wqi_234-priority-none", "Priority: Normal"),
        ("item-wqi_231-status-in-progress", "In progress"),
        ("item-wqi_231-assignee", "For Mira"),
    ] {
        let at = bounds(cx, mark).unwrap_or_else(|| panic!("{mark} isn't on screen")).center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(shown(cx, &format!("tooltip-{words}")), "{mark} says “{words}” on hover");
    }
}

/// A sub-item in another status than its parent's still sits under it (in a status of its own, as
/// Linear lists them), where the box placed it, not again in its own lane, and each lane's count
/// is of what it draws; the parent's sub-item count folds them and opens them again.
#[gpui::test]
fn sub_items_in_another_status_sit_under_their_parent_and_fold_with_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // #231 is in progress; its sub-items are in Todo (#243) and Backlog (#237).
    stand_in.work_item_fixture("wqi_231", json!({ "relations": [{ "item": "wqi_243", "kind": "parent-of" }, { "item": "wqi_237", "kind": "parent-of" }] }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // In progress draws its one item and the two under it; Todo's chip counts all of Todo's own.
    assert!(shown(cx, "queue-chip-todo-count-6"));
    let parent = bounds(cx, "item-wqi_231").unwrap();
    let (todo, backlog) = (bounds(cx, "item-wqi_243").unwrap(), bounds(cx, "item-wqi_237").unwrap());
    assert!(todo.top() >= parent.bottom() && todo.top() - parent.bottom() <= px(4.), "right under its parent: {parent:?} {todo:?}");
    assert!(backlog.top() >= todo.bottom() && backlog.top() - todo.bottom() <= px(4.), "the next under it: {todo:?} {backlog:?}");
    assert!(backlog.bottom() < top(cx, "group-todo"), "above the next lane, not in its own");
    assert!(bounds(cx, "item-wqi_237-title").unwrap().left() > bounds(cx, "item-wqi_231-title").unwrap().left(), "indented");
    assert!(shown(cx, "item-wqi_231-sub-items-0-of-2") && shown(cx, "item-wqi_231-sub-items-open"));
    // Folded: gone from under it, and not back in their own lanes either.
    click(cx, "item-wqi_231-sub-items-open");
    assert!(!shown(cx, "item-wqi_243") && !shown(cx, "item-wqi_237"));
    assert!(shown(cx, "item-wqi_231-sub-items-folded") && shown(cx, "item-wqi_231"), "the parent stays, its page unopened");
    click(cx, "item-wqi_231-sub-items-folded");
    assert!(shown(cx, "item-wqi_243") && shown(cx, "item-wqi_237"));
    // In progress's own chip lists In progress alone: its sub-items in Todo and Backlog aren't brought in.
    click(cx, "queue-chip-in-progress");
    assert!(shown(cx, "item-wqi_231") && !shown(cx, "item-wqi_243") && !shown(cx, "item-wqi_237"));
}

/// An older box names a sub-item's parent but doesn't place it: every row is drawn in its own lane,
/// flat, and each lane counts its own status's items, as that box says.
#[gpui::test]
fn an_older_boxs_sub_items_are_drawn_flat_in_their_own_lanes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.older_queue();
    stand_in.work_item_fixture("wqi_231", json!({ "relations": [{ "item": "wqi_243", "kind": "parent-of" }] }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    assert!(top(cx, "item-wqi_243") > top(cx, "group-todo"), "in Todo, as any other");
    assert_eq!(bounds(cx, "item-wqi_243-title").unwrap().left(), bounds(cx, "item-wqi_234-title").unwrap().left(), "not indented");
    assert!(shown(cx, "item-wqi_231-sub-items-0-of-1"), "its parent still says how many are done");
    assert!(shown(cx, "queue-chip-in-progress-count-1") && shown(cx, "queue-chip-todo-count-6"));
}

/// An item's page lists its related items as the box lists them (each once, the box says): its
/// sub-items only under Sub-items, never again in Related. An older box's mention of an item that's
/// linked too is drawn as it came.
#[gpui::test]
fn related_lists_what_the_box_lists_and_leaves_sub_items_to_their_heading(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let link = |id: &str, kind: &str, title: &str| json!({ "id": id, "kind": kind, "title": title });
    stand_in.work_item_fixture("wqi_234", json!({ "itemRelations": [
        link("wqi_245", "parent-of", "The onboarding's second step, simpler"),
        link("wqi_244", "mentions", "New icons for the mobile tab bar"),
        link("wqi_243", "blocked-by", "A calmer empty state for the dashboard"),
        link("wqi_243", "mentions", "A calmer empty state for the dashboard"),
    ] }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    assert!(shown(cx, "sub-item-wqi_245") && !shown(cx, "item-related-wqi_245-parent-of"));
    for (at, said) in ["item-related-wqi_244-mentions", "item-related-wqi_243-blocked-by", "item-related-wqi_243-mentions"].iter().enumerate() {
        assert!(shown(cx, said) && shown(cx, &format!("item-relation-{at}")), "{said}");
    }
    assert!(!shown(cx, "item-relation-3"), "three rows");
}

/// A related item's long title ends in "…" inside the column beside the page, never past it.
#[gpui::test]
fn a_long_related_title_stays_inside_its_column(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let long = "Switching to Rust stops a computer for a whole-home copy, and the Mini was down for sixteen minutes while it copied everything";
    stand_in.work_item_fixture("wqi_244", json!({ "title": long }), None);
    stand_in.work_item_fixture("wqi_234", json!({ "relations": [{ "item": "wqi_244", "kind": "mentioned-in" }] }), None);
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    // (Narrow, just wide enough for the column beside it.)
    cx.simulate_resize(size(px(1000.), px(900.)));
    cx.run_until_parked();
    click(cx, "item-wqi_234");
    let side = bounds(cx, "item-side").expect("the column beside it");
    for part in ["item-related", "item-relation-0", "item-relation-0-title"] {
        let at = bounds(cx, part).unwrap_or_else(|| panic!("{part}"));
        assert!(at.right() <= side.right() + px(0.5), "{part} ends at {:?}, past its column's {:?}", at.right(), side.right());
    }
}

/// However many lines an item's title takes, all of it is there, from its first word: in a narrow
/// window its page scrolls, and the title doesn't.
#[gpui::test]
fn a_long_title_is_whole_in_a_narrow_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let long = "Switching to Rust stops a computer for a whole-home copy, and the Mini was down for sixteen minutes ".repeat(4);
    stand_in.work_item_fixture("wqi_244", json!({ "title": long.trim() }), None);
    let (_, _, cx) = queue(cx, &stand_in);
    cx.simulate_resize(size(px(760.), px(900.)));
    cx.run_until_parked();
    click(cx, "item-wqi_244");
    let title = bounds(cx, "item-title").unwrap();
    // Typed at its very top left, a word is the title's first.
    cx.simulate_click(title.origin + gpui::point(px(2.), px(6.)), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_input("Again: ");
    keys(cx, "secondary-enter");
    let saved = bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_244").remove(0)["title"].clone();
    assert!(saved.as_str().unwrap().starts_with("Again: Switching to Rust"), "{saved}");
}

/// An item's title starts level with "Properties" beside it, with no number over it (the bar
/// above says it), short or wrapped over lines; narrow, the column goes under and the title stays first.
#[gpui::test]
fn an_items_title_starts_level_with_its_properties(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let long = "Switching to Rust stops a computer for a whole-home copy, and the Mini was down for sixteen minutes while it copied everything over to the new one";
    stand_in.work_item_fixture("wqi_244", json!({ "title": long }), None);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    let open = |cx: &mut VisualTestContext, item: &str| {
        page.update(cx, |page, cx| page.show(Some(&format!("item:{item}")), cx));
        cx.run_until_parked();
    };
    for (item, lines) in [("wqi_234", 1.), ("wqi_244", 2.)] {
        open(cx, item);
        let (title, properties) = (bounds(cx, "item-title").expect("its title"), bounds(cx, "item-properties").expect("Properties"));
        assert_eq!(title.top(), properties.top(), "{item}: the title starts where Properties does");
        assert!(title.size.height >= px(30. * lines), "{item}: {lines} line(s), {:?} tall", title.size.height);
        assert!(top(cx, "item-head") < title.top() && shown(cx, "item-crumb"));
    }
    cx.simulate_resize(size(px(800.), px(1800.)));
    cx.run_until_parked();
    assert!(top(cx, "item-title") < top(cx, "item-properties"), "narrow, Properties is under it");
}

/// With the queue read a page at a time (#5334), a sub-item whose parent is further down the lane
/// than is loaded yet stays in its own place, as any other item; once the parent's page comes, it
/// sits under the parent.
#[gpui::test]
fn a_sub_item_waits_in_its_own_place_till_its_parents_page_is_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.many_done(150);
    // The first of the many Done items is a sub-item of the 141st, past Done's first page.
    stand_in.work_item_fixture("wqi_d140", json!({ "relations": [{ "item": "wqi_d0", "kind": "parent-of" }] }), None);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "queue-chip-done");
    let lists = |cx: &mut VisualTestContext, id: &str| page.read_with(cx, |page, _| page.lists(id));
    assert!(!lists(cx, "wqi_d140"), "its parent isn't read yet");
    let rows = page.read_with(cx, |page, _| page.listed());
    let first = rows.iter().position(|id| id == "wqi_d0").expect("listed in its own place");
    assert_eq!(rows.get(first + 1).map(String::as_str), Some("wqi_d1"), "with the rest of Done's first page");
    // Scrolled to the end of what Done lists: its next page, with the parent, and the sub-item under it.
    let position = bounds(cx, "queue-list").expect("the list").center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    for _ in 0..100 {
        if lists(cx, "wqi_d140") {
            break;
        }
        cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))), ..Default::default() });
        cx.run_until_parked();
    }
    assert!(lists(cx, "wqi_d140"), "Done's next page read");
    let rows = page.read_with(cx, |page, _| page.listed());
    let parent = rows.iter().position(|id| id == "wqi_d140").expect("the parent listed");
    assert_eq!(rows.get(parent + 1).map(String::as_str), Some("wqi_d0"), "the sub-item right under its parent");
    assert_eq!(rows.iter().filter(|id| *id == "wqi_d0").count(), 1, "once");
}

/// A box that words the Work Queue (#5622): an item's history is listed in its words and order,
/// with its comments where it puts them; its page's main button is the one it says (none where it
/// says none); and a list that lists nothing says what the box says. Nothing of it is this app's.
#[gpui::test]
fn the_box_words_an_items_history_its_main_button_and_an_empty_list(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.queue_says("Nothing here, as the box says it.", 0);
    stand_in.work_item_fixture("wqi_234", json!({
        "notes": [{ "id": "nte_a", "number": 1, "at": NOW - 2000.0, "by": { "user": true }, "text": "A comment." }, { "id": "nte_b", "number": 2, "at": NOW - 1000.0, "by": { "user": true }, "text": "Its reply.", "replyTo": NOW - 2000.0 }],
        "activity": [
            { "at": NOW - 3000.0, "words": "Someone started this, as the box says it" },
            { "at": NOW - 2000.0, "note": "nte_a", "replies": ["nte_b"] },
            { "at": NOW - 500.0, "words": "And then something else" },
        ],
    }), None);
    let (_workspace, page, cx) = queue(cx, &stand_in);
    click(cx, "item-wqi_234");
    let activity = page.read_with(cx, |page, _| page.activity());
    let words: Vec<String> = activity.iter().map(|entry| match entry {
        kuvo::queue::Entry::Happened { words, .. } => words.clone(),
        kuvo::queue::Entry::Comment { note, replies, .. } => format!("{} ({})", note.text, replies.iter().map(|reply| reply.text.as_str()).collect::<Vec<_>>().join(", ")),
    }).collect();
    assert_eq!(words, ["Someone started this, as the box says it", "A comment. (Its reply.)", "And then something else"]);
    // No main button: the box says none, though this app would have offered Mark Done.
    assert!(shown(cx, "item-head") && !shown(cx, "item-finish"));
    // The box's button, where it says one.
    stand_in.work_item_fixture("wqi_234", json!({ "finish": { "status": "canceled", "title": "Put It Away" } }), None);
    page.update(cx, |page, cx| page.read(cx));
    cx.run_until_parked();
    assert!(shown(cx, "item-finish"));
    click(cx, "item-finish");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/work-queue/items/wqi_234").last().map(|body| body["status"].clone()), Some(json!("canceled")));
    // A list that lists nothing: the box's words for it.
    page.update(cx, |page, cx| page.show(None, cx));
    cx.run_until_parked();
    click(cx, "queue-search");
    cx.simulate_input("zzz");
    assert!(shown(cx, "queue-empty-Nothing here, as the box says it."));
}

/// An item's labels take the width they need, not a column of their own: its title has the rest,
/// and without labels all of it. The labels still end where every row's do.
#[gpui::test]
fn a_title_has_the_room_its_labels_leave(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let long = "Switching to Rust stops a computer for a whole-home copy, and the Mini was down for sixteen minutes while it copied everything over to the new one";
    for (item, labels) in [("wqi_234", json!([])), ("wqi_235", json!(["lbl_bug"])), ("wqi_236", json!(["lbl_docs", "lbl_launch"]))] {
        stand_in.work_item_fixture(item, json!({ "title": long, "labels": labels, "relations": [], "status": "todo" }), None);
    }
    let (_workspace, _page, cx) = queue(cx, &stand_in);
    let title = |cx: &mut VisualTestContext, item: &str| bounds(cx, &format!("item-{item}-title")).expect("its title");
    let (none, one, two) = (title(cx, "wqi_234"), title(cx, "wqi_235"), title(cx, "wqi_236"));
    assert!(none.right() > one.right() && one.right() > two.right(), "{none:?} {one:?} {two:?}");
    assert!(!shown(cx, "item-wqi_234-labels"));
    let (one_labels, two_labels) = (bounds(cx, "item-wqi_235-labels").unwrap(), bounds(cx, "item-wqi_236-labels").unwrap());
    assert!(one_labels.left() - one.right() < px(24.), "no empty room between them: {one:?} {one_labels:?}");
    assert!((one_labels.right() - two_labels.right()).abs() <= px(1.), "they end in one line");
}
