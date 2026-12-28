//! The rings at the sidebar's foot and their cards as the box words them (#952, PROTOCOL.md "Cards and the
//! rail"): each card shows only its own account, a dot marks one used up,
//! "Use a Reset" shows only where the box offers one and asks first in its own line, and an
//! agent's many accounts are one ring whose card lists them. Every card has the same parts in the
//! same places (#6550): the agent's name, a row for each limit, what there is to do, a foot. The box is the
//! stand-in, answering as the box does; the pointer and clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::rings::PinStands;
use kuvo::stand_in::areas::UsageSample;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, TextSize, Theme, row::COLUMN_ROW, theme::scaled};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, sample: UsageSample) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_usage_sample(sample);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(900.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (stand_in, workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// Rests the pointer on a ring until its card opens.
fn rest_on(cx: &mut VisualTestContext, ring: &str) {
    let at = bounds(cx, ring).unwrap_or_else(|| panic!("{ring} isn't on screen")).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
    cx.run_until_parked();
    settle(cx);
    assert!(shown(cx, "ring-card"), "{ring}'s card opens");
}

/// The card's frame. Under it, `ring-card` reaches on to the ring, unseen, for the pointer to cross.
fn card_frame(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    bounds(cx, "ring-card").map(|card| Bounds { size: gpui::size(card.size.width, card.size.height - px(8.)), ..card })
}

/// Draws the frames a card takes to move in.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..12 {
        cx.executor().advance_clock(std::time::Duration::from_micros(16_667));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

/// Opens a ring's card in a window `height` tall at a text size, wherever the ring is: in the sidebar's foot,
/// or behind "+N" where there's no room for it.
fn open_card(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, ring: usize, height: f32, text: TextSize) {
    cx.update(|_, cx| TextSize::set(text, cx));
    cx.simulate_resize(size(px(1200.), px(height)));
    cx.run_until_parked();
    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    rings.update(cx, |rings, cx| {
        rings.show_more(cx);
        rings.show_card(ring, cx);
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn each_rings_card_shows_only_its_own_account_and_no_ring_carries_a_dot(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    // Claude's two accounts (Max active, $20 used up), Codex lasting, and
    // Antigravity's many: their arcs say so, with no dot on any ring.
    assert!(shown(cx, "ring-0") && shown(cx, "ring-1") && shown(cx, "ring-2") && !shown(cx, "ring-3"));
    assert!(!shown(cx, "ring-0-dot") && !shown(cx, "ring-1-dot") && !shown(cx, "ring-2-dot"));

    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary") && shown(cx, "card-codex-line-secondary"));
    assert!(!shown(cx, "card-claude-Max-line-five_hour"), "nothing of Claude on Codex's card");
    // 5-hour first, then Weekly.
    assert!(bounds(cx, "card-codex-line-primary").unwrap().top() < bounds(cx, "card-codex-line-secondary").unwrap().top());
}

/// The user, looking at the rings (#5076): "why is the claude accounts listed seperately? shouldnt it
/// be grouped together like agy". Two accounts are one ring, its card the Ledger (#5283): a line
/// each, named by its own name ("there could be 5 accounts and all could be in use at the same
/// time": no "in use", no check). Under them, one plan's details (#5916): at first the one the
/// ring shows, as the box says; a click on another line shows its details instead.
#[gpui::test]
fn several_plans_show_the_rings_details_and_a_click_selects_another(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    assert!(shown(cx, "ring-0-count"), "its count beside it, as Antigravity's many");
    rest_on(cx, "ring-0");
    assert!(!shown(cx, "ledger-claude-Max-toned") && !shown(cx, "ledger-claude-$20-toned"));
    // (Max, with room left, is the plan the box's ring shows; $20 is used up.)
    assert!(shown(cx, "ledger-claude-Max-selected") && shown(cx, "ledger-claude-$20-unselected"), "the ring's plan selected at first");
    assert!(shown(cx, "ledger-details-claude-Max") && shown(cx, "card-claude-Max-line-five_hour"), "its details under the list");
    assert!(!shown(cx, "ledger-details-claude-$20") && !shown(cx, "card-claude-$20-line-five_hour"), "only its");
    assert!(!shown(cx, "ring-card-aside"), "nothing beside the name");
    assert_eq!(bounds(cx, "ledger-claude-$20").unwrap().size.height, px(32.), "one line");
    let name = bounds(cx, "ring-card-title").unwrap();
    assert_eq!(bounds(cx, "ledger-claude-Max-selected").unwrap().left(), name.left());
    assert_eq!(bounds(cx, "card-claude-Max-line-five_hour-name").unwrap().left(), name.left());
    assert!(!shown(cx, "ring-card-resets"), "Claude has no reset to use");

    click(cx, "ledger-claude-$20");
    assert!(shown(cx, "ledger-claude-$20-selected") && shown(cx, "ledger-claude-Max-unselected"), "$20 selected");
    let five = bounds(cx, "card-claude-$20-line-five_hour").expect("its 5-hour");
    let week = bounds(cx, "card-claude-$20-line-seven_day").expect("its week");
    let list = bounds(cx, "ledger-rows").unwrap();
    assert!(list.bottom() <= five.top() && five.bottom() <= week.top(), "under the list");
    assert!(!shown(cx, "card-claude-Max-line-five_hour"), "Max's gone");
    assert!(shown(cx, "ring-claude-Max-arc-0-level"), "the ring still shows the box's plan");

    click(cx, "ledger-claude-$20");
    assert!(shown(cx, "ledger-claude-$20-selected"), "a click again keeps it selected");
}

/// #5916 (and #5502 before it): opening or switching a plan's details changed the card's height,
/// and from a ring low in the window it grew upward, its top passing the pointer, which closed it.
/// The card keeps one height and one place from its first frame, through every switch, from a high
/// ring and a low one, in a tall window and a short one.
#[gpui::test]
fn the_card_keeps_its_height_and_place_through_every_switch(cx: &mut TestAppContext) {
    for (sample, ring, plans) in [
        (UsageSample::Cards, "ring-0", vec!["ledger-claude-$20", "ledger-claude-Max", "ledger-claude-$20"]),
        (UsageSample::CardsPlans, "ring-0", vec!["ledger-claude-serhat-mbp", "ledger-claude-devbox", "ledger-claude-mini-local", "ledger-claude-devbox"]),
        (UsageSample::Cards, "ring-2", vec!["ledger-antigravity-Lab 07", "ledger-antigravity-Research", "ledger-antigravity-Lab 12"]),
    ] {
        // (640: the shortest window with all three rings in sight; the low ring's card is raised.)
        for height in [900., 640.] {
            let (_stand_in, _workspace, cx) = open(cx, sample);
            cx.simulate_resize(size(px(1200.), px(height)));
            cx.run_until_parked();
            // Its first frame, where it's placed: it never moves up or down after.
            let at = bounds(cx, ring).unwrap().center();
            cx.simulate_mouse_move(at, None, Modifiers::default());
            cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
            cx.run_until_parked();
            let first = bounds(cx, "ring-card").unwrap_or_else(|| panic!("{ring}'s card at {height}"));
            rest_on(cx, ring);
            let card = bounds(cx, "ring-card").unwrap();
            // (It rises into place by a few points.)
            assert!(card.size == first.size && (first.top() - card.top()).abs() <= px(4.), "{ring} at {height}: no jump after its first frame: {first:?}, {card:?}");
            assert!(card.top() >= px(0.) && card.bottom() <= px(height), "inside the window at {height}: {card:?}");
            for plan in &plans {
                let at = bounds(cx, plan).unwrap_or_else(|| panic!("{plan} at {height}")).center();
                cx.simulate_click(at, Modifiers::default());
                cx.run_until_parked();
                let now = bounds(cx, "ring-card").unwrap_or_else(|| panic!("the card closed after {plan} at {height}"));
                assert_eq!((now.top(), now.bottom()), (card.top(), card.bottom()), "{plan} at {height}: same height, same place");
                assert!(now.contains(&at), "the pointer is still over the card");
                assert!(shown(cx, &format!("{plan}-selected")), "{plan} selected");
            }
        }
    }
}

/// #5502: moving from a high ring to a low one, the card is placed from the low ring at once and
/// stays when the pointer reaches it (it was placed from the ring before, then jumped, and the
/// pointer, off it, closed it).
#[gpui::test]
fn a_card_moved_to_a_low_ring_stays_where_it_opened(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    cx.simulate_resize(size(px(1200.), px(700.)));
    cx.run_until_parked();
    rest_on(cx, "ring-0");
    rest_on(cx, "ring-1");
    let opened = bounds(cx, "ring-card").unwrap();
    let inside = opened.center();
    cx.simulate_mouse_move(inside, None, Modifiers::default());
    cx.run_until_parked();
    for _ in 0..4 {
        cx.executor().advance_clock(std::time::Duration::from_micros(16_667));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
    }
    let now = bounds(cx, "ring-card").expect("the card stays open under the pointer");
    assert_eq!((now.top(), now.bottom()), (opened.top(), opened.bottom()), "it didn't move when the pointer reached it");
    assert!(now.top() >= px(0.) && now.bottom() <= px(700.), "inside the window: {now:?}");
}

/// In a window too short for the whole card, at any text size, its list of plans gives way and
/// scrolls: the card stays inside the window with its details whole, the tallest plan's too, and
/// switching plans or asking to use a reset never moves it. With room, the list shows five lines
/// and half of the next, which says there are more.
#[gpui::test]
fn a_card_in_a_short_window_keeps_its_foot_on_screen(cx: &mut TestAppContext) {
    for text in [TextSize::Default, TextSize::Larger] {
        // (480: the shortest the window gets.)
        for height in [480., 560., 900.] {
            let (_stand_in, workspace, cx) = open(cx, UsageSample::CardsTall);
            open_card(&workspace, cx, 2, height, text);
            let at = format!("{text:?} at {height}");
            settle(cx);
            let card = card_frame(cx).unwrap_or_else(|| panic!("the card, {at}"));
            let list = bounds(cx, "ledger-rows").unwrap();
            let line = scaled(COLUMN_ROW);
            assert!(card.top() >= px(8.) && card.bottom() <= px(height - 8.), "inside the window, {at}: {card:?}");
            assert!(list.size.height >= line, "a line at least, {at}: {list:?}");
            if height == 900. {
                assert_eq!(list.size.height, line * 5.5, "five and a half lines with room, {at}");
            } else if height == 480. {
                assert!(list.size.height < line * 5.5, "the list gave way, {at}: {list:?}");
            }
            let same = |cx: &mut VisualTestContext, after: &str| {
                assert_eq!(card_frame(cx).map(|now| (now.top(), now.bottom())), Some((card.top(), card.bottom())), "{after}, {at}: same height, same place");
                assert_eq!(bounds(cx, "ledger-rows").map(|now| (now.top(), now.bottom())), Some((list.top(), list.bottom())), "{after}, {at}: the list too");
                let details = bounds(cx, "ledger-details").unwrap();
                assert!(details.top() >= list.bottom() && details.bottom() <= card.bottom(), "{after}, {at}: the details whole: {details:?} in {card:?}");
            };
            same(cx, "moved in");
            for plan in ["Lab 07", "Lab 12", "Research"] {
                let row = bounds(cx, &format!("ledger-antigravity-{plan}")).unwrap();
                assert!(list.contains(&row.center()), "{plan} in the list, {at}: {row:?} in {list:?}");
                click(cx, &format!("ledger-antigravity-{plan}"));
                assert!(shown(cx, &format!("ledger-antigravity-{plan}-selected")), "{plan} selected, {at}");
                same(cx, plan);
            }
            click(cx, "ring-card-use-reset");
            let question = bounds(cx, "ring-card-confirm-use").expect("its question");
            assert!(question.bottom() <= card.bottom(), "the question whole, {at}");
            same(cx, "asking to use a reset");
        }
    }
}

/// The ring's plan is in view as its card opens, however few lines the window leaves the list.
#[gpui::test]
fn the_rings_plan_is_in_view_in_a_short_window(cx: &mut TestAppContext) {
    for (text, height) in [(TextSize::Default, 480.), (TextSize::Larger, 480.), (TextSize::Larger, 900.)] {
        let (_stand_in, workspace, cx) = open(cx, UsageSample::CardsRingLow);
        open_card(&workspace, cx, 2, height, text);
        let line = bounds(cx, "ledger-antigravity-Lab 30-selected").expect("Lab 30, the ring's, selected");
        let list = bounds(cx, "ledger-rows").unwrap();
        assert!(line.top() >= list.top() - px(0.5) && line.bottom() <= list.bottom() + px(0.5), "in view, {text:?} at {height}: {line:?} in {list:?}");
    }
}

/// A window made shorter while the card is open takes the card with it: it's never held at the
/// height it had before.
#[gpui::test]
fn a_window_made_shorter_shrinks_an_open_card(cx: &mut TestAppContext) {
    let (_stand_in, workspace, cx) = open(cx, UsageSample::CardsTall);
    open_card(&workspace, cx, 2, 900., TextSize::Larger);
    settle(cx);
    let tall = card_frame(cx).unwrap().size.height;
    cx.simulate_resize(size(px(1200.), px(480.)));
    // (Its ring is behind "+N" in a window that short: out, with its card.)
    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    rings.update(cx, |rings, cx| rings.show_more(cx));
    cx.run_until_parked();
    settle(cx);
    let short = card_frame(cx).expect("still open");
    assert!(short.size.height < tall && short.top() >= px(8.) && short.bottom() <= px(472.), "inside the window: {short:?}");
}

/// An agent's plans past six scroll: its card opens with the ring's plan in view, wherever it is
/// in the list, after another ring's card too.
#[gpui::test]
fn the_rings_plan_is_in_view_when_its_card_opens(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsRingLow);
    rest_on(cx, "ring-0");
    rest_on(cx, "ring-2");
    let line = bounds(cx, "ledger-antigravity-Lab 30-selected").expect("Lab 30, the ring's, selected");
    let list = bounds(cx, "ledger-rows").unwrap();
    assert!(line.top() >= list.top() && line.bottom() <= list.bottom(), "in view: {line:?} in {list:?}");
    assert!(shown(cx, "card-antigravity-Lab 30-line-gemini-5h"), "its details under the list");
}

/// What's selected doesn't outlive the card: once it closes (the pointer gone), resting on the
/// ring again shows the ring's plan, as at first.
#[gpui::test]
fn a_card_shown_again_starts_at_the_rings_plan(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    click(cx, "ledger-claude-$20");
    assert!(shown(cx, "ledger-claude-$20-selected"));
    cx.simulate_mouse_move(gpui::point(px(900.), px(100.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();
    assert!(!shown(cx, "ring-card"), "closed");
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-Max-selected") && !shown(cx, "card-claude-$20-line-five_hour"));
}

/// An account that hasn't been read says so once, at its foot, and never a figure or a time.
#[gpui::test]
fn an_account_not_read_yet_says_when_it_will_be(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsPlans);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-devbox-fullest-–"), "no figure on its row: not 0%");
    click(cx, "ledger-claude-devbox");
    assert!(shown(cx, "ring-card-updated-Read when a session first runs"));
    assert!(!shown(cx, "card-claude-devbox-note"), "said once");
}

/// One account's card starts open: its windows, one line each, nothing to click first.
#[gpui::test]
fn a_single_account_starts_open(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-1");
    // No line to pick its one account: the agent's name, then its windows, then the foot.
    assert!(!shown(cx, "ledger-codex") && !shown(cx, "ledger-codex-pin-unpinned"), "nothing to pick from one account");
    let (name, five) = (bounds(cx, "ring-card-title").unwrap(), bounds(cx, "card-codex-line-primary").unwrap());
    assert!(name.bottom() <= five.top());
    for window in ["primary", "secondary"] {
        let line = bounds(cx, &format!("card-codex-line-{window}")).unwrap();
        assert_eq!(line.size.height, five.size.height, "{window}: the one kind of row");
        assert!(shown(cx, &format!("card-codex-line-{window}-percent-calm")));
        assert!(shown(cx, &format!("card-codex-line-{window}-pause")), "{window}: its pause slider");
    }
    let foot = bounds(cx, "ring-card-foot-current").unwrap();
    assert!(foot.top() >= bounds(cx, "card-codex-line-secondary").unwrap().bottom(), "the foot under them");
    assert!(shown(cx, "ring-card-updated-Updated 2m ago") && shown(cx, "ring-card-refresh"), "its last reading, beside ↻");
}

/// The selected plan has its own window colours and estimates.
#[gpui::test]
fn a_plan_that_needs_you_is_coloured(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-$20-fullest-100%") && shown(cx, "ledger-claude-Max-fullest-62%"), "each account's fullest limit");
    assert!(!shown(cx, "card-claude-Max-line-five_hour-percent-warning"));
    assert_eq!(bounds(cx, "card-claude-Max-line-five_hour").unwrap().size.height, bounds(cx, "card-claude-Max-line-seven_day").unwrap().size.height, "compact rows one height");
    click(cx, "ledger-claude-$20");
    assert!(shown(cx, "card-claude-$20-line-five_hour-percent-danger"));
}

/// The user's card (#977): "Use a Reset" asked in a popover half over the card, and pressing its
/// "Use Reset" closed the card without using the reset (the popover was off the card, so the
/// pointer on it had left the card). The question now takes the footer's place, inside the card;
/// the pointer resting on its button keeps the card open, the reset is used, and the card says so.
#[gpui::test]
fn use_a_reset_asks_in_place_in_the_card_then_uses_it_and_the_card_says_so(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-1");
    let footer = bounds(cx, "ring-card-resets").expect("Codex's resets, below its windows");
    assert!(footer.top() >= bounds(cx, "card-codex-line-secondary").unwrap().bottom(), "below the windows");
    assert!(shown(cx, "ring-card-resets-2 resets left"));

    let before = bounds(cx, "ring-card").unwrap();
    click(cx, "ring-card-use-reset");
    let card = bounds(cx, "ring-card").unwrap();
    assert_eq!((card.top(), card.bottom()), (before.top(), before.bottom()), "asking doesn't change the card's height (#5916)");
    let confirm = bounds(cx, "ring-card-confirm").expect("it asks first");
    assert!(card.contains(&confirm.origin) && card.contains(&confirm.bottom_right()), "in place, inside the card: {card:?} / {confirm:?}");
    assert!(!shown(cx, "ring-card-use-reset"), "the question takes the footer's row");
    assert!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/limits/reset").is_empty(), "nothing used before it's confirmed");

    // The pointer goes to the button and rests there: the card stays.
    let button = bounds(cx, "ring-card-confirm-use").expect("its button").center();
    cx.simulate_mouse_move(button, None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();
    assert!(shown(cx, "ring-card-confirm"), "the card stays open while the pointer is on its question");

    click(cx, "ring-card-confirm-use");
    let asked = stand_in.seen_at("POST", "kuvo/agents/api/kuvo/limits/reset");
    assert_eq!(asked.len(), 2, "offered, then confirmed once");
    assert_eq!(asked[1].body.as_ref().unwrap()["row"], "codex#pro");
    assert_eq!(asked[1].body.as_ref().unwrap()["confirm"], "rsc_stand_in");
    assert!(!shown(cx, "ring-card-confirm"));
    assert!(shown(cx, "ring-card"), "the card stays open");
    assert!(shown(cx, "ring-card-resets-1 reset left"), "and says what's left");
}

/// Using the last reset takes the resets' row away (the box offers none once there are none):
/// the card doesn't grow shorter while it's open, so it stays under the pointer on its question.
#[gpui::test]
fn using_the_last_reset_never_shrinks_the_card_under_the_pointer(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-1");
    let card = bounds(cx, "ring-card").unwrap();
    for _ in 0..2 {
        click(cx, "ring-card-use-reset");
        let button = bounds(cx, "ring-card-confirm-use").expect("its question").center();
        cx.simulate_mouse_move(button, None, Modifiers::default());
        click(cx, "ring-card-confirm-use");
    }
    assert!(!shown(cx, "ring-card-resets"), "none left, none offered");
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();
    let now = bounds(cx, "ring-card").expect("still open under the pointer");
    assert_eq!((now.top(), now.bottom()), (card.top(), card.bottom()), "the same height and place");
}

#[gpui::test]
fn cancel_closes_the_confirm_and_uses_nothing(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-1");
    click(cx, "ring-card-use-reset");
    click(cx, "ring-card-confirm-cancel");
    assert!(!shown(cx, "ring-card-confirm"));
    assert!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/limits/reset").is_empty());
}

#[gpui::test]
fn no_reset_offered_means_no_footer(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsFew);
    // Antigravity's four, Codex with no reset, then Claude's, empty: nothing is read of it yet.
    assert!(shown(cx, "ring-1") && shown(cx, "ring-2") && !shown(cx, "ring-3"));
    assert!(shown(cx, "ring-claude-arc-0-muted"));
    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary"));
    assert!(!shown(cx, "ring-card-resets") && !shown(cx, "ring-card-use-reset"));
}

#[gpui::test]
fn an_agents_many_accounts_are_one_ring_and_its_card_a_row_each(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    // Claude's two, Codex, and Antigravity's twenty as one ring with their count.
    assert!(shown(cx, "ring-2") && shown(cx, "ring-2-count") && !shown(cx, "ring-3"));
    rest_on(cx, "ring-2");
    // The ring's, the one with the least room left (Lab 12; Lab 07 is used up), selected.
    assert!(shown(cx, "ledger-antigravity-Lab 12-selected") && shown(cx, "ledger-antigravity-Lab 07-unselected"));
    assert!(shown(cx, "card-antigravity-Lab 12-line-gemini-5h") && !shown(cx, "card-antigravity-Lab 07-line-gemini-5h"));
    click(cx, "ledger-antigravity-Lab 07");
    assert!(shown(cx, "card-antigravity-Lab 07-line-gemini-5h"), "Lab 07's, once picked");
    assert!(!shown(cx, "card-antigravity-Lab 12-line-gemini-5h"));
}

#[gpui::test]
fn a_card_whose_numbers_arent_current_keeps_them_and_says_as_of_when(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "card-antigravity-line-gemini-5h") && shown(cx, "card-antigravity-line-gemini-weekly"), "its last numbers, never an empty card");
    assert!(shown(cx, "ring-card-updated-Updated 3h ago, when it last ran"), "when they're from, and why they're old, at its foot");
    assert!(shown(cx, "ring-card-foot-old") && !shown(cx, "card-antigravity-note"), "in one place");
}

/// Codex "as of 11:11" looked bright green at 19:22 (#5298). Readings the box says are all old
/// (`card.stale`) draw their ring and bars muted, with when they're from at the card's head; one old
/// line on a current card is muted alone; where the box says nothing, each is drawn in its colour.
#[gpui::test]
fn old_readings_are_drawn_muted_and_current_ones_in_their_colour(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    // Antigravity's readings are all old, and Codex's week: the box has no figure for either
    // (`meter.tone: unknown`), so their arcs are muted, never in a level's colour.
    assert!(shown(cx, "ring-antigravity-arc-0-muted") && !shown(cx, "ring-antigravity-arc-0-level"));
    assert!(shown(cx, "ring-codex-arc-0-muted") && !shown(cx, "ring-codex-arc-0-level"));

    rest_on(cx, "ring-0");
    assert!(shown(cx, "card-antigravity-line-gemini-5h-muted") && shown(cx, "card-antigravity-line-gemini-weekly-muted"));
    assert!(shown(cx, "card-antigravity-line-gemini-5h-percent-muted") && !shown(cx, "card-antigravity-line-gemini-5h-percent-calm"), "its % muted too");
    assert!(shown(cx, "ring-card-updated-Updated 3h ago, when it last ran"), "when they're from, at its foot");
    cx.simulate_mouse_move(gpui::point(px(900.), px(800.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();

    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-secondary-muted"), "its old week, muted");
    assert!(shown(cx, "card-codex-line-primary-toned") && !shown(cx, "card-codex-line-primary-muted"), "its current 5-hour in its colour");
    assert!(shown(cx, "ring-card-updated-Updated 2m ago") && shown(cx, "ring-card-foot-current"), "its newest reading at its foot, as on every card");
}

/// A box before the rings' meter (79e6955c34), which says each window's ring: as of the box.
fn before_meters(stand_in: &StandIn, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    stand_in.set_before_meters();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

/// "these circles keep going gray and it drives me crazy" (#5803): from a box before the meter,
/// each ring is drawn from what the box says of it (`state`), not from its card as a whole: Codex's
/// current 5-hour keeps its colour beside its old week, and Antigravity's old rings are muted.
#[gpui::test]
fn each_ring_is_drawn_from_its_own_state(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::CardsAsOf);
    before_meters(&stand_in, &workspace, cx);
    assert!(shown(cx, "ring-codex-arc-0-level"), "Codex's 5-hour is current: in its colour");
    assert!(shown(cx, "ring-codex-arc-1-muted") && !shown(cx, "ring-codex-arc-1-level"), "its week is old: muted, though its card isn't all old");
    assert!(shown(cx, "ring-antigravity-arc-0-muted") && shown(cx, "ring-antigravity-arc-1-muted"));
}

/// A ring the box said is current until a moment greys at that moment, with no word from the box
/// since (a box that's away, or late): never a colour for a number that may be wrong by then.
#[gpui::test]
fn a_ring_greys_at_its_own_deadline_with_no_new_data(cx: &mut TestAppContext) {
    // (Hours pass here at once: the bots' faces hold still for them.)
    cx.update(|cx| cx.set_reduce_motion(true));
    let (stand_in, workspace, cx) = open(cx, UsageSample::CardsAsOf);
    before_meters(&stand_in, &workspace, cx);
    let refreshes = stand_in.usage_refreshes();
    // (Codex's 5-hour was read two minutes ago: current for 28 minutes more.)
    cx.executor().advance_clock(std::time::Duration::from_secs(27 * 60));
    cx.run_until_parked();
    assert!(shown(cx, "ring-codex-arc-0-level"), "still current a minute before");
    cx.executor().advance_clock(std::time::Duration::from_secs(61));
    cx.run_until_parked();
    assert!(shown(cx, "ring-codex-arc-0-muted") && !shown(cx, "ring-codex-arc-0-level"), "muted at its deadline");
    assert_eq!(stand_in.usage_refreshes(), refreshes, "no ↻ asked for it");
    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary-muted"), "its card's 5-hour muted with it");
}

/// The same with the box's meter, each ring's one arc: Codex's (all its readings current, until 28
/// minutes from now) greys at its own `freshUntil`, while Antigravity's, all old, is muted
/// throughout; Claude's, read as Codex's, greys with it.
#[gpui::test]
fn a_rings_meter_greys_at_its_own_deadline_with_no_new_data(cx: &mut TestAppContext) {
    // (Hours pass here at once: the bots' faces hold still for them.)
    cx.update(|cx| cx.set_reduce_motion(true));
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsOneOld);
    assert!(shown(cx, "ring-codex-arc-0-level") && !shown(cx, "ring-codex-arc-1"), "one arc, current, in its tone");
    assert!(shown(cx, "ring-antigravity-Lab 12-arc-0-muted"), "Antigravity's, all old, muted");
    cx.executor().advance_clock(std::time::Duration::from_secs(27 * 60));
    cx.run_until_parked();
    assert!(shown(cx, "ring-codex-arc-0-level"), "still current a minute before");
    cx.executor().advance_clock(std::time::Duration::from_secs(61));
    cx.run_until_parked();
    assert!(shown(cx, "ring-codex-arc-0-muted") && !shown(cx, "ring-codex-arc-0-level"), "muted at its deadline");
    assert_eq!(stand_in.usage_refreshes(), 0, "no ↻ asked for it");
    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary-muted"), "its card's 5-hour muted with it");
}

/// The app brought forward or its window focused asks the box for a read (`limits/attention`), no
/// more often than the box reads on its own.
#[gpui::test]
fn coming_forward_asks_the_box_for_a_read(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    stand_in.set_attention_route(true);
    let come_forward = |cx: &mut VisualTestContext| {
        cx.deactivate_window();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
    };
    cx.executor().advance_clock(kuvo::rings::ATTEND_EVERY);
    let before = stand_in.usage_attentions();
    come_forward(cx);
    assert_eq!(stand_in.usage_attentions(), before + 1, "asked as it came forward");
    come_forward(cx);
    assert_eq!(stand_in.usage_attentions(), before + 1, "not again so soon");
    cx.executor().advance_clock(kuvo::rings::ATTEND_EVERY);
    come_forward(cx);
    assert_eq!(stand_in.usage_attentions(), before + 2, "and again once the box would read again");
    assert_eq!(stand_in.usage_refreshes(), 0, "never a ↻");
}

/// An older computer has no `limits/attention` (404): nothing is said, and no ↻ is asked in its
/// place; the rings stay as they were.
#[gpui::test]
fn an_older_box_without_attention_is_left_alone(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsOneOld);
    cx.executor().advance_clock(kuvo::rings::ATTEND_EVERY);
    let before = stand_in.usage_attentions();
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(stand_in.usage_attentions(), before + 1, "asked, and answered 404");
    assert_eq!(stand_in.usage_refreshes(), 0, "never a ↻ in its place");
    assert!(shown(cx, "ring-codex-arc-0-level") && shown(cx, "ring-antigravity-Lab 12-arc-0-muted"), "the rings as they were");
}

/// A box that says nothing of old readings (before #5286): everything in its colour.
#[gpui::test]
fn without_the_box_word_nothing_is_muted(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    assert!(shown(cx, "ring-codex-arc-0-level") && !shown(cx, "ring-codex-arc-0-muted"));
    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary-toned") && shown(cx, "card-codex-line-secondary-toned"));
    assert!(!shown(cx, "card-codex-line-secondary-muted"));
}

/// An agent's many accounts: one whose readings are all old has its row muted, closed; the others
/// keep their colour. Opened, its windows are muted, and resting on it says when they're from.
#[gpui::test]
fn an_old_account_among_several_is_muted_and_the_rest_keep_their_colour(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsFew);
    rest_on(cx, "ring-0");
    assert!(!shown(cx, "ledger-antigravity-Studio-muted"));
    click(cx, "ledger-antigravity-Studio");
    assert!(shown(cx, "card-antigravity-Studio-line-gemini-5h-muted") && shown(cx, "card-antigravity-Studio-line-gemini-weekly-muted"));
}

#[gpui::test]
fn a_signed_out_account_offers_sign_in_which_opens_accounts(cx: &mut TestAppContext) {
    let (_stand_in, workspace, cx) = open(cx, UsageSample::CardsSaid);
    rest_on(cx, "ring-0");
    click(cx, "ledger-claude-$20");
    let button = bounds(cx, "card-claude-$20-action").expect("Sign In");
    assert!(button.top() >= bounds(cx, "ledger-rows").unwrap().bottom());
    assert!(shown(cx, "ledger-claude-$20-fullest-Signed out") && shown(cx, "ledger-claude-Max-fullest-62%"), "its row says so");
    assert!(!shown(cx, "card-claude-Max-action"), "only where the box offers it");
    // (Accounts is read on a thread of its own: waited for on the wall's clock.)
    cx.executor().allow_parking();
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _listens = cx.update(|_, cx| {
        let (rings, asked) = (workspace.read(cx).rings().clone(), asked.clone());
        cx.subscribe(&rings, move |_, at: &kuvo::rings::Accounts, _| asked.borrow_mut().push(at.clone()))
    });
    click(cx, "card-claude-$20-action");
    assert_eq!(*asked.borrow(), [kuvo::rings::Accounts { computer: String::new(), account: "account-agents-claude-code".into() }], "at that account");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !shown(cx, "row-account-claude-sam@example.com-plan") {
        assert!(std::time::Instant::now() < deadline, "Accounts opens");
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.run_until_parked();
    }
    click(cx, "leave-settings");
    leave_card(cx);
    rest_on(cx, "ring-0");
    assert!(!shown(cx, "card-claude-$20-action") && shown(cx, "ledger-claude-Max-selected"));
}

/// A row's tooltip and each window's reset are the box's words (`tip`, `resets`), the reset
/// written in this computer's time: within a day, how long until it.
#[gpui::test]
fn a_rows_tooltip_and_its_resets_are_the_boxs_words(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsSaid);
    rest_on(cx, "ring-0");
    let row = bounds(cx, "ledger-claude-Max").expect("Max's row");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "tooltip-This Mac · Weekly"), "the box's tooltip");
    click(cx, "ledger-claude-Max");
    assert!(shown(cx, "card-claude-Max-line-five_hour-words-resets in 2h 30m"), "how long until it resets, as the box says to write it");
}

/// #5305: a ↻ the box is still reading after it answered (Antigravity, opened just to read it,
/// takes longer than the answer waits) keeps turning, the card saying it's refreshing, until the
/// box says it's done; its numbers stay as they were meanwhile.
#[gpui::test]
fn a_refresh_keeps_turning_while_the_box_still_reads(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    stand_in.delay_usage_refresh();
    rest_on(cx, "ring-1");
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 1);
    assert!(shown(cx, "ring-card-refresh-turning"), "it says it's reading after the box answered");
    assert!(shown(cx, "ring-card-updated-Updated 2m ago"), "with its last reading and its time");
    stand_in.complete_usage_refresh(UsageSample::Cards);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "ring-card-refresh") && !shown(cx, "ring-card-refresh-turning"), "and stops once it's done");
}

