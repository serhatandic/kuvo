//! A bot's or session's own caps on its Activity card ("Pause At", #5768), as someone types them
//! against the stand-in box: any whole percentage, "65%" as typed, read and refused by the box in
//! its words; empty follows Settings, whose value the placeholder says; Follow Settings clears
//! both; a bot's are kept by its bot id; a box without caps shows none. Beside each, how much is
//! used only while that's known, with a mark at the cap in force and whose it is if it's stricter.

use gpui::{AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::settings::Caps;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::work_bars::WorkBars;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme, text_field::TextFieldEvent};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx, stand_in, false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    (workspace, cx)
}

/// `live`: following its box, as the app does.
fn open_window(cx: &mut TestAppContext, stand_in: StandIn, live: bool) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, live, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1200.)));
    workspace.update_in(cx, |workspace, _, cx| workspace.set_now(NOW, cx));
    cx.run_until_parked();
    (workspace, cx)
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

/// What `window`'s field holds and says when empty, as the card has it.
fn field(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, window: &str) -> (String, String) {
    workspace.update_in(cx, |workspace, _, cx| {
        let bars = workspace.activity().expect("its Activity").read(cx).bars().expect("its Activity");
        let bars = bars.read(cx);
        let field = bars.caps().field(window).expect("a field for the window").read(cx);
        (field.text().to_owned(), field.placeholder_text().to_owned())
    })
}

/// The card's Activity as it stands.
fn bars(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<WorkBars> {
    workspace.update_in(cx, |workspace, _, cx| workspace.activity().expect("its Activity").read(cx).bars().expect("its Activity"))
}

/// The box says something changed: the card reads its caps again, as it does while it's followed.
fn read_again(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    bars(workspace, cx).update(cx, |bars, cx| kuvo::plan_caps::read(bars, cx));
    cx.run_until_parked();
}

/// A conversation with its Activity card open.
fn open_signup<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    (workspace, cx)
}

/// Lets a live window and what it follows go on until `selector` shows.
fn until_shown(cx: &mut VisualTestContext, selector: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if shown(cx, selector) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{selector} never showed");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Where the weekly meter's mark stands, as a share of the meter.
fn weekly_mark(cx: &mut VisualTestContext) -> f32 {
    let meter = bounds(cx, "activity-cap-meter-weekly").expect("the week's meter");
    let mark = bounds(cx, "activity-cap-meter-weekly-tick").expect("the mark where it pauses");
    f32::from(mark.origin.x - meter.origin.x) / f32::from(meter.size.width)
}

/// Clears `window`'s field and types `text` into it, then Return.
fn type_cap(cx: &mut VisualTestContext, window: &str, text: &str) {
    click(cx, &format!("activity-cap-field-{window}"));
    cx.simulate_keystrokes("cmd-a backspace");
    if !text.is_empty() {
        cx.simulate_input(text);
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn a_sessions_own_cap_is_typed_as_any_percentage_and_follows_settings_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((None, Some(80)))));
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-caps"), "Pause At shows from a box with caps");
    click(cx, "activity-customize");
    click(cx, "activity-switch-pause-at");
    click(cx, "activity-customize-back");
    assert!(!shown(cx, "activity-caps"));
    assert_eq!(stand_in.activity_card().get("pause-at"), Some(&false));
    click(cx, "activity-customize");
    click(cx, "activity-switch-pause-at");
    click(cx, "activity-switch-context");
    click(cx, "activity-customize-back");
    assert!(shown(cx, "activity-cap-field-weekly"));
    // Empty: it follows Settings, which the placeholder says.
    assert_eq!(field(&workspace, cx, "session"), (String::new(), "Off".into()));
    assert_eq!(field(&workspace, cx, "weekly"), (String::new(), "80%".into()));
    assert!(!shown(cx, "activity-caps-follow"), "nothing of its own to follow Settings from");

    // "65%" as typed: the box reads it as 65, its own.
    type_cap(cx, "weekly", "65%");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(65)));
    assert_eq!(field(&workspace, cx, "weekly").0, "65");
    assert!(shown(cx, "activity-caps-follow") && !shown(cx, "activity-caps-refused"));

    // Not a cap: the box's words, what was typed kept, nothing changed.
    type_cap(cx, "weekly", "6.5");
    assert!(shown(cx, "activity-caps-refused"), "the box's refusal is said");
    assert_eq!(field(&workspace, cx, "weekly").0, "6.5", "what was typed is kept to correct");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(65)));

    // 100 and 0 (off) are caps; off for the 5 hours too.
    type_cap(cx, "weekly", "100");
    type_cap(cx, "session", "0");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (Some(0), Some(100)));
    assert_eq!(field(&workspace, cx, "session").0, "Off");
    assert!(!shown(cx, "activity-caps-refused"), "a change that takes clears the refusal");

    // Follow Settings: both follow again.
    click(cx, "activity-caps-follow");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, None));
    assert_eq!(field(&workspace, cx, "weekly"), (String::new(), "80%".into()));
    assert!(!shown(cx, "activity-caps-follow"));
}

