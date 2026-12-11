//! The rail's rings and their cards as the box words them (#952, PROTOCOL.md "Cards and the
//! rail"): each card shows only its own account, a dot marks one on pace to run out or used up,
//! "Use a reset" shows only where the box offers one and asks first in place, in the card's footer, and an agent's many accounts are one ring whose card has a strip of them. The box is the
//! stand-in, answering as the box does; the pointer and clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::areas::UsageSample;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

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
    cx.executor().advance_clock(kuvo::rail::CARD_DELAY);
    cx.run_until_parked();
    for _ in 0..12 {
        cx.executor().advance_clock(std::time::Duration::from_micros(16_667));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    assert!(shown(cx, "ring-card"), "{ring}'s card opens");
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn each_rings_card_shows_only_its_own_account_and_no_ring_carries_a_dot(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    // Claude's two accounts (Max on pace to run out, $20 used up), Codex lasting, and
    // Antigravity's many: their arcs say so, with no dot on any ring.
    assert!(shown(cx, "ring-0") && shown(cx, "ring-1") && shown(cx, "ring-2") && !shown(cx, "ring-3"));
    assert!(!shown(cx, "ring-0-dot") && !shown(cx, "ring-1-dot") && !shown(cx, "ring-2-dot"));

    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-primary") && shown(cx, "card-codex-line-secondary"));
    assert!(!shown(cx, "card-claude-Max-line-five_hour"), "nothing of Claude on Codex's card");
    // 5-hour first, then Weekly.
    assert!(bounds(cx, "card-codex-line-primary").unwrap().top() < bounds(cx, "card-codex-line-secondary").unwrap().top());
}

/// The user, looking at the rail (#5076): "why is the claude accounts listed seperately? shouldnt it
/// be grouped together like agy". Two accounts are one ring, its card the Ledger (#5283): a row
/// each, named by its own name, all closed ("there could be 5 accounts and all could be in use at
/// the same time": no "in use", no check); a click opens one in place with its windows under it,
/// again closes it.
#[gpui::test]
fn several_accounts_start_closed_and_a_row_opens_in_place(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    assert!(shown(cx, "ring-0-count"), "its count beside it, as Antigravity's many");
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-$20-closed") && shown(cx, "ledger-claude-Max-closed"), "both closed");
    assert!(!shown(cx, "card-claude-$20-line-five_hour") && !shown(cx, "card-claude-Max-line-five_hour"), "no windows until one is opened");
    assert!(!shown(cx, "ring-card-aside"), "nothing beside the name");
    let max_row = bounds(cx, "ledger-claude-Max").unwrap();
    assert_eq!(max_row.size.height, px(32.), "one line");
    assert!(!shown(cx, "ring-card-resets"), "Claude has no reset to use");

    click(cx, "ledger-claude-Max");
    assert!(shown(cx, "ledger-claude-Max-open") && shown(cx, "ledger-claude-$20-closed"), "Max alone opens");
    let five = bounds(cx, "card-claude-Max-line-five_hour").expect("its 5-hour");
    let week = bounds(cx, "card-claude-Max-line-seven_day").expect("its week");
    let max_row = bounds(cx, "ledger-claude-Max").unwrap();
    assert!(max_row.bottom() <= five.top() && five.bottom() <= week.top(), "under its row, in place");
    assert!(!shown(cx, "card-claude-$20-line-five_hour"));

    click(cx, "ledger-claude-Max");
    assert!(shown(cx, "ledger-claude-Max-closed") && !shown(cx, "card-claude-Max-line-five_hour"), "again closes it");
}

/// #5502: opening a second account's details must not move the card away from the pointer (it
/// grew upward, to fit, and the pointer, now outside it, closed it): one edge of the card stays
/// where it was, the rows scroll in the room it has, and both accounts' details are open at once.
#[gpui::test]
fn opening_both_accounts_never_moves_the_card_off_the_pointer(cx: &mut TestAppContext) {
    for height in [900., 560.] {
        let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
        cx.simulate_resize(size(px(1200.), px(height)));
        cx.run_until_parked();
        rest_on(cx, "ring-0");
        let mut last = bounds(cx, "ring-card").unwrap();
        for row in ["ledger-claude-$20", "ledger-claude-Max"] {
            let at = bounds(cx, row).unwrap_or_else(|| panic!("{row} at {height}")).center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            let card = bounds(cx, "ring-card").unwrap_or_else(|| panic!("the card closed after {row} at {height}"));
            assert!(card.contains(&at), "the pointer is still over the card at {height}: {card:?} / {at:?}");
            assert!(card.top() == last.top() || card.bottom() == last.bottom(), "one edge stays where it was at {height}: {last:?} -> {card:?}");
            assert!(card.top() >= px(0.) && card.bottom() <= px(height), "inside the window at {height}: {card:?}");
            last = card;
        }
        assert!(shown(cx, "ledger-claude-$20-open") && shown(cx, "ledger-claude-Max-open"), "both open together at {height}");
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

/// Opened rows don't outlive the card: once it closes (the pointer gone), resting on the ring again
/// shows its accounts closed, as at first.
#[gpui::test]
fn a_card_shown_again_starts_with_its_accounts_closed(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    click(cx, "ledger-claude-Max");
    assert!(shown(cx, "ledger-claude-Max-open"));
    cx.simulate_mouse_move(gpui::point(px(900.), px(100.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rail::CARD_GRACE * 3);
    cx.run_until_parked();
    assert!(!shown(cx, "ring-card"), "closed");
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-Max-closed") && !shown(cx, "card-claude-Max-line-five_hour"));
}

/// An account with nothing to count yet: its row says why, in the box's words, where its numbers
/// would be; each counted window says when it resets.
#[gpui::test]
fn an_account_with_nothing_counted_says_why_in_its_row(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-2");
    let row = bounds(cx, "ledger-antigravity-Lab 08").expect("Lab 08's row");
    let note = bounds(cx, "ledger-antigravity-Lab 08-note").expect("why there's nothing");
    assert!(row.contains(&note.center()) && note.left() > row.center().x - px(60.), "in its numbers' place");
    assert!(!shown(cx, "ledger-antigravity-Lab 08-percent-calm"));
    assert!(shown(cx, "ledger-antigravity-Lab 07-when"), "a counted one says when it resets");
}

/// One account's card starts open: its windows, one line each, nothing to click first.
#[gpui::test]
fn a_single_account_starts_open(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-1");
    assert!(!shown(cx, "ledger-codex-closed") && !shown(cx, "ledger-codex-open"), "no account row of its one");
    for window in ["primary", "secondary"] {
        let line = bounds(cx, &format!("card-codex-line-{window}")).unwrap();
        assert_eq!(line.size.height, px(32.), "{window}: one line");
        assert!(shown(cx, &format!("card-codex-line-{window}-percent-calm")));
    }
    assert!(!shown(cx, "ledger-foot"), "nothing needs you, nothing at the foot");
}

/// A row that needs attention shows it in its own colour, closed, and the foot names it, with the
/// box's estimate, by its account's name: $20 used up, Max on pace to run out.
#[gpui::test]
fn an_account_that_needs_you_is_coloured_and_named_at_the_foot(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-$20-percent-danger"), "used up, in its colour");
    assert!(shown(cx, "ledger-claude-Max-percent-warning"), "running out, in its colour");
    let foot = bounds(cx, "ledger-foot").expect("the foot");
    for named in ["ledger-foot-claude-$20-five_hour", "ledger-foot-claude-Max-five_hour"] {
        let line = bounds(cx, named).unwrap_or_else(|| panic!("{named}"));
        assert!(foot.contains(&line.center()), "{named} at the foot");
    }
    assert!(foot.top() >= bounds(cx, "ledger-claude-Max").unwrap().bottom(), "under the rows");
    // (Estimates go on the foot only: the rows say what's left and when it resets.)
    click(cx, "ledger-claude-Max");
    assert!(shown(cx, "card-claude-Max-line-five_hour-percent-warning"));
    assert_eq!(bounds(cx, "card-claude-Max-line-five_hour").unwrap().size.height, px(32.));
}

/// The user's card (#977): "Use a reset" asked in a popover half over the card, and pressing its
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

    click(cx, "ring-card-use-reset");
    let card = bounds(cx, "ring-card").unwrap();
    let confirm = bounds(cx, "ring-card-confirm").expect("it asks first");
    assert!(card.contains(&confirm.origin) && card.contains(&confirm.bottom_right()), "in place, inside the card: {card:?} / {confirm:?}");
    assert!(!shown(cx, "ring-card-use-reset"), "the question takes the footer's row");
    assert!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/limits/reset").is_empty(), "nothing used before it's confirmed");

    // The pointer goes to the button and rests there: the card stays.
    let button = bounds(cx, "ring-card-confirm-use").expect("its button").center();
    cx.simulate_mouse_move(button, None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rail::CARD_GRACE * 3);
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
    // Antigravity's four, then Codex with no reset (Claude, with nothing read yet, has no ring).
    assert!(shown(cx, "ring-1") && !shown(cx, "ring-2"));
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
    // All closed, the one in use too.
    assert!(shown(cx, "ledger-antigravity-Lab 07-closed") && shown(cx, "ledger-antigravity-Lab 12-closed"));
    assert!(!shown(cx, "card-antigravity-Lab 12-line-gemini-5h"));
    click(cx, "ledger-antigravity-Lab 07");
    assert!(shown(cx, "card-antigravity-Lab 07-line-gemini-5h"), "the emptiest, Lab 07, opened");
    assert!(!shown(cx, "card-antigravity-Lab 12-line-gemini-5h"));
}

#[gpui::test]
fn a_card_whose_numbers_arent_current_keeps_them_and_says_as_of_when(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "card-antigravity-line-gemini-5h") && shown(cx, "card-antigravity-line-gemini-weekly"), "its last numbers, never an empty card");
    assert!(shown(cx, "ring-card-aside"), "when they're from, a bare time at its head");
    assert!(shown(cx, "card-antigravity-note"), "and why they're old, under them");
}

/// Codex "as of 11:11" looked bright green at 19:22 (#5298). Readings the box says are all old
/// (`card.stale`) draw their ring and bars muted, with when they're from at the card's head; one old
/// line on a current card is muted alone; where the box says nothing, each is drawn in its colour.
#[gpui::test]
fn old_readings_are_drawn_muted_and_current_ones_in_their_colour(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    // Antigravity's readings are all old: its ring muted, never in a level's colour.
    assert!(shown(cx, "ring-antigravity-arc-0-muted") && shown(cx, "ring-antigravity-arc-1-muted"));
    assert!(!shown(cx, "ring-antigravity-arc-0-level"));
    // Codex is current but for its week: its 5-hour in its level, its week muted, as the box says
    // of each ring.
    assert!(shown(cx, "ring-codex-arc-0-level") && shown(cx, "ring-codex-arc-1-muted"));
    assert!(!shown(cx, "ring-codex-arc-0-muted"));

    rest_on(cx, "ring-0");
    assert!(shown(cx, "card-antigravity-line-gemini-5h-muted") && shown(cx, "card-antigravity-line-gemini-weekly-muted"));
    assert!(shown(cx, "card-antigravity-line-gemini-5h-percent-muted") && !shown(cx, "card-antigravity-line-gemini-5h-percent-calm"), "its % muted too");
    assert!(shown(cx, "ring-card-aside"), "when they're from, at its head");
    cx.simulate_mouse_move(gpui::point(px(900.), px(800.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rail::CARD_GRACE * 3);
    cx.run_until_parked();

    rest_on(cx, "ring-1");
    assert!(shown(cx, "card-codex-line-secondary-muted"), "its old week, muted");
    assert!(shown(cx, "card-codex-line-primary-toned") && !shown(cx, "card-codex-line-primary-muted"), "its current 5-hour in its colour");
    assert!(!shown(cx, "ring-card-aside"), "no as-of at the head of a current card");
}

/// "these circles keep going gray and it drives me crazy" (#5803): each ring is drawn from what the
/// box says of it (`state`), not from its card as a whole: Codex's current 5-hour keeps its colour
/// beside its old week, and Antigravity's old rings are muted beside them.
#[gpui::test]
fn each_ring_is_drawn_from_its_own_state(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    assert!(shown(cx, "ring-codex-arc-0-level"), "Codex's 5-hour is current: in its colour");
    assert!(shown(cx, "ring-codex-arc-1-muted") && !shown(cx, "ring-codex-arc-1-level"), "its week is old: muted, though its card isn't all old");
    assert!(shown(cx, "ring-antigravity-arc-0-muted") && shown(cx, "ring-antigravity-arc-1-muted"));
}

/// A ring the box said is current until a moment greys at that moment, with no word from the box
/// since (a box that's away, or late): never a colour for a number that may be wrong by then.
#[gpui::test]
fn a_ring_greys_at_its_own_deadline_with_no_new_data(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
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
    cx.executor().advance_clock(kuvo::rail::ATTEND_EVERY);
    let before = stand_in.usage_attentions();
    come_forward(cx);
    assert_eq!(stand_in.usage_attentions(), before + 1, "asked as it came forward");
    come_forward(cx);
    assert_eq!(stand_in.usage_attentions(), before + 1, "not again so soon");
    cx.executor().advance_clock(kuvo::rail::ATTEND_EVERY);
    come_forward(cx);
    assert_eq!(stand_in.usage_attentions(), before + 2, "and again once the box would read again");
    assert_eq!(stand_in.usage_refreshes(), 0, "never a ↻");
}

/// An older computer has no `limits/attention` (404): nothing is said, and no ↻ is asked in its
/// place; the rings stay as they were.
#[gpui::test]
fn an_older_box_without_attention_is_left_alone(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::CardsAsOf);
    cx.executor().advance_clock(kuvo::rail::ATTEND_EVERY);
    let before = stand_in.usage_attentions();
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(stand_in.usage_attentions(), before + 1, "asked, and answered 404");
    assert_eq!(stand_in.usage_refreshes(), 0, "never a ↻ in its place");
    assert!(shown(cx, "ring-codex-arc-0-level") && shown(cx, "ring-antigravity-arc-0-muted"), "the rings as they were");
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
    assert!(shown(cx, "ledger-antigravity-Studio-muted") && shown(cx, "ledger-antigravity-Studio-percent-muted"));
    for name in ["Lab 07", "Lab 12", "Personal"] {
        assert!(shown(cx, &format!("ledger-antigravity-{name}-toned")) && !shown(cx, &format!("ledger-antigravity-{name}-muted")), "{name}");
    }
    click(cx, "ledger-antigravity-Studio");
    assert!(shown(cx, "card-antigravity-Studio-line-gemini-5h-muted") && shown(cx, "card-antigravity-Studio-line-gemini-weekly-muted"));
}

/// What a closed row shows, and what the foot names, are the box's (`strip[].line`, `insights`),
/// not this app's guess: Max, running out on its 5-hour, shows the week the box names, calm, and
/// the foot names only what the box does.
#[gpui::test]
fn a_closed_row_and_the_foot_say_what_the_box_says(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsSaid);
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-Max-percent-calm") && !shown(cx, "ledger-claude-Max-percent-warning"), "the window the box names");
    assert!(shown(cx, "ledger-foot-claude-$20-five_hour"));
    assert!(!shown(cx, "ledger-foot-claude-Max-five_hour"), "nothing the box didn't name");
}

/// An account whose sign-in has expired offers the box's Sign In in its row's numbers' place, and
/// nothing to open (no chevron, as drawn); pressing it opens Accounts and leaves the row as it was.
#[gpui::test]
fn a_signed_out_account_offers_sign_in_which_opens_accounts(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsSaid);
    rest_on(cx, "ring-0");
    let row = bounds(cx, "ledger-claude-$20").expect("$20's row");
    let button = bounds(cx, "card-claude-$20-action").expect("Sign In");
    assert!(row.contains(&button.center()) && button.left() > row.center().x, "in its numbers' place");
    assert!(!shown(cx, "ledger-claude-$20-percent-danger"));
    assert!(!shown(cx, "card-claude-Max-action"), "only where the box offers it");
    click(cx, "card-claude-$20-action");
    assert!(shown(cx, "account-claude-code"), "Accounts opens");
    // (The row wasn't opened by the press: shown again, it's as it was.)
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ledger-claude-$20-closed") && !shown(cx, "card-claude-$20-line-five_hour"));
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
    assert!(shown(cx, "card-claude-Max-line-five_hour-when-2h 30m"), "how long until it resets, as the box says to write it");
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

/// #5067: a card's ↻, at its head's right beside when its numbers were read (the box's words),
/// asks the box to read every account's limits again: once a click. The rings carry none.
#[gpui::test]
fn a_cards_refresh_asks_the_box_once_a_click_beside_when_it_was_read(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = open(cx, UsageSample::Cards);
    assert!(!shown(cx, "ring-card-refresh"), "none on the rings themselves");
    rest_on(cx, "ring-1");
    assert!(shown(cx, "ring-card-refresh"), "Codex's card has its ↻");
    assert!(shown(cx, "ring-card-updated-Updated 2m ago"), "beside when it was read, as the box says");
    let (refresh, title) = (bounds(cx, "ring-card-refresh").unwrap(), bounds(cx, "ring-card-title").unwrap());
    assert!(refresh.left() > title.right() && (refresh.center().y - title.center().y).abs() < px(4.), "at the head's right");

    assert_eq!(stand_in.usage_refreshes(), 0);
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 1, "one click, one refresh");
    assert!(shown(cx, "ring-card"), "the card stays open");
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 2, "and again for the next");

    // An agent's many accounts share one card, and its one ↻.
    rest_on(cx, "ring-0");
    assert!(shown(cx, "ring-card-refresh") && shown(cx, "ring-card-updated"));
    click(cx, "ring-card-refresh");
    assert_eq!(stand_in.usage_refreshes(), 3);
}

/// #5785: "Claude and GPT · 5-hour" and "· Weekly" were both cut to "Claude and GP…". Where the box
/// puts windows under a heading of their group, the card draws it once, each window by its span.
#[gpui::test]
fn windows_of_a_group_go_under_its_heading(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx) = open(cx, UsageSample::CardsRead);
    rest_on(cx, "ring-0");
    for (heading, under) in [("gemini-5h", ["gemini-5h", "gemini-weekly"]), ("3p-5h", ["3p-5h", "3p-weekly"])] {
        let heading = bounds(cx, &format!("card-antigravity-group-{heading}")).expect("its group's heading");
        for window in under {
            let row = bounds(cx, &format!("card-antigravity-line-{window}")).expect("its window");
            assert!(row.top() >= heading.bottom(), "{window} under its heading");
        }
    }
    assert!(!shown(cx, "card-antigravity-group-gemini-weekly"), "one heading for a group");
}