/// #5067: a card's ↻, at its foot beside when its numbers were read (the box's words),
/// asks the box to read every account's limits again: once a click. The rings carry none.
#[gpui::test]
fn a_cards_refresh_asks_the_box_once_a_click_beside_when_it_was_read(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    assert!(!shown(cx, "ring-card-refresh"), "none on the rings themselves");
    rest_on(cx, "ring-1");
    assert!(shown(cx, "ring-card-refresh"), "Codex's card has its ↻");
    assert!(shown(cx, "ring-card-updated-Updated 2m ago"), "beside when it was read, as the box says");
    let (refresh, said) = (bounds(cx, "ring-card-refresh").unwrap(), bounds(cx, "ring-card-foot-current").unwrap());
    assert!(refresh.left() >= said.right() && (refresh.center().y - said.center().y).abs() < px(4.), "right after it");

    assert_eq!(stand_in.usage_refreshes(), 0);
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 1, "one click, one refresh");
    assert!(shown(cx, "ring-card"), "the card stays open");
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 2, "and again for the next");

    // An agent's many accounts share one card, and its one ↻.
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ring-card-refresh") && shown(cx, "ring-card-foot-current"));
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 3);
}

/// #5785, #6321: "Claude and GPT · 5-hour" and "· Weekly" were both cut to "Claude and GP…", and
/// a model's week wrapped. Every limit's name is whole, on one line, in a row of its own.
#[gpui::test]
fn every_limits_name_is_whole_on_one_line(cx: &mut TestAppContext) {
    for (sample, lines) in [
        (UsageSample::CardsRead, vec![("antigravity-line-gemini-5h", "Gemini · 5 hours"), ("antigravity-line-gemini-weekly", "Gemini · Week"), ("antigravity-line-3p-5h", "Claude and GPT · 5 hours"), ("antigravity-line-3p-weekly", "Claude and GPT · Week")]),
        (UsageSample::CardsFable, vec![("claude-Max-line-seven_day", "Week"), ("claude-Max-line-seven_day_fable", "Fable · Week")]),
    ] {
        let (_stand_in, _workspace, cx) = open(cx, sample);
        rest_on(cx, "ring-0");
        for (line, words) in lines {
            let name = bounds(cx, &format!("card-{line}-name")).unwrap_or_else(|| panic!("{line}"));
            let whole = cx.update(|_, cx| kuvo_ui::path::text_width(words, kuvo_ui::TypeSize::Small.size(), cx));
            assert!((name.size.width - whole).abs() < px(1.5), "{words} whole: {name:?}, needs {whole:?}");
            assert!(name.size.height < px(24.), "one line: {name:?}");
        }
    }
}