#[gpui::test]
fn a_bots_caps_are_kept_by_its_bot_and_read_only_when_an_older_computer_refuses_edits(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((Some(90), None))));
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_area(kuvo::area::Area::Bots, window, cx);
        workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
        if workspace.activity().is_none() {
            workspace.toggle_activity(cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(field(&workspace, cx, "session").1, "90%");
    type_cap(cx, "weekly", "65");
    let caps = stand_in.caps().unwrap();
    assert_eq!((caps.own("bot_mira"), caps.own("ses_mira")), ((None, Some(65)), (None, None)), "a bot's own, kept by its bot");
    // (The meters beside them are her session's plan, so the box is told which that is.)
    for method in ["GET", "PUT"] {
        let seen = stand_in.seen_at(method, "kuvo/agents/api/kuvo/usage/settings");
        assert!(!seen.is_empty() && seen.iter().filter(|seen| seen.path.contains("conversation=")).all(|seen| seen.path.ends_with("conversation=bot_mira&session=ses_mira")), "{method}");
    }

    // An older computer may still return a read-only card.
    let mut caps = stand_in.caps().unwrap();
    caps.why_not = Some("read-only".into());
    stand_in.set_caps(Some(caps));
    read_again(&workspace, cx);
    assert!(!shown(cx, "activity-caps-follow"), "nothing to follow Settings from here");
    for window in ["session", "weekly"] {
        assert!(shown(cx, &format!("activity-cap-share-{window}")) && !shown(cx, &format!("activity-cap-field-{window}")), "{window}: its share, not a field that does nothing");
        assert!(shown(cx, &format!("activity-cap-meter-{window}")), "{window}: how much is used still shows");
    }
}

/// The mark stands at the cap in force, moves as one is typed or is set elsewhere, and a
/// stricter one than the field's says whose it is only while it applies.
#[gpui::test]
fn the_mark_stands_at_the_cap_in_force_and_a_stricter_one_is_said_while_it_applies(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((None, Some(80)))));
    let (workspace, cx) = open_signup(cx, &stand_in);
    assert!((weekly_mark(cx) - 0.80).abs() < 0.02, "Settings' 80%");
    assert!(shown(cx, "activity-cap-meter-session") && !shown(cx, "activity-cap-meter-session-tick"), "off: how much is used, and no mark");
    type_cap(cx, "weekly", "65");
    assert!((weekly_mark(cx) - 0.65).abs() < 0.02, "its own 65%");

    // The account's 60% is stricter: the mark is there, its words say so, and the 65 stays typed.
    let mut caps = stand_in.caps().unwrap();
    caps.account = Some(60);
    stand_in.set_caps(Some(caps));
    read_again(&workspace, cx);
    assert!((weekly_mark(cx) - 0.60).abs() < 0.02, "the cap in force, not the one typed");
    assert!(shown(cx, "activity-cap-stricter-weekly") && !shown(cx, "activity-cap-stricter-session"));
    assert_eq!(field(&workspace, cx, "weekly").0, "65");
    // Not stricter than 50%, its own again.
    type_cap(cx, "weekly", "50");
    assert!(!shown(cx, "activity-cap-stricter-weekly"));
    assert!((weekly_mark(cx) - 0.50).abs() < 0.02);
}

/// No current reading is never an empty meter, caps that can't be read never keep an old one,
/// and both come back with the next reading.
#[gpui::test]
fn a_reading_that_is_missing_is_said_and_comes_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut caps = Caps::new((None, Some(80)));
    caps.used.1 = None;
    stand_in.set_caps(Some(caps.clone()));
    let (workspace, cx) = open_signup(cx, &stand_in);
    assert!(shown(cx, "activity-cap-unread-weekly") && !shown(cx, "activity-cap-meter-weekly"));
    assert!(shown(cx, "activity-cap-meter-session"), "the 5 hours were read");
    type_cap(cx, "weekly", "65");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(65)), "a cap is set with or without a reading");

    let mut caps = stand_in.caps().unwrap();
    caps.used.1 = Some(0.64);
    caps.account = Some(60);
    stand_in.set_caps(Some(caps.clone()));
    read_again(&workspace, cx);
    assert!(shown(cx, "activity-cap-meter-weekly") && !shown(cx, "activity-cap-unread-weekly"), "the new reading is drawn");

    // The box can't say now: why, and nothing read before stands for now.
    caps.fails = Some("Your settings can’t be read.".into());
    stand_in.set_caps(Some(caps.clone()));
    read_again(&workspace, cx);
    assert!(shown(cx, "activity-caps-unread"));
    for window in ["session", "weekly"] {
        assert!(shown(cx, &format!("activity-cap-unread-{window}")) && !shown(cx, &format!("activity-cap-meter-{window}")), "{window}");
    }
    assert!(!shown(cx, "activity-cap-stricter-weekly"), "nor does the cap that was in force");
    caps.fails = None;
    stand_in.set_caps(Some(caps));
    read_again(&workspace, cx);
    assert!(!shown(cx, "activity-caps-unread") && shown(cx, "activity-cap-meter-weekly") && shown(cx, "activity-cap-stricter-weekly"));
}

/// The card is read again whenever usage moves, so words being typed stay through it; and a cap
/// changed elsewhere meanwhile is never written over unseen.
#[gpui::test]
fn what_is_being_typed_outlasts_a_new_reading_and_a_change_elsewhere(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((None, Some(80)))));
    let (workspace, cx) = open_signup(cx, &stand_in);
    click(cx, "activity-cap-field-weekly");
    cx.simulate_input("6");
    read_again(&workspace, cx);
    assert_eq!(field(&workspace, cx, "weekly").0, "6", "a reading leaves the words alone");
    cx.simulate_input("5");

    // Set to 70 on another computer before Return: refused as changed, the words kept.
    let mut caps = stand_in.caps().unwrap();
    caps.conversations.insert("ses_signup".into(), (None, Some(70)));
    caps.version += 1;
    stand_in.set_caps(Some(caps));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "activity-caps-refused"));
    assert_eq!(field(&workspace, cx, "weekly").0, "65");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(70)));
    assert!((weekly_mark(cx) - 0.70).abs() < 0.02, "what's in force now is shown");
    // Return again, now that it's been seen: it takes.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(65)));
    assert!(!shown(cx, "activity-caps-refused"));
}

/// An open card in the app reads its caps again as its box says they changed: a stricter one from
/// another computer, usage that can't be read now, and its next reading. What's typed and not sent
/// yet stays through all of it, and is taken as the card stands then.
#[gpui::test]
fn an_open_card_follows_a_change_elsewhere_and_keeps_what_is_typed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((None, Some(80)))));
    let (workspace, cx) = open_window(cx, stand_in.clone(), true);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_signup", window, cx));
    until_shown(cx, "conversation-activity-button");
    click(cx, "conversation-activity-button");
    until_shown(cx, "activity-cap-field-weekly");
    assert!((weekly_mark(cx) - 0.80).abs() < 0.02 && !shown(cx, "activity-cap-stricter-weekly"));
    click(cx, "activity-cap-field-weekly");
    cx.simulate_input("5");

    let mut caps = stand_in.caps().unwrap();
    caps.account = Some(60);
    caps.version += 1;
    stand_in.change_caps_elsewhere(caps.clone());
    until_shown(cx, "activity-cap-stricter-weekly");
    assert!((weekly_mark(cx) - 0.60).abs() < 0.02, "the cap in force now");
    assert_eq!(field(&workspace, cx, "weekly").0, "5");

    let used = caps.used.1.take();
    stand_in.change_caps_elsewhere(caps.clone());
    until_shown(cx, "activity-cap-unread-weekly");
    assert!(!shown(cx, "activity-cap-meter-weekly") && shown(cx, "activity-cap-stricter-weekly"), "the cap is known, how much is used isn't");
    caps.used.1 = used;
    stand_in.change_caps_elsewhere(caps);
    until_shown(cx, "activity-cap-meter-weekly");
    assert_eq!(field(&workspace, cx, "weekly").0, "5");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, None), "nothing sent by itself");

    // Going on typing, then Return: 55, the strictest now, from the caps as they are.
    cx.simulate_input("5");
    cx.simulate_keystrokes("enter");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while shown(cx, "activity-cap-stricter-weekly") {
        assert!(std::time::Instant::now() < deadline, "55 was never taken");
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.run_until_parked();
    }
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(55)));
    assert!((weekly_mark(cx) - 0.55).abs() < 0.02 && !shown(cx, "activity-caps-refused"));
    assert_eq!(field(&workspace, cx, "weekly").0, "55");
}