/// A limit that started over since it was read says so, and has no figure.
#[gpui::test]
fn a_limit_that_started_over_has_no_figure(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsFable);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "card-claude-Max-line-five_hour-words-reset since last read"));
    assert!(shown(cx, "card-claude-Max-line-five_hour-percent-none-–"), "never 0%");
    assert!(!shown(cx, "card-claude-Max-line-five_hour-pause"), "and nothing to set a pause against");
}

/// Presses a line's pin: the pointer comes to its line's end first, where it shows.
fn press_pin(cx: &mut VisualTestContext, plan: &str) {
    let slot = [format!("{plan}-pin-unpinned"), format!("{plan}-pin-pinned")].into_iter().find_map(|selector| bounds(cx, &selector)).unwrap_or_else(|| panic!("{plan}'s pin isn't there"));
    cx.simulate_mouse_move(slot.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    cx.simulate_click(slot.center(), Modifiers::default());
    cx.run_until_parked();
}

fn pins_asked(stand_in: &StandIn) -> Vec<serde_json::Value> {
    stand_in.seen_at("PUT", "kuvo/agents/api/kuvo/limits/ring-pin").into_iter().map(|seen| seen.body.unwrap_or_default()).collect()
}

/// The user (#5916): showing a plan on the ring is apart from picking one to read. Each line's pin,
/// at its end, puts its plan on the ring; the card stays as it was (what's selected, its height,
/// its place) and the pinned line keeps its pin in sight. Pressing it again lets the box choose.
#[gpui::test]
fn a_plans_pin_puts_it_on_the_ring_and_pressing_it_again_lets_the_box_choose(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    assert!(shown(cx, "ring-claude-Max-arc-0-level"), "the box's choice: Max, with room left");
    rest_on(cx, "ring-0");
    let card = bounds(cx, "ring-card").unwrap();
    assert!(shown(cx, "ledger-claude-$20-pin-unpinned") && shown(cx, "ledger-claude-Max-pin-unpinned"), "nothing pinned");

    press_pin(cx, "ledger-claude-$20");
    assert_eq!(pins_asked(&stand_in), vec![serde_json::json!({ "agent": "claude", "row": "claude#twenty", "based": "pins-0" })]);
    assert!(shown(cx, "ring-claude-$20-arc-0-used-up") && !shown(cx, "ring-claude-Max-arc-0-level"), "the ring shows $20, used up");
    assert!(shown(cx, "ledger-claude-$20-pin-pinned") && shown(cx, "ledger-claude-Max-pin-unpinned"));
    assert!(shown(cx, "ledger-claude-Max-selected") && shown(cx, "card-claude-Max-line-five_hour"), "what's selected stays");
    let now = bounds(cx, "ring-card").expect("the card stays open");
    assert_eq!((now.top(), now.bottom()), (card.top(), card.bottom()), "same height, same place");

    press_pin(cx, "ledger-claude-$20");
    assert_eq!(pins_asked(&stand_in)[1], serde_json::json!({ "agent": "claude", "row": null, "based": "pins-1" }), "unpinned, as of the pin read");
    assert!(stand_in.ring_pins().is_empty());
    assert!(shown(cx, "ring-claude-Max-arc-0-level") && shown(cx, "ledger-claude-$20-pin-unpinned"), "the box chooses again");
    assert!(shown(cx, "ledger-claude-Max-selected"));
    let now = bounds(cx, "ring-card").unwrap();
    assert_eq!((now.top(), now.bottom()), (card.top(), card.bottom()));
}

#[gpui::test]
fn pin_an_unread_plan_beside_the_only_reading(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, UsageSample::CardsUnread);
    rest_on(cx, "ring-0");
    let before = bounds(cx, "ring-card").unwrap();
    press_pin(cx, "ledger-claude-devbox");
    assert_eq!(stand_in.ring_pins().get("claude").map(String::as_str), Some("claude#devbox"));
    assert!(shown(cx, "ring-claude-devbox-arc-0-muted"));
    assert_eq!(bounds(cx, "ring-card").unwrap(), before);
}