/// The app follows its box off the main thread: leaving a field by Return and then clicking
/// Follow Settings sends one change after the other, each from the version the one before made.
#[gpui::test]
fn changes_made_before_the_first_is_answered_go_one_after_another(cx: &mut TestAppContext) {
    // Live WorkBars also receives background updates from the box line thread.
    cx.executor().allow_parking();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((None, Some(80)))));
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let client = BoxClient::new(stand_in.clone());
    let bars = cx.update(|cx| cx.new(|cx| WorkBars::new(client.clone(), client, "ses_signup".into(), true, cx)));
    // (Two readings asked for at once are one read, then one more.)
    bars.update(cx, |bars, cx| (0..3).for_each(|_| kuvo::plan_caps::read(bars, cx)));
    cx.run_until_parked();
    let route = "kuvo/agents/api/kuvo/usage/settings";
    assert_eq!(stand_in.seen_at("GET", route).len(), 2);

    let typed = |window: &str, text: &str, cx: &mut TestAppContext| {
        let field = bars.read_with(cx, |bars, _| bars.caps().field(window).unwrap().clone());
        field.update(cx, |field, cx| {
            field.set_text(text, cx);
            cx.emit(TextFieldEvent::Submit(text.into()));
            cx.emit(TextFieldEvent::Submit(text.into()));
        });
    };
    typed("weekly", "65%", cx);
    typed("session", "90", cx);
    cx.run_until_parked();
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (Some(90), Some(65)));
    assert_eq!(stand_in.seen_at("PUT", route).len(), 2, "each once, neither refused as stale");
    let text = |window: &str, cx: &mut TestAppContext| bars.read_with(cx, |bars, cx| bars.caps().field(window).unwrap().read(cx).text().to_owned());
    assert_eq!((text("session", cx), text("weekly", cx)), ("90".to_owned(), "65".to_owned()));

    // The session turns out to be a bot's: its own caps, nothing of the session's kept.
    bars.update(cx, |bars, cx| {
        bars.set_bot(Some("bot_mira".into()), cx);
        assert!(bars.caps().caps().is_none() && bars.caps().field("weekly").is_none());
        kuvo::plan_caps::read(bars, cx);
    });
    cx.run_until_parked();
    assert_eq!(bars.read_with(cx, |bars, _| bars.caps().caps().unwrap().id.clone()), "bot_mira");
    assert_eq!(text("weekly", cx), "");
}

#[gpui::test]
fn a_box_without_caps_shows_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "conversation-activity-popover"));
    assert!(!shown(cx, "activity-caps"), "no Pause At where its box doesn't hold turns at caps");
    assert!(stand_in.seen_at("GET", "kuvo/agents/api/kuvo/usage/settings").is_empty(), "not even asked");
}

/// COMPAT(2027-03-12): a box from before caps were typed offers lists to pick from, which no field here could change.
/// Goes when no box that old is supported.
#[gpui::test]
fn a_box_from_before_caps_were_typed_shows_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut caps = Caps::new((None, Some(80)));
    caps.older = true;
    stand_in.set_caps(Some(caps));
    let (_workspace, cx) = open_signup(cx, &stand_in);
    assert!(!stand_in.seen_at("GET", "kuvo/agents/api/kuvo/usage/settings").is_empty(), "it was asked");
    assert!(shown(cx, "conversation-activity-popover") && !shown(cx, "activity-caps"));
}