/// A plan whose week is used up, pinned: the ring shows it, in the box's tone and with nothing left;
/// the box's own choice is a plan with room.
#[gpui::test]
fn a_used_up_week_pinned_to_the_ring_is_shown_on_it(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsPlans);
    assert!(shown(cx, "ring-claude-serhat-mbp-arc-0-level"), "the box's choice: the plan with room");
    rest_on(cx, "ring-0");
    // (devbox, signed in but not read yet, can be pinned too.)
    assert!(shown(cx, "ledger-claude-devbox-pin-unpinned"));
    press_pin(cx, "ledger-claude-mini-local");
    assert_eq!(stand_in.ring_pins().get("claude").map(String::as_str), Some("claude#mini-local"));
    assert!(shown(cx, "ring-claude-mini-local-arc-0-used-up"));
    assert!(shown(cx, "ledger-claude-mini-local-pin-pinned") && shown(cx, "ledger-claude-serhat-mbp-selected"));
}

/// A pin the main computer hasn't taken yet (202) turns in its place until the limits have it; the
/// card doesn't move. Other choices pause while it waits.
#[gpui::test]
fn a_pin_waiting_for_the_main_computer_turns_until_its_taken(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    stand_in.hold_ring_pins();
    rest_on(cx, "ring-0");
    let card = bounds(cx, "ring-card").unwrap();
    press_pin(cx, "ledger-claude-$20");
    assert!(shown(cx, "ledger-claude-$20-pin-pending"), "it turns");
    assert!(shown(cx, "ring-claude-Max-arc-0-level"), "the ring as the box still has it");
    let now = bounds(cx, "ring-card").unwrap();
    assert_eq!((now.top(), now.bottom()), (card.top(), card.bottom()));

    stand_in.take_ring_pin();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "ledger-claude-$20-pin-pinned") && shown(cx, "ring-claude-$20-arc-0-used-up"), "taken");

    // (The next never comes: the card explains the wait.)
    stand_in.hold_ring_pins();
    press_pin(cx, "ledger-claude-$20");
    assert!(shown(cx, "ledger-claude-$20-pin-pending"));
    cx.executor().advance_clock(kuvo::rings::PIN_WAIT);
    cx.run_until_parked();
    assert!(shown(cx, "ledger-claude-$20-pin-pending") && !shown(cx, "ledger-claude-Max-pin-unpinned"));
}

/// Pins changed elsewhere since the card read them (409): nothing's pinned over them; the card
/// reads them again, and the next press is as of the new ones.
#[gpui::test]
fn a_pin_over_pins_changed_elsewhere_reads_them_again(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    stand_in.change_ring_pins_elsewhere();
    let reads = stand_in.seen_at("GET", "kuvo/agents/api/kuvo/limits").len();
    press_pin(cx, "ledger-claude-$20");
    assert!(stand_in.ring_pins().is_empty(), "nothing pinned");
    assert!(stand_in.seen_at("GET", "kuvo/agents/api/kuvo/limits").len() > reads, "read again");
    assert!(shown(cx, "ledger-claude-$20-pin-unpinned") && shown(cx, "pin-notice-Changed elsewhere. Try again."));
    press_pin(cx, "ledger-claude-$20");
    assert_eq!(pins_asked(&stand_in)[1]["based"], "pins-1");
    assert!(shown(cx, "ring-claude-$20-arc-0-used-up"));
}

fn pin_stands(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PinStands> {
    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    rings.read_with(cx, |rings, _| rings.pin_stands().cloned())
}

/// The pointer leaves the ring and its card, which closes.
fn leave_card(cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(gpui::point(px(900.), px(100.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();
    assert!(!shown(cx, "ring-card"), "closed");
}

fn read_limits(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

/// A pin the main computer hasn't answered is never known to have failed: past its turning (30 s)
/// and with its card closed it's still waiting, until its receipt says it was taken.
#[gpui::test]
fn a_waiting_pin_is_followed_past_its_turning_and_its_card_until_its_taken(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    assert_eq!(pin_stands(&workspace, cx), None, "none asked for");
    stand_in.hold_ring_pins();
    rest_on(cx, "ring-0");
    press_pin(cx, "ledger-claude-$20");
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Waiting));

    cx.executor().advance_clock(kuvo::rings::PIN_WAIT);
    cx.run_until_parked();
    assert!(shown(cx, "ledger-claude-$20-pin-pending") && shown(cx, "pin-notice-Waiting for main computer"));
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Waiting), "still not known");
    leave_card(cx);
    rest_on(cx, "ring-0");
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Waiting));

    assert!(shown(cx, "pin-notice-Waiting for main computer"));
    stand_in.take_ring_pin();
    read_limits(&workspace, cx);
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Accepted));
    assert!(shown(cx, "ring-claude-$20-arc-0-used-up") && shown(cx, "ledger-claude-$20-pin-pinned"));
    assert!(!shown(cx, "ring-card-pin-said"));
    let receipts = stand_in.seen_at("GET", "kuvo/data/edits/op_ring_pin_1").len();
    read_limits(&workspace, cx);
    assert_eq!(stand_in.seen_at("GET", "kuvo/data/edits/op_ring_pin_1").len(), receipts, "known: not read again");
}

/// The limits' events don't say a pin was refused, since no pin changed: its receipt does, read as
/// its card opens again.
#[gpui::test]
fn a_waiting_pin_refused_later_is_known_as_its_card_opens_again(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    stand_in.hold_ring_pins();
    rest_on(cx, "ring-0");
    press_pin(cx, "ledger-claude-$20");
    cx.executor().advance_clock(kuvo::rings::PIN_WAIT);
    cx.run_until_parked();
    leave_card(cx);

    stand_in.refuse_ring_pin("The main computer changed.");
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Waiting), "not read yet");
    rest_on(cx, "ring-0");
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Refused(Some("The main computer changed.".into()))));
    assert!(stand_in.ring_pins().is_empty());
    assert!(shown(cx, "ledger-claude-$20-pin-unpinned") && shown(cx, "ring-card-pin-said"));
}

/// A pin whose answer, or whose receipt, was lost is neither taken nor refused, until the limits
/// show it.
#[gpui::test]
fn a_pin_whose_answer_was_lost_isnt_known_until_the_limits_show_it(cx: &mut TestAppContext) {
    for lost in ["answer", "receipt"] {
        let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
        stand_in.hold_ring_pins();
        rest_on(cx, "ring-0");
        if lost == "answer" {
            stand_in.lose_ring_pin_answer();
            press_pin(cx, "ledger-claude-$20");
        } else {
            press_pin(cx, "ledger-claude-$20");
            stand_in.forget_ring_pin_receipts();
            read_limits(&workspace, cx);
        }
        assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Unknown), "{lost}");
        assert!(shown(cx, "pin-notice-Couldn't confirm the change"));
        cx.executor().advance_clock(kuvo::rings::PIN_WAIT);
        cx.run_until_parked();
        assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Unknown), "{lost}: time doesn't tell");

        stand_in.take_ring_pin();
        read_limits(&workspace, cx);
        assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Accepted), "{lost}: the limits show it");
    }
}

/// A pin answered at once is known at once, taken or refused.
#[gpui::test]
fn a_pin_answered_at_once_is_known_at_once(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    stand_in.change_ring_pins_elsewhere();
    press_pin(cx, "ledger-claude-$20");
    assert!(matches!(pin_stands(&workspace, cx), Some(PinStands::Refused(Some(_)))), "the pins changed first");
    press_pin(cx, "ledger-claude-$20");
    assert_eq!(pin_stands(&workspace, cx), Some(PinStands::Accepted));
}

/// The ring draws the box's arc (`meter`), one for the window that limits the plan, in its tone
/// while the box says it's current (`freshUntil`); after that it's muted, never drawn as known.
#[gpui::test]
fn the_rings_arc_is_the_boxs_meter_and_muted_once_its_old(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    stand_in.set_meters_fresh_until(NOW + 60_000.);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "ring-claude-Max-arc-0-level") && !shown(cx, "ring-claude-Max-arc-1"), "one arc, in its tone");
    assert!(shown(cx, "ring-codex-arc-0-level"));

    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.set_now(NOW + 61_000., cx));
    rings.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(shown(cx, "ring-claude-Max-arc-0-muted") && !shown(cx, "ring-claude-Max-arc-0-level"), "muted once it's old");
    assert!(shown(cx, "ring-codex-arc-0-muted"));
}

/// A window's reset is the box's words as they are, whatever this app would write; once the box
/// said they've changed, it counts on from the moment by the same rule until it's read again.
#[gpui::test]
fn a_reset_is_the_boxs_words_until_they_change(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::CardsSaid);
    stand_in.set_usage_words("2h 31m", NOW + 60_000.);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    rest_on(cx, "ring-0");
    click(cx, "ledger-claude-Max");
    assert!(shown(cx, "card-claude-Max-line-five_hour-words-resets in 2h 31m"), "the box's words");
    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.set_now(NOW + 60_000., cx));
    rings.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(shown(cx, "card-claude-Max-line-five_hour-words-resets in 2h 29m"), "never left at words known to be old");
}

mod live {
    use super::*;
    use gpui::{AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Window, div};
    use kuvo::rings::Rings;
    use std::time::{Duration, Instant};

    struct Host {
        rings: Entity<Rings>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.rings.clone())
        }
    }

    /// The limits are read again when the first of the cards' words changes, as the box says, and
    /// only while a card is open to show them.
    #[gpui::test]
    fn an_open_card_is_read_again_when_its_words_change(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.set_usage_sample(UsageSample::CardsSaid);
        stand_in.set_usage_words("2h 31m", NOW + 20_000.);
        let client = BoxClient::new(stand_in.clone());
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            rings: cx.new(|cx| {
                let mut rings = Rings::new(client, true, cx);
                rings.set_now(NOW);
                rings
            }),
        });
        let rings = host.read_with(cx, |host, _| host.rings.clone());
        cx.simulate_resize(size(px(1200.), px(900.)));
        let reads = || stand_in.seen_at("GET", "kuvo/agents/api/kuvo/limits").len();
        // As it starts, and again as the box's changes are first followed.
        let deadline = Instant::now() + Duration::from_secs(5);
        while reads() < 2 {
            assert!(Instant::now() < deadline, "the limits are read and followed");
            cx.run_until_parked();
            std::thread::yield_now();
        }
        cx.run_until_parked();
        let pass = |cx: &mut VisualTestContext, seconds: u64| {
            cx.executor().advance_clock(Duration::from_secs(seconds));
            cx.run_until_parked();
        };
        pass(cx, 30);
        assert_eq!(reads(), 2, "no card open, nothing to read for");

        rings.update(cx, |rings, cx| rings.show_card(0, cx));
        cx.run_until_parked();
        pass(cx, 19);
        assert_eq!(reads(), 2, "nothing has changed yet");
        stand_in.set_usage_words("2h 29m", NOW + 3_600_000.);
        pass(cx, 1);
        assert_eq!(reads(), 3, "read again as they change");
        assert!(shown(cx, "ring-card"));
        pass(cx, 60);
        assert_eq!(reads(), 3, "not again before the next change");
    }
}

/// One age for the card, at its foot; a limit read before the rest says its own.
#[gpui::test]
fn a_limit_read_before_the_rest_says_its_own_age(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsMixed);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ring-card-updated-Updated just now"));
    let words = |cx: &mut VisualTestContext, window: &str, words: &str| shown(cx, &format!("card-antigravity-line-{window}-words-{words}"));
    for (window, said) in [
        ("gemini-5h", "resets in 3h 54m, read 40m ago"),
        ("gemini-weekly", "resets in 3d 4h, read 52m ago"),
        ("3p-5h", "resets in 3h 18m, read 40m ago"),
    ] {
        assert!(words(cx, window, said), "{window}: {said}");
        assert!(shown(cx, &format!("card-antigravity-line-{window}-muted")), "{window}: in grey");
    }
    assert!(words(cx, "3p-weekly", "resets in 6d 19h") && shown(cx, "card-antigravity-line-3p-weekly-toned"), "the current one needs no age");
    for _ in 0..30 {
        cx.executor().advance_clock(std::time::Duration::from_secs(60));
        cx.run_until_parked();
    }
    assert!(words(cx, "gemini-5h", "resets in 3h 24m, read 1h ago"), "it goes on counting");
    assert!(shown(cx, "ring-card-updated-Updated 30m ago") && shown(cx, "ring-card-foot-old"), "the newest is old by now too");
    assert!(shown(cx, "card-antigravity-line-3p-weekly-muted"));
}

#[gpui::test]
fn waking_offline_never_dates_all_four_limits_from_the_last_refresh(cx: &mut TestAppContext) {
    let (_stand_in, workspace, cx) = open(cx, UsageSample::CardsRead);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ring-card-updated-Updated just now") && shown(cx, "ring-card-foot-current"));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.rings().update(cx, |rings, cx| {
            rings.set_now(NOW + 40. * 60_000.);
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(shown(cx, "ring-card-updated-Updated 40m ago") && shown(cx, "ring-card-foot-old"));
    assert!(shown(cx, "card-antigravity-line-3p-weekly-muted") && shown(cx, "card-antigravity-line-gemini-weekly-muted"));
}

#[gpui::test]
fn the_foot_keeps_the_pointed_ring_until_the_pointer_leaves(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    stand_in.set_first_ring("codex");
    read_limits(&workspace, cx);
    assert!(shown(cx, "ledger-claude-Max-selected"));
    let claude_before_codex = |cx: &mut VisualTestContext| {
        bounds(cx, "ring-claude-Max-arc-0").unwrap().left() < bounds(cx, "ring-codex-arc-0").unwrap().left()
    };
    assert!(claude_before_codex(cx));
    let at = bounds(cx, "column-queue").unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    settle(cx);
    assert!(claude_before_codex(cx));
    cx.simulate_mouse_move(gpui::point(px(600.), px(400.)), None, Modifiers::default());
    settle(cx);
    assert!(!claude_before_codex(cx));
}

#[gpui::test]
fn pinned_usage_saves_the_selected_account_once_per_drag(cx: &mut TestAppContext) {
    let (stand, _, cx) = open(cx, UsageSample::Cards);
    let route = "kuvo/agents/api/kuvo/usage/settings";
    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary-pause") && shown(cx, "usage-insights"), "the same card on hover");
    click(cx, "ring-1");
    settle(cx);
    assert!(shown(cx, "usage-insights") && shown(cx, "card-codex-line-secondary-pause"));
    assert!(!shown(cx, "ledger-codex"), "one account: no line to pick it");
    click(cx, "ring-card-refresh");
    assert_eq!(stand.usage_refreshes(), 1);
    let bar = bounds(cx, "card-codex-line-primary-pause").unwrap();
    let drag = |cx: &mut VisualTestContext, to: f32, writes| {
        let x = gpui::point(bar.left() + bar.size.width * to, bar.center().y);
        cx.simulate_mouse_down(bar.center(), gpui::MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_move(x, gpui::MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(stand.seen_at("PUT", route).len(), writes);
        cx.simulate_mouse_up(x, gpui::MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert!(shown(cx, "card-codex-line-primary-pause"));
        let sent = stand.seen_at("PUT", route);
        assert_eq!(sent.len(), writes + 1);
        sent.last().unwrap().body.clone().unwrap()["accountCap"].clone()
    };
    let first = drag(cx, 0.641, 0);
    assert_eq!(first["minutes"], 300);
    assert_eq!(first["account"], "codex#pro");
    assert_eq!(first["percent"], 65);
    let off = drag(cx, 1.1, 1);
    assert_eq!(off["percent"], 0);
    assert_ne!(first["based"], off["based"]);
    cx.simulate_click(gpui::point(px(1100.), px(170.)), Modifiers::default());
    cx.run_until_parked();
    assert!(!shown(cx, "usage-insights"));
}

#[gpui::test]
fn pinned_usage_edits_the_week_of_the_account_selected_in_the_card(cx: &mut TestAppContext) {
    let (stand, _, cx) = open(cx, UsageSample::Cards);
    click(cx, "ring-0");
    settle(cx);
    click(cx, "ledger-claude-$20");
    let bar = bounds(cx, "card-claude-$20-line-seven_day-pause").unwrap();
    cx.simulate_click(gpui::point(bar.left() + bar.size.width * 0.86, bar.center().y), Modifiers::default());
    cx.run_until_parked();
    let writes = stand.seen_at("PUT", "kuvo/agents/api/kuvo/usage/settings");
    assert_eq!(writes.len(), 1);
    let cap = &writes[0].body.as_ref().unwrap()["accountCap"];
    assert_eq!(cap["account"], "claude#twenty");
    assert_eq!(cap["minutes"], 10080);
    assert_eq!(cap["percent"], 85);
    assert!(shown(cx, "ledger-claude-$20-selected"));
}

/// #6231: the card a ring shows on hover is the card a click keeps open, by its elements and place.
#[gpui::test]
fn hovering_and_clicking_a_ring_show_the_same_card(cx: &mut TestAppContext) {
    for (ring, ids) in [
        ("ring-1", vec![
            "ring-card-title", "ring-card-refresh", "ring-card-updated-Updated 2m ago",
            "card-codex-line-primary", "card-codex-line-primary-percent-calm",
            "card-codex-line-secondary", "card-codex-line-secondary-percent-calm",
            "card-codex-line-primary-pause", "card-codex-line-secondary-pause", "usage-insights",
        ]),
        ("ring-0", vec![
            "ring-card-title", "ring-card-refresh", "ring-card-updated-Updated 2m ago",
            "ledger-rows", "ledger-claude-Max-selected", "ledger-details-claude-Max",
            "card-claude-Max-line-five_hour", "card-claude-Max-line-five_hour-percent-calm",
            "card-claude-Max-line-seven_day", "card-claude-Max-line-five_hour-pause", "card-claude-Max-line-seven_day-pause", "usage-insights",
        ]),
    ] {
        let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
        rest_on(cx, ring);
        let card = bounds(cx, "ring-card").unwrap();
        for id in &ids {
            assert!(shown(cx, id), "{ring} on hover shows {id}");
        }
        click(cx, ring);
        settle(cx);
        for id in &ids {
            assert!(shown(cx, id), "{ring} clicked shows {id}");
        }
        assert_eq!(bounds(cx, "ring-card").unwrap(), card, "{ring}: the same card, in the same place");
    }
}

/// #6231: every percentage is the share used, never what's left: 30% used shows 30.
#[gpui::test]
fn a_limits_percentage_is_the_share_used(cx: &mut TestAppContext) {
    let (_stand_in, workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-2");
    // (Lab 27's 5-hour and week are both 30% used: 70% left.)
    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    rings.update(cx, |rings, cx| rings.select_account("antigravity#lab-27".into(), cx));
    cx.run_until_parked();
    assert!(shown(cx, "card-antigravity-Lab 27-line-gemini-5h-percent-calm-30%"), "30% used shows 30, not 70");
    assert!(shown(cx, "card-antigravity-Lab 27-line-gemini-weekly-percent-calm-30%"));
    assert!(!shown(cx, "card-antigravity-Lab 27-line-gemini-5h-percent-calm-70%"), "never what's left");
    assert!(!shown(cx, "card-antigravity-Lab 27-line-gemini-weekly-percent-calm-70%"));
}

/// With the pointer on a limit's bar its row says the pause, in place of the reset, and what
/// dragging does where none is set. Nothing moves: not the row, not the card.
#[gpui::test]
fn a_limits_row_says_its_pause_under_the_pointer_and_nothing_moves(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-1");
    let card = bounds(cx, "ring-card").unwrap();
    let five = bounds(cx, "card-codex-line-primary").unwrap();
    assert!(shown(cx, "card-codex-line-primary-words-resets in 3h 12m"));
    assert!(shown(cx, "card-codex-line-primary-pause-mark"), "a pause that's set is a mark at rest");
    assert!(!shown(cx, "card-codex-line-secondary-pause-mark"), "one that isn't is nothing at rest");
    for (window, words) in [("primary", "pauses at 80%"), ("secondary", "drag to set a pause")] {
        let bar = bounds(cx, &format!("card-codex-line-{window}-pause")).unwrap().center();
        cx.simulate_mouse_move(bar, None, Modifiers::default());
        cx.run_until_parked();
        assert!(shown(cx, &format!("card-codex-line-{window}-words-{words}")), "{window}: {words}");
        assert_eq!((bounds(cx, "ring-card").unwrap(), bounds(cx, "card-codex-line-primary").unwrap()), (card, five), "{window}: nothing moves");
    }
    assert!(shown(cx, "card-codex-line-primary-words-resets in 3h 12m"), "the pointer gone from it, its reset again");
}

/// A limit's row and what it says: its window, name, words, and its share used and how that's
/// drawn; and whether it takes the pause handle.
type Row = (&'static str, &'static str, &'static str, &'static str, bool);

/// #6550: every state of a card, each in the same rows of the same height: a name, its words, the
/// share used. What isn't known is a dash, never 0%.
#[gpui::test]
fn every_state_of_a_card_is_the_same_rows(cx: &mut TestAppContext) {
    const FOUR: &str = "resets in 4d 5h";
    let cases: [(&'static str, &[Row], &str, &str); 12] = [
        ("claude-reset", &[("five_hour", "5 hours", "resets in 2h 3m", "calm-51%", true), ("seven_day", "Week", FOUR, "calm-41%", true), ("seven_day_fable", "Fable · Week", FOUR, "calm-0%", false)], "current", "Updated 1m ago"),
        ("codex-pause", &[("secondary", "Week", "resets in 5d 1h", "calm-68%", true)], "current", "Updated 3m ago"),
        ("antigravity-old", &[("gemini-5h", "Gemini · 5 hours", "resets in 3h 6m", "muted-0%", false), ("gemini-weekly", "Gemini · Week", "resets in 6d 22h", "muted-0%", false), ("3p-weekly", "Claude and GPT · Week", "reset since last read", "none-–", false)], "old", "Updated 1h ago, when it last ran"),
        ("go-one", &[("rolling", "5 hours", "not started", "calm-0%", true), ("weekly", "Week", "resets in 6d 3h", "calm-1%", true), ("monthly", "Month", "resets in 12d 18h", "calm-53%", false)], "current", "Updated 1m ago"),
        ("cursor-credits", &[("cycle", "Month", "resets in 2d 11h", "calm-34%", false), ("credits", "Credits", "$12.40 of $20", "calm-62%", false)], "current", "Updated 12m ago"),
        ("near", &[("five_hour", "5 hours", "resets in 48m", "warning-93%", true)], "current", "Updated 1m ago"),
        ("used-up", &[("five_hour", "5 hours", "resets in 1h 12m", "danger-100%", true)], "current", "Updated 1m ago"),
        ("paused", &[("five_hour", "5 hours", "paused, resets in 2h 3m", "paused-80%", true), ("seven_day", "Week", FOUR, "calm-41%", true)], "current", "Updated 1m ago"),
        ("never-read", &[("five_hour", "5 hours", "not read yet", "none-–", false), ("seven_day", "Week", "not read yet", "none-–", false)], "current", "Read when a session first runs"),
        ("failed", &[("five_hour", "5 hours", "resets in 1h 3m", "muted-51%", true), ("seven_day", "Week", "resets in 4d 4h", "muted-41%", true)], "failed", "Couldn’t read, last updated 1h ago"),
        ("signed-out", &[("five_hour", "5 hours", "resets in 1h 3m", "muted-51%", true)], "old", "Updated 1h ago"),
        ("one-older", &[("five_hour", "5 hours", "resets in 2h 3m", "calm-51%", true), ("seven_day_fable", "Fable · Week", "resets in 4d 5h, read 40m ago", "muted-8%", false)], "current", "Updated 1m ago"),
    ];
    let mut height = None;
    for (case, rows, how, foot) in cases {
        let (_stand_in, workspace, cx) = open(cx, UsageSample::Case(case));
        open_card(&workspace, cx, 0, 900., TextSize::Default);
        settle(cx);
        let agent = ["claude", "codex", "antigravity", "opencode", "cursor"].into_iter().find(|agent| shown(cx, &format!("card-{agent}-line-{}", rows[0].0))).unwrap_or_else(|| panic!("{case}: its card"));
        let card = bounds(cx, "ring-card").unwrap();
        for (window, name, words, percent, pause) in rows {
            let row = format!("card-{agent}-line-{window}");
            let at = bounds(cx, &row).unwrap_or_else(|| panic!("{case}: {name}"));
            assert_eq!(at.size.height, *height.get_or_insert(at.size.height), "{case}: {name} is as tall as every limit");
            assert!(at.size.width > card.size.width * 0.9, "{case}: {name} is as wide as the card");
            let wide = cx.update(|_, cx| kuvo_ui::path::text_width(name, kuvo_ui::TypeSize::Small.size(), cx));
            assert!((bounds(cx, &format!("{row}-name")).unwrap().size.width - wide).abs() < px(1.5), "{case}: its name is {name}");
            assert!(shown(cx, &format!("{row}-words-{words}")), "{case}: {name} says {words}");
            assert!(shown(cx, &format!("{row}-percent-{percent}")), "{case}: {name} is {percent}");
            assert_eq!(shown(cx, &format!("{row}-pause")), *pause, "{case}: {name}, its pause handle only where a pause applies");
        }
        assert!(shown(cx, &format!("ring-card-foot-{how}")) && shown(cx, &format!("ring-card-updated-{foot}")), "{case}: its foot, {how}: {foot}");
        assert_eq!(shown(cx, &format!("card-{agent}-action")), case == "signed-out", "{case}: Sign In only where it's signed out");
    }
}

/// An older computer sends a limit's title, its reset and its age apart, a sentence for a card
/// that has no limits, and nothing of pauses: the same rows and foot, in this app's words.
#[gpui::test]
fn an_older_computers_cards_have_the_same_rows(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, UsageSample::CardsPlans);
    stand_in.set_before_rows();
    read_limits(&workspace, cx);
    rest_on(cx, "ring-1");
    for (window, name, words) in [("primary", "5 hours", "resets in 3h 12m"), ("secondary", "Week", "resets in 1d 16h")] {
        let row = format!("card-codex-line-{window}");
        let wide = cx.update(|_, cx| kuvo_ui::path::text_width(name, kuvo_ui::TypeSize::Small.size(), cx));
        assert!((bounds(cx, &format!("{row}-name")).unwrap().size.width - wide).abs() < px(1.5), "{name}");
        assert!(shown(cx, &format!("{row}-words-{words}")), "{name}: {words}");
        assert!(shown(cx, &format!("{row}-pause")), "{name}: it takes a pause, as it did");
    }
    assert!(shown(cx, "card-codex-line-primary-pause-mark"), "the pause Settings has for every plan");
    assert!(shown(cx, "ring-card-updated-Updated 2m ago"));
    rest_on(cx, "ring-0");
    click(cx, "ledger-claude-devbox");
    assert!(shown(cx, "card-claude-devbox-note"), "its sentence, where it has no limits");
    // Antigravity's old limits, whose computer still says why in a sentence.
    let (stand_in, workspace, cx) = open(cx, UsageSample::CardsAsOf);
    stand_in.set_before_rows();
    read_limits(&workspace, cx);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "card-antigravity-line-gemini-5h-muted") && !shown(cx, "card-antigravity-line-gemini-5h-pause"));
    assert!(shown(cx, "ring-card-updated-Updated 3h ago") && shown(cx, "ring-card-foot-old") && shown(cx, "card-antigravity-note"));
}

/// "tapping a circle pins the card but tapping it again wont unpin, it should have" (#6321): a
/// second click on the ring whose card is pinned unpins it and closes the card; a click on another
/// ring moves the pin there.
#[gpui::test]
fn clicking_a_pinned_ring_again_unpins_and_closes_its_card(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    let away = |cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(gpui::point(px(900.), px(800.)), None, Modifiers::default());
        cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
        cx.run_until_parked();
    };
    rest_on(cx, "ring-1");
    click(cx, "ring-1");
    away(cx);
    assert!(shown(cx, "card-codex-line-primary"), "pinned, it stays with the pointer gone");

    rest_on(cx, "ring-1");
    click(cx, "ring-1");
    assert!(!shown(cx, "ring-card"), "a second click unpins and closes it");
    away(cx);
    assert!(!shown(cx, "ring-card"), "and it stays closed");

    rest_on(cx, "ring-1");
    click(cx, "ring-1");
    click(cx, "ring-0");
    away(cx);
    assert!(shown(cx, "ledger-claude-Max") && !shown(cx, "card-codex-line-primary"), "another ring's click moves the pin to its card");
}

/// "If I start dragging the slider without pinning the popover popover dismisses" (#6321): a
/// card shown on hover pins itself as a drag on its slider starts, so the pointer leaving it,
/// during the drag and after, never closes it; a click on its ring then unpins and closes it.
#[gpui::test]
fn a_drag_on_a_hovered_cards_slider_pins_the_card(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    let away = gpui::point(px(900.), px(800.));
    rest_on(cx, "ring-1");
    let bar = bounds(cx, "card-codex-line-primary-pause").expect("Codex's 5-hour slider, on hover");
    cx.simulate_mouse_down(bar.center(), gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_move(away, gpui::MouseButton::Left, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();
    assert!(shown(cx, "card-codex-line-primary-pause"), "open while the drag goes on off the card");
    cx.simulate_mouse_up(away, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(away, None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE * 3);
    cx.run_until_parked();
    assert!(shown(cx, "card-codex-line-primary"), "and pinned once it ends, with the pointer gone");
    rest_on(cx, "ring-1");
    click(cx, "ring-1");
    assert!(!shown(cx, "ring-card"), "pinned: a click on its ring unpins and closes it");
}

/// Waits `ms`, a frame at a time, with the pointer where it is.
fn wait(cx: &mut VisualTestContext, ms: u64) {
    for _ in 0..ms / 20 {
        cx.executor().advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

fn point_at(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
}

/// A press as a hand does it: the pointer moves by a pixel while the button is down, for longer than
/// a card takes to close once left.
fn press_slowly(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    let nudged = at + gpui::point(px(1.), px(1.));
    point_at(cx, at);
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(nudged, gpui::MouseButton::Left, Modifiers::default());
    wait(cx, 400);
    cx.simulate_mouse_up(nudged, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn both(cx: &mut VisualTestContext) -> bool {
    shown(cx, "ring-card") && shown(cx, "more-rings-popover")
}

/// Goes to "+N", then to the first ring in its tray, and rests there until its card opens.
fn open_from_tray(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    let more = bounds(cx, "more-rings").expect("+N").center();
    point_at(cx, more);
    wait(cx, 200);
    let ring = bounds(cx, "ring-4").expect("the tray's first ring");
    point_at(cx, ring.center());
    wait(cx, 700);
    assert!(both(cx), "its card, over the tray");
    ring
}

/// A press in the card of a ring behind "+N" closed it and the tray, with the pointer still in the
/// card, and did nothing.
#[gpui::test]
fn a_press_in_a_card_opened_from_the_tray_keeps_both_and_is_a_click(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsEveryKind);
    open_from_tray(cx);
    let refresh = bounds(cx, "ring-card-refresh").expect("its ↻").center();
    press_slowly(cx, refresh);
    assert!(both(cx), "both stay through the press");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/limits/refresh").len(), 1, "and it's a click");
}

/// The same for a ring in the row: the press on another account picks it.
#[gpui::test]
fn a_press_on_an_account_in_a_rings_card_keeps_it_open_and_picks_the_account(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    let other = bounds(cx, "ledger-claude-$20-unselected").expect("the other account").center();
    press_slowly(cx, other);
    assert!(shown(cx, "ring-card"), "it stays through the press");
    assert!(shown(cx, "ledger-claude-$20-selected"), "and it's a click");
}

/// A press on a ring in the tray, however long it's held, pins its card.
#[gpui::test]
fn a_press_on_a_ring_in_the_tray_pins_its_card(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsEveryKind);
    let ring = open_from_tray(cx);
    let at = ring.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(at + gpui::point(px(1.), px(1.)), gpui::MouseButton::Left, Modifiers::default());
    wait(cx, 400);
    assert!(both(cx), "both stay through the press");
    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
    point_at(cx, gpui::point(px(900.), px(300.)));
    wait(cx, 400);
    assert!(both(cx), "pinned");
}

/// The tray and the card stay while the pointer is in either, moving or still, and both go once it
/// has left them.
#[gpui::test]
fn the_tray_and_its_card_stay_until_the_pointer_leaves_both(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsEveryKind);
    let ring = open_from_tray(cx);
    let card = card_frame(cx).unwrap();
    // In the card: over a limit, its name, its foot, its edge; then still for a long while.
    for (x, y) in [(80., 60.), (20., 12.), (60., f32::from(card.size.height) - 12.), (330., 90.), (80., 61.)] {
        point_at(cx, card.origin + gpui::point(px(x), px(y)));
        wait(cx, 400);
        assert!(both(cx), "in the card at {x}, {y}");
    }
    wait(cx, 3000);
    assert!(both(cx), "still in the card");
    // Back to the ring, then the tray's own edge: the card goes, the tray stays.
    point_at(cx, ring.center());
    wait(cx, 400);
    assert!(both(cx), "back on the ring");
    let tray = bounds(cx, "more-rings-popover").unwrap();
    point_at(cx, gpui::point(tray.center().x, tray.bottom() + px(3.)));
    wait(cx, 400);
    assert!(!shown(cx, "ring-card") && shown(cx, "more-rings-popover"), "on the tray's edge");
    // The ring again, then off both.
    point_at(cx, ring.center());
    wait(cx, 700);
    assert!(both(cx), "its card again");
    point_at(cx, gpui::point(px(900.), px(300.)));
    wait(cx, 400);
    assert!(!shown(cx, "ring-card") && !shown(cx, "more-rings-popover"), "both go");
}

/// Straight from "+N" onto the tray, beside its rings: it stays.
#[gpui::test]
fn the_tray_stays_while_the_pointer_is_beside_its_rings(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsEveryKind);
    let more = bounds(cx, "more-rings").expect("+N").center();
    point_at(cx, more);
    wait(cx, 200);
    let tray = bounds(cx, "more-rings-popover").expect("the tray");
    point_at(cx, gpui::point(tray.center().x, tray.bottom() + px(3.)));
    wait(cx, 400);
    assert!(shown(cx, "more-rings-popover"), "on its edge");
    point_at(cx, gpui::point(px(900.), px(300.)));
    wait(cx, 400);
    assert!(!shown(cx, "more-rings-popover"), "left");
}
