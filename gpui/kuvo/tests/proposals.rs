//! What an agent proposes, on its card over the composer: read, changed where it's read, added or
//! put away, and what stays when that can't be done; then the record the conversation keeps, and
//! the way back from "not now". Against the stand-in box; clicks and keys go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::ask_card::AskCard;
use kuvo::panel::job::Stands;
use kuvo::stand_in::proposals::{JobLine, Proposal, ask};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const CHAT: &str = "ses_dark";

struct Desk<'a> {
    stand_in: StandIn,
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

/// The window with the chat open in which its agent proposed `which`.
fn desk<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn, height: f32) -> Desk<'a> {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(height)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    let mut desk = Desk { stand_in: stand_in.clone(), workspace, cx };
    desk.read();
    desk
}

fn proposed(cx: &mut TestAppContext, which: Proposal) -> Desk<'_> {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.proposing(CHAT, which, NOW);
    desk(cx, &stand_in, 820.)
}

impl Desk<'_> {
    /// The conversation and what it waits for, as they are now.
    fn read(&mut self) {
        self.workspace.update_in(self.cx, |workspace, window, cx| workspace.open_read_at_once(CHAT, window, cx));
        self.cx.run_until_parked();
    }

    fn card(&mut self) -> Entity<AskCard> {
        self.workspace.read_with(self.cx, |workspace, cx| workspace.conversation().unwrap().read(cx).asks().clone())
    }

    fn at(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        self.cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
    }

    fn shows(&mut self, selector: &str) -> bool {
        self.at(selector).is_some()
    }

    fn click(&mut self, selector: &str) {
        let at = self.at(selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
        self.cx.simulate_click(at.center(), Modifiers::default());
        self.cx.run_until_parked();
    }

    fn write(&mut self, key: &str, words: &str) {
        self.click(&format!("proposal-{key}"));
        self.cx.simulate_keystrokes("secondary-a");
        self.cx.simulate_input(words);
        self.cx.run_until_parked();
    }

    fn text(&mut self, key: &str) -> String {
        let card = self.card();
        card.read_with(self.cx, |card, cx| card.proposed_field(key).unwrap().read(cx).text().to_owned())
    }

    fn sent(&self) -> Vec<Value> {
        self.stand_in.seen_at("POST", &format!("kuvo/sessions/{CHAT}/asks/prp_release")).into_iter().map(|seen| seen.body.unwrap()).collect()
    }
}

/// Read, changed in place, added: only what was changed goes, and the conversation keeps the card
/// with what came of it. The composer never waits for it.
#[gpui::test]
fn a_proposed_skill_is_added_as_the_person_left_it(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::New);
    assert!(desk.shows("composer-card") && !desk.shows("proposal-waits"));
    // It's read first, as it will look; Edit Text makes its texts fields.
    assert!(desk.shows("proposal-accept") && desk.shows("proposal-reject") && !desk.shows("proposal-description"));
    let folded = desk.at("proposal-instructions-fold").unwrap().top();
    desk.click("proposal-instructions-fold");
    assert!(desk.at("proposal-instructions-fold").unwrap().top() > folded, "all of its lines");
    desk.click("proposal-edit");
    assert!(desk.shows("proposal-description") && !desk.shows("proposal-edit"));

    // Return and digits in a text are its words.
    desk.write("description", "Someone asks for a release 1");
    desk.cx.simulate_keystrokes("enter");
    desk.cx.run_until_parked();
    assert_eq!(desk.sent(), Vec::<Value>::new());
    let used = desk.text("description");
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.a", "edited": { "description": used } })]);
    assert!(!desk.shows("proposal-accept"));

    desk.read();
    assert!(desk.shows("proposed-prp_release") && desk.shows("proposed-prp_release-open"));
    assert!(!desk.shows("proposed-prp_release-again"));
    desk.click("proposed-prp_release-open");
    assert_eq!(desk.workspace.read_with(desk.cx, |workspace, _| workspace.area()), kuvo::area::Area::Marketplace);
}

/// A name that's taken puts the person at the name, with everything they wrote still there; the
/// words go as soon as it's another one.
#[gpui::test]
fn a_taken_name_is_said_at_the_name_and_loses_nothing(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::New);
    desk.click("proposal-edit");
    desk.write("instructions", "Just tag it.");
    desk.stand_in.refuse_proposal(409, "You already have a skill called Release checklist. Give this one another name.", Some("name"));
    desk.click("proposal-accept");
    let card = desk.card();
    let failed = |desk: &mut Desk| card.read_with(desk.cx, |card, _| card.failed().map(str::to_owned));
    assert_eq!(failed(&mut desk).as_deref(), Some("You already have a skill called Release checklist. Give this one another name."));
    assert!(desk.shows("proposal-failed"));

    // (The name is selected: typing replaces it.)
    desk.cx.simulate_input("Release steps");
    desk.cx.run_until_parked();
    assert_eq!(desk.text("name"), "Release steps");
    assert_eq!(failed(&mut desk), None);
    assert_eq!(desk.text("instructions"), "Just tag it.");
    desk.click("proposal-accept");
    assert_eq!(desk.sent().last(), Some(&json!({ "answer": "once", "version": "1.a", "edited": { "name": "Release steps", "instructions": "Just tag it." } })));

    // Nothing about a text: the same button tries again.
    let mut desk = proposed(desk.cx, Proposal::New);
    desk.stand_in.refuse_proposal(503, "The main computer couldn’t be reached.", None);
    desk.click("proposal-accept");
    assert!(desk.shows("proposal-failed"));
    desk.click("proposal-accept");
    assert_eq!(desk.sent().len(), 2);
    assert!(!desk.shows("proposal-accept"));
}

/// A change shows the lines that differ; Edit Text brings all of it, to change there. The skill
/// changed meanwhile: the texts follow, but never over what the person wrote.
#[gpui::test]
fn a_change_shows_what_differs_and_keeps_what_was_written_when_the_skill_moves_on(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::Change);
    assert!(desk.shows("proposal-edit") && !desk.shows("proposal-description"));
    desk.click("proposal-edit");
    assert!(desk.shows("proposal-description") && desk.shows("proposal-instructions") && !desk.shows("proposal-edit"));
    desk.write("description", "A release is ready");

    let mut since = ask(Proposal::Since, CHAT);
    since["proposal"]["changes"][2]["now"] = json!("As it is now.");
    desk.stand_in.set_asks(CHAT, vec![since]);
    desk.read();
    assert!(desk.shows("proposal-said"));
    assert_eq!(desk.text("description"), "A release is ready");
    assert_eq!(desk.text("instructions"), "As it is now.");
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.b", "edited": { "description": "A release is ready" } })]);
}

/// Not now leaves one line in the conversation, from which the card comes back. The person's own
/// skill has nothing to save until they change something.
#[gpui::test]
fn put_away_it_comes_back_and_by_hand_save_waits_for_a_change(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::New);
    desk.click("proposal-reject");
    assert_eq!(desk.sent(), vec![json!({ "answer": "reject", "version": "1.a" })]);
    desk.read();
    assert!(!desk.shows("proposal-accept") && !desk.shows("proposed-prp_release-open"));
    desk.click("proposed-prp_release-again");
    assert_eq!(desk.sent().last(), Some(&json!({ "answer": "again" })));
    desk.read();
    assert!(desk.shows("proposal-accept"));
    // (One card at a time: its record is back once it's answered again.)
    assert!(!desk.shows("proposed-prp_release-again"));

    let mut desk = proposed(desk.cx, Proposal::ByHand);
    assert!(!desk.shows("proposal-accept") && !desk.shows("proposal-reject") && !desk.shows("proposal-said"));
    let was = desk.text("description");
    desk.write("description", "A release");
    assert!(desk.shows("proposal-accept") && desk.shows("proposal-said"));
    desk.write("description", &was);
    assert!(!desk.shows("proposal-accept"));
}

/// What was written stays through closing the app, until the agent proposes something else.
/// Left until it ended by itself: its line is where the chat was then, and opens it again.
#[gpui::test]
fn one_nobody_answered_leaves_a_line_that_opens_it_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.proposing(CHAT, Proposal::New, NOW);
    stand_in.offer_left(CHAT, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    assert!(!desk.shows("proposal-accept"));
    desk.click("proposed-prp_release-again");
    assert_eq!(desk.sent().last(), Some(&json!({ "answer": "again" })));
    desk.read();
    assert!(desk.shows("proposal-accept") && !desk.shows("proposed-prp_release-again"));
}

#[gpui::test]
fn what_was_written_is_there_after_the_app_starts_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.proposing(CHAT, Proposal::New, NOW);
    cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let mut desk = self::desk(cx, &stand_in, 820.);
    desk.click("proposal-edit");
    desk.write("description", "A release is ready");
    desk.cx.update(|window, cx| {
        kuvo::unsent::write_now(cx).unwrap();
        window.remove_window();
    });
    let cx: &mut TestAppContext = desk.cx;
    cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let mut again = self::desk(cx, &stand_in, 820.);
    assert_eq!(again.text("description"), "A release is ready");
    again.click("proposal-accept");
    assert_eq!(again.sent().last(), Some(&json!({ "answer": "once", "version": "1.a", "edited": { "description": "A release is ready" } })));
}

/// In a short window the buttons stay on screen; the texts scroll.
#[gpui::test]
fn its_buttons_stay_in_a_short_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.proposing(CHAT, Proposal::New, NOW);
    let mut desk = desk(cx, &stand_in, 480.);
    let accept = desk.at("proposal-accept").expect("the button");
    let card = desk.at("ask-card").expect("the card");
    assert!(accept.bottom() < px(480.) && accept.bottom() <= card.bottom(), "{accept:?} {card:?}");
    assert!(card.top() > px(0.));
}

/// A new bot is its face, its name, the start of its real job, when it works and on which plan,
/// and what it's told each time. Details shows the rest; a press on the job writes in it.
#[gpui::test]
fn a_new_bot_shows_the_start_of_its_job_and_all_of_it_on_one_press(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::Bot);
    for part in ["proposal-name", "proposal-job", "proposal-when", "proposal-model", "proposal-wake:0", "proposal-accept", "proposal-reject"] {
        assert!(desk.shows(part), "{part}");
    }
    assert!(!desk.shows("proposal-edit") && !desk.shows("proposal-computer") && !desk.shows("proposal-personality"));
    let short = desk.at("proposal-job").unwrap().size.height;
    desk.click("proposal-job-all");
    assert!(desk.at("proposal-job").unwrap().size.height > short, "all of its lines");
    assert!(desk.shows("proposal-computer") && desk.shows("proposal-personality") && !desk.shows("proposal-details"));
    desk.click("proposal-job-less");
    assert!(!desk.shows("proposal-computer"));
    desk.click("proposal-details");
    assert!(desk.shows("proposal-computer"));
    desk.click("proposal-job-less");

    // The job itself is a way in: it opens to be written in, and only that goes with the yes.
    desk.click("proposal-job");
    desk.cx.simulate_keystrokes("secondary-a");
    desk.cx.simulate_input("Read the storefront only.");
    desk.cx.run_until_parked();
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.a", "edited": { "job": "Read the storefront only." } })]);
}

/// While its agent reads what the person wrote there's no yes to the old one; proposed again, it's
/// the same card, as open as it was, and can be created.
#[gpui::test]
fn a_new_bot_being_changed_waits_and_comes_back_on_the_same_card(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::Bot);
    desk.click("proposal-details");
    desk.stand_in.set_asks(CHAT, vec![ask(Proposal::BotHeld, CHAT)]);
    desk.read();
    assert!(desk.shows("proposal-working"));
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), Vec::<Value>::new());

    desk.stand_in.set_asks(CHAT, vec![ask(Proposal::BotChanged, CHAT)]);
    desk.read();
    assert!(!desk.shows("proposal-working") && desk.shows("proposal-computer"), "as open as it was");
    assert!(desk.text("job").contains("five lines"));
    // (The first press on what was just put there only settles the card.)
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "2.a" })]);
}

/// Created, the card stays in the chat and follows the bot's first work to the start of what it
/// says. Its chat opens from there once the bot is listed, not before.
#[gpui::test]
fn a_created_bots_card_follows_its_first_work(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::Bot);
    desk.click("proposal-accept");
    desk.read();
    assert!(desk.shows("proposed-prp_release-said") && !desk.shows("proposed-prp_release-open"));

    let now = |desk: &mut Desk, first: Value| {
        desk.stand_in.digest_works(first, NOW);
        desk.workspace.update_in(desk.cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
        desk.cx.run_until_parked();
    };
    now(&mut desk, json!({ "state": "working", "words": "Created. It’s on its first work." }));
    assert!(desk.shows("proposed-prp_release-working") && desk.shows("proposed-prp_release-open"));
    let before = desk.at("proposed-prp_release").unwrap().size.height;
    now(&mut desk, json!({ "state": "done", "words": "Its first work is done.", "result": "Customers can now pay with a saved card. Two checkout errors are fixed." }));
    assert!(!desk.shows("proposed-prp_release-working") && desk.shows("proposed-prp_release-said"));
    assert!(desk.at("proposed-prp_release").unwrap().size.height > before, "the start of what it said");
    desk.click("proposed-prp_release-open");
    assert_eq!(desk.workspace.read_with(desk.cx, |workspace, _| workspace.area()), kuvo::area::Area::Bots);
}

/// What an agent changed at once is a line each, with its own way back: that one goes, the rest stay,
/// and its line says how it is again.
#[gpui::test]
fn each_change_to_a_bot_goes_back_by_itself(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.changed_bots(CHAT, false, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    for id in ["prp_model", "prp_job", "prp_pause"] {
        assert!(desk.shows(&format!("changed-{id}-undo")), "{id}");
    }
    assert!(desk.at("changed-prp_job").unwrap().size.height < px(40.), "a job is one line, however much of it changed");
    desk.click("changed-prp_model-undo");
    let sent: Vec<Value> = desk.stand_in.seen_at("POST", &format!("kuvo/sessions/{CHAT}/asks/prp_model")).into_iter().map(|seen| seen.body.unwrap()).collect();
    assert_eq!(sent, vec![json!({ "answer": "undo" })]);
    desk.read();
    assert!(desk.shows("changed-prp_model") && !desk.shows("changed-prp_model-undo"), "its line stays, and can't go back twice");
    assert!(desk.shows("changed-prp_job-undo") && desk.shows("changed-prp_pause-undo"));
    assert!(!desk.shows("proposed-prp_model"), "said once, where the change stands");
}

/// What one request changed stands together, though each was a call of its own, with the steps over it.
#[gpui::test]
fn settings_changed_one_after_another_stand_together(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.changed_settings(CHAT, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    let lines: Vec<_> = ["prp_look", "prp_sound", "prp_awake"].map(|id| {
        assert!(desk.shows(&format!("changed-{id}-undo")), "{id}");
        desk.at(&format!("changed-{id}")).unwrap()
    }).into();
    for pair in lines.windows(2) {
        let between = pair[1].origin.y - (pair[0].origin.y + pair[0].size.height);
        assert!(between >= gpui::px(0.) && between <= gpui::px(12.), "{between:?} between them");
    }
}

/// Changed again since, it can't go back: the line says so and opens the bot.
#[gpui::test]
fn a_change_that_was_changed_since_offers_no_undo(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.changed_bots(CHAT, true, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    assert!(!desk.shows("changed-prp_job-undo") && desk.shows("changed-prp_model-undo"));
}

const BEFORE: [JobLine; 5] = [
    ("Look after the website.", "", "", ""), ("", "", "", ""),
    ("At most ", "three sessions", "one session", " at once."), ("", "", "", ""),
    ("Write to me once a day.", "", "", ""),
];
const AFTER: [JobLine; 5] = [
    ("Look after the website.", "", "", ""), ("", "", "", ""),
    ("At most one session at once.", "", "", ""), ("", "", "", ""),
    ("Write to me ", "once a day", "when it matters", "."),
];

#[gpui::test]
fn a_long_job_scrolls_between_whole_paragraphs_and_both_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut lines = Vec::new();
    for i in 0..30 {
        let (old, new) = if matches!(i, 4 | 20) { (" Do this every Friday.", " Do this every Monday.") } else { ("", "") };
        lines.push(("Read the messages from everyone who looked at the latest build. Group reports of the same problem together and send the team a short list of the changes they need to check again.", old, new, ""));
        lines.push(("", "", "", ""));
    }
    lines.pop();
    stand_in.changed_job(CHAT, ("bot_mira", "Mira"), "prp_long", None, &lines, NOW - 30_000.);
    let mut desk = desk(cx, &stand_in, 720.);
    desk.click("changed-prp_long");
    let scroll = desk.workspace.read_with(desk.cx, |workspace, cx| workspace.panel().read(cx).job().unwrap().read(cx).scroll().clone());
    for width in [480., 320.] {
        if width == 320. {
            desk.workspace.update(desk.cx, |workspace, cx| {
                workspace.start_resize(px(720.), cx);
                workspace.resize_to(px(880.), px(1200.), cx);
                workspace.end_resize(cx);
            });
            desk.cx.run_until_parked();
        }
        let panel = scroll.bounds();
        assert!((panel.size.width - px(width)).abs() <= px(2.), "{panel:?}");
        let row = |i| scroll.bounds_for_item(i).unwrap();
        for i in (0..lines.len()).step_by(2) {
            assert!(row(i).size.height >= px(66.), "wrapped paragraph {i} at {width}: {:?}", row(i));
            if i > 0 {
                assert!(row(i).top() >= row(i - 2).bottom() + px(12.), "space between paragraphs");
            }
        }
        assert!(scroll.max_offset().y > panel.size.height * 3.);
        if width == 480. {
            let first = row(8).top() + scroll.offset().y;
            assert!(first >= panel.top() && first <= panel.top() + px(16.), "first change at {first:?} in {panel:?}");
        }
        for (button, i) in [("job-next", 40), ("job-before", 8)] {
            desk.click(button);
            let y = row(i).top() + scroll.offset().y;
            assert!(y >= panel.top() && y <= panel.top() + px(16.), "{button} at {width}: {y:?}, {panel:?}");
        }
        // Changed again since: that's never cut off, the time goes first.
        desk.stand_in.write_job(CHAT, "bot_mira", "Only the blog.");
        desk.read();
        desk.cx.run_until_parked();
        let says = job_shown(&mut desk).1;
        assert_eq!(says == "2 changes · Changed again since", width == 320., "{says} at {width}");
        assert!(says.ends_with(" · Changed again since") && desk.at("job-since").unwrap().right() <= desk.at("job-before").unwrap().left());
        desk.cx.simulate_event(gpui::ScrollWheelEvent {
            position: panel.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), -scroll.max_offset().y)),
            ..Default::default()
        });
        desk.cx.run_until_parked();
        let last = row(lines.len() - 1);
        assert!(last.top() + scroll.offset().y >= panel.top() && last.bottom() + scroll.offset().y <= panel.bottom(), "last paragraph");
    }
}

/// The change showing beside the chat: how it stands, what its bar says and its lines, with what went
/// in [-…-] and what came in {+…+}.
fn job_shown(desk: &mut Desk) -> (Stands, String, String) {
    use kuvo_box::asks::Mark;
    desk.workspace.read_with(desk.cx, |workspace, cx| {
        let view = workspace.panel().read(cx).job().expect("the change, beside the chat");
        let view = view.read(cx);
        let text: Vec<String> = view.lines().iter().map(|line| line.runs().into_iter().map(|(mark, words)| match mark {
            Mark::Same => words.to_owned(),
            Mark::Removed => format!("[-{words}-]"),
            Mark::Added => format!("{{+{words}+}}"),
        }).collect()).collect();
        (view.stands(), view.says(), text.join("\n"))
    })
}

const FIRST: &str = "Look after the website.\n\nAt most [-three sessions-]{+one session+} at once.\n\nWrite to me once a day.";
const SECOND: &str = "Look after the website.\n\nAt most one session at once.\n\nWrite to me [-once a day-]{+when it matters+}.";

/// What a bot changed of its job opens beside the chat with its marks, however it stands: the last
/// one, changed again since by the bot or by hand, or taken back. Only what can go back has Undo, on
/// its line and beside the chat alike.
#[gpui::test]
fn a_changed_job_opens_beside_the_chat_and_says_how_it_stands(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mira = ("bot_mira", "Mira");
    stand_in.changed_job(CHAT, mira, "prp_one", Some("1 session at once"), &BEFORE, NOW - 60_000.);
    stand_in.changed_job(CHAT, mira, "prp_two", None, &AFTER, NOW - 30_000.);
    let mut desk = desk(cx, &stand_in, 820.);
    let bots = |desk: &mut Desk| {
        desk.read();
        desk.workspace.update_in(desk.cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
        desk.cx.run_until_parked();
    };
    bots(&mut desk);
    assert!(!desk.shows("changed-prp_one-undo") && desk.shows("changed-prp_two-undo"), "only the last one can go back");

    desk.click("changed-prp_two");
    let (stands, says, text) = job_shown(&mut desk);
    assert_eq!((stands, text.as_str()), (Stands::Current, SECOND));
    assert!(says.starts_with("1 change, ") && !says.contains('·'), "{says}");
    assert!(desk.shows("job-undo") && !desk.shows("job-next") && !desk.shows("job-since"));
    desk.click("changed-prp_one");
    let (stands, says, text) = job_shown(&mut desk);
    assert_eq!((stands, text.as_str()), (Stands::Past, FIRST));
    assert!(says.starts_with("1 change, ") && says.ends_with(" · Changed again since"), "{says}");
    assert!(desk.shows("job-since") && !desk.shows("job-undo"));

    desk.click("changed-prp_two");
    desk.click("job-undo");
    bots(&mut desk);
    let (stands, says, text) = job_shown(&mut desk);
    assert_eq!((stands, text.as_str()), (Stands::Undone, SECOND));
    assert!(says.starts_with("1 change, ") && says.ends_with(" · Undone") && !desk.shows("job-undo"), "{says}");
    assert!(desk.shows("changed-prp_two") && !desk.shows("changed-prp_two-undo"), "its line stays");
    assert!(desk.shows("changed-prp_one-undo"), "what it stood on is the job again");
    desk.click("changed-prp_one");
    assert_eq!(job_shown(&mut desk).0, Stands::Current);

    desk.stand_in.write_job(CHAT, "bot_mira", "Only the blog.");
    bots(&mut desk);
    let (stands, _, text) = job_shown(&mut desk);
    assert_eq!((stands, text.as_str()), (Stands::Past, FIRST), "changed by hand since");
    assert!(!desk.shows("job-undo") && !desk.shows("changed-prp_one-undo"));
}

/// Changed twice in one turn by a bot on another computer, whose job this window's bots don't say:
/// each line opens its own change.
#[gpui::test]
fn each_of_two_changes_in_a_turn_opens_with_its_own_marks_for_a_bot_elsewhere(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.changed_job_in_steps(CHAT, ("bot_mira", "Mira"), &[("prp_one", Some("1 session at once"), &BEFORE), ("prp_two", None, &AFTER)], NOW - 30_000.);
    stand_in.move_bot("bot_mira", "Studio");
    let mut desk = desk(cx, &stand_in, 820.);
    desk.workspace.update_in(desk.cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
    desk.cx.run_until_parked();
    assert!(!desk.shows("changed-prp_one-undo") && desk.shows("changed-prp_two-undo"));
    desk.click("changed-prp_one");
    let (stands, says, text) = job_shown(&mut desk);
    assert_eq!((stands, text.as_str()), (Stands::Past, FIRST), "{says}");
    assert!(says.ends_with(" · Changed again since") && !desk.shows("job-undo"), "{says}");
    desk.click("changed-prp_two");
    let (stands, says, text) = job_shown(&mut desk);
    assert_eq!((stands, text.as_str()), (Stands::Current, SECOND), "{says}");
    assert!(desk.shows("job-undo"));
}

/// A suggested bot is a line under the answer: no card until it's asked for, and a no is said there
/// and can be taken back.
#[gpui::test]
fn a_suggested_bot_is_one_line_until_the_person_wants_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.suggested_bot(CHAT, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    let line = "changed-prp_suggest";
    assert!(desk.shows(&format!("{line}-undo")) && desk.shows(&format!("{line}-show")) && !desk.shows("proposal-accept"));
    desk.click(&format!("{line}-undo"));
    desk.read();
    assert!(desk.shows(&format!("{line}-undo")) && !desk.shows(&format!("{line}-show")), "only its Undo is left");
    desk.click(&format!("{line}-undo"));
    desk.read();
    desk.click(&format!("{line}-show"));
    desk.read();
    assert!(desk.shows("proposal-accept"), "its card");
    assert!(!desk.shows(line), "a withdrawn offer doesn't leave its suggestion in the chat");
    let sent: Vec<Value> = desk.stand_in.seen_at("POST", &format!("kuvo/sessions/{CHAT}/asks/prp_suggest")).into_iter().map(|seen| seen.body.unwrap()).collect();
    assert_eq!(sent, vec![json!({ "answer": "undo" }), json!({ "answer": "restore" }), json!({ "answer": "show" })]);
}

/// A team is one card with a row each: one left out isn't in the yes, whose words count along. A
/// row opens to all of its bot, and Back returns; what's written there goes with that bot.
#[gpui::test]
fn a_team_is_one_card_and_the_yes_is_for_those_left_in(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::BotTeam);
    for row in ["bot_digest", "bot_review", "bot_deps"] {
        assert!(desk.shows(&format!("proposal-row-{row}")) && desk.shows(&format!("proposal-row-{row}-in")), "{row}");
    }
    assert!(!desk.shows("proposal-back"));
    desk.click("proposal-row-bot_deps-in");
    assert!(desk.shows("proposal-row-bot_deps"), "left out, and still there to take in again");
    assert!(!desk.shows("proposal-back"), "a press on its tick opens nothing");

    desk.click("proposal-row-bot_review");
    assert!(desk.shows("proposal-back") && !desk.shows("proposal-row-bot_digest"));
    for part in ["proposal-bot_review/name", "proposal-bot_review/when", "proposal-bot_review/wake:0", "proposal-accept"] {
        assert!(desk.shows(part), "{part}");
    }
    desk.write("bot_review/name", "Reviewer");
    desk.click("proposal-back");
    assert!(desk.shows("proposal-row-bot_digest") && !desk.shows("proposal-back"));
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.a", "edited": { "bot_review/name": "Reviewer" }, "picked": ["bot_digest", "bot_review"] })]);
}

/// With all of them left out there's nothing to say yes to. Escape goes back from one before it
/// puts the card away.
#[gpui::test]
fn a_team_with_nobody_left_in_has_no_yes(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::BotTeam);
    for row in ["bot_digest", "bot_review", "bot_deps"] { desk.click(&format!("proposal-row-{row}-in")); }
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), Vec::<Value>::new());
    desk.click("proposal-row-bot_digest-in");
    desk.click("proposal-row-bot_digest");
    desk.cx.simulate_keystrokes("escape");
    desk.cx.run_until_parked();
    assert!(desk.shows("proposal-row-bot_digest") && !desk.shows("proposal-back"));
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.a", "picked": ["bot_digest"] })]);
}

/// Two of three are made: their rows say so, and Try Again is for the missing one alone. Once all
/// are, each row in the chat follows its bot.
#[gpui::test]
fn a_team_made_in_part_tries_only_the_missing_one_again(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::BotTeamPart);
    assert!(!desk.shows("proposal-row-bot_digest-in") && !desk.shows("proposal-row-bot_deps-in"));
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.b", "picked": ["bot_deps"] })]);
    desk.read();
    assert!(desk.shows("proposed-prp_release-bot_digest") && !desk.shows("proposed-prp_release-bot_digest-open"), "not listed yet");
    desk.stand_in.team_works(NOW);
    desk.workspace.update_in(desk.cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
    desk.cx.run_until_parked();
    desk.click("proposed-prp_release-bot_deps-open");
    assert_eq!(desk.workspace.read_with(desk.cx, |workspace, _| workspace.area()), kuvo::area::Area::Bots);
}

/// A service's sign-in is done in Marketplace: the card opens it there and waits, answering nothing.
#[gpui::test]
fn connecting_a_service_opens_it_in_marketplace_and_the_card_waits(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::ServiceConnect);
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.click("proposal-accept");
    assert_eq!(desk.workspace.read_with(desk.cx, |workspace, _| workspace.area()), Area::Marketplace);
    assert!(desk.stand_in.seen_at("GET", "kuvo/marketplace/apps/linear").len() == 1, "its own page is read");
    assert!(desk.sent().is_empty(), "the card isn't answered");
    desk.read();
    assert!(desk.shows("proposal-accept") && desk.shows("proposal-reject"), "it still waits");
}

#[gpui::test]
fn a_service_kuvo_doesnt_know_is_looked_at_in_marketplace(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::ServiceKey);
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.click("proposal-accept");
    assert_eq!(desk.workspace.read_with(desk.cx, |workspace, _| workspace.area()), Area::Marketplace);
    let words = desk.workspace.read_with(desk.cx, |workspace, cx| workspace.marketplace().read(cx).words().to_owned());
    assert_eq!(words, "https://search.example.com/mcp");
    assert!(desk.sent().is_empty());
}

/// While the computer it's for is off there's no yes, and it says so.
#[gpui::test]
fn a_server_for_a_computer_thats_off_cant_be_added_yet(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::ServiceAway);
    assert!(desk.shows("proposal-accept") && desk.shows("proposal-reject"));
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.click("proposal-accept");
    assert!(desk.sent().is_empty());
}

#[gpui::test]
fn several_skills_are_added_without_the_one_left_out(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::SkillsFrom);
    desk.click("proposal-row-bug-report-in");
    desk.click("proposal-row-release-notes");
    assert!(desk.shows("proposal-back"), "one opens to all of its text");
    desk.click("proposal-back");
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.click("proposal-accept");
    assert_eq!(desk.sent(), vec![json!({ "answer": "once", "version": "1.a", "picked": ["release-notes", "ui-review"] })]);
}

#[gpui::test]
fn a_skills_script_can_be_read_before_its_added(cx: &mut TestAppContext) {
    let mut desk = proposed(cx, Proposal::SkillFrom);
    assert!(desk.shows("proposal-file:SKILL.md") && !desk.shows("proposal-file:scripts/collect.sh"));
    desk.click("proposal-more");
    assert!(desk.shows("proposal-file:scripts/collect.sh"));
    desk.click("proposal-more");
    assert!(!desk.shows("proposal-file:scripts/collect.sh"));
}

/// Why the agent asks is one quiet line under the card's own, before its details: two lines at
/// most, all of it on hover with whose words they are. Without one the card is as it was.
#[gpui::test]
fn a_cards_reason_is_a_quiet_line_apart_from_the_cards_own(cx: &mut TestAppContext) {
    const LONG: &str = "The checkout tests need a clean copy of the shop, because the one you work in has changes that make two of them fail, and I can’t tell those apart from the failures you asked me to look for since Friday.";
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    let kinds = [
        ("project", None), ("move", Some(Proposal::Move)), ("setting", Some(Proposal::Setting)), ("job", Some(Proposal::BotJob)), ("bot", Some(Proposal::Bot)),
        ("team", Some(Proposal::BotTeam)), ("delete", Some(Proposal::BotDelete)), ("skill", Some(Proposal::SkillFrom)), ("service", Some(Proposal::ServiceCommand)), ("report", Some(Proposal::Report)),
    ];
    for width in [560., 1200.] {
        desk.cx.simulate_resize(size(px(width), px(820.)));
        for (kind, which) in kinds {
            let frame = if which.is_some() { "proposal" } else { "ask" };
            let mut take = |desk: &mut Desk, why: Option<&str>| {
                let mut card = which.map_or_else(|| kuvo::stand_in::project_ask(false), |which| ask(which, CHAT));
                card["session"] = json!(CHAT);
                if let Some(proposal) = card.get_mut("proposal").and_then(Value::as_object_mut) { proposal.remove("reason"); }
                if !card["shown"].is_object() { card["shown"] = json!({}); }
                if let Some(why) = why { card["shown"]["why"] = json!(why); }
                desk.stand_in.set_asks(CHAT, vec![card]);
                desk.read();
                let reason = desk.at(&format!("{frame}-reason"));
                (reason, desk.at(&format!("{frame}-line")).unwrap(), desk.at(frame).unwrap())
            };
            let (none, _, plain) = take(&mut desk, None);
            assert_eq!(none, None, "{kind} at {width}");
            let mut lines = Vec::new();
            for why in ["It stays on.", "İzmir’deki bilgisayar gece de açık.", "يبقى قيد التشغيل", LONG] {
                let (reason, line, card) = take(&mut desk, Some(why));
                let reason = reason.unwrap_or_else(|| panic!("{kind} at {width}: {why}"));
                assert!(reason.top() > line.bottom() && reason.left() >= card.left() && reason.right() <= card.right(), "{kind} at {width}: {reason:?} in {card:?}");
                if let Some(body) = desk.at(&format!("{frame}-body")) {
                    assert!(body.top() >= reason.bottom(), "{kind} at {width}: before its details");
                }
                lines.push(reason.size.height);
            }
            assert!(lines[..3].iter().all(|height| *height == lines[0]) && lines[3] == lines[0] * 2., "{kind} at {width}: {lines:?}");
            assert_eq!(take(&mut desk, None).2, plain, "{kind} at {width}: as it was");
        }
    }

    // All of it as the pointer rests there.
    let mut card = ask(Proposal::Move, CHAT);
    card["proposal"]["reason"] = json!(LONG);
    desk.stand_in.set_asks(CHAT, vec![card]);
    desk.read();
    let reason = desk.at("proposal-reason").unwrap();
    desk.cx.simulate_mouse_move(reason.center(), None, Modifiers::default());
    desk.cx.run_until_parked();
    desk.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    desk.cx.run_until_parked();
    let tip = desk.at(&format!("tooltip-Claude Code says: {LONG}")).expect("all of it");
    assert!(tip.left() >= px(0.) && tip.right() <= px(1200.) && tip.size.height > reason.size.height, "{tip:?}");

    // A card whose line has the agent's words already says them once.
    // (The pointer goes first: a card under it stays.)
    desk.cx.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Modifiers::default());
    desk.cx.run_until_parked();
    let mut card = kuvo::stand_in::redis_permission();
    card["session"] = json!(CHAT);
    card["shown"] = json!({ "why": "The rate limits need one counter" });
    desk.stand_in.set_asks(CHAT, vec![card]);
    desk.read();
    assert!(desk.shows("ask-line") && !desk.shows("ask-reason"));
}

/// Each of several texts says which it is, over it; one alone needs no label.
#[gpui::test]
fn a_text_says_which_it_is_where_a_card_has_several(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut desk = desk(cx, &stand_in, 820.);
    let mut take = |card: Value| {
        desk.stand_in.set_asks(CHAT, vec![card]);
        desk.read();
        ["New job", "In place of", "Job", "Used when", "Instructions", "Told each time"].into_iter()
            .filter(|label| desk.shows(&format!("proposal-label-{label}"))).collect::<Vec<_>>()
    };
    let both = ask(Proposal::BotJob, CHAT);
    assert_eq!(take(both.clone()), ["New job", "In place of"]);
    // (A job that's cleared, and a new bot's: one job.)
    let mut one = both;
    one["proposal"]["changes"].as_array_mut().unwrap().remove(0);
    assert_eq!(take(one), Vec::<&str>::new());
    assert_eq!(take(ask(Proposal::Bot, CHAT)), ["Told each time"]);
    // A skill someone made, and one an agent wrote.
    assert_eq!(take(ask(Proposal::SkillFrom, CHAT)), ["Used when", "Instructions"]);
    assert_eq!(take(ask(Proposal::New, CHAT)), ["Used when", "Instructions"]);

    // The same with its texts as fields, and over the text it's of.
    desk.click("proposal-edit");
    for (label, text) in [("Used when", "description"), ("Instructions", "instructions")] {
        let (label, text) = (desk.at(&format!("proposal-label-{label}")).unwrap(), desk.at(&format!("proposal-{text}")).unwrap());
        assert!(label.bottom() <= text.top() && label.left() == text.left(), "{label:?} {text:?}");
    }
    // A change shown as a passage is the only one; with all of the texts, each says which it is.
    let mut desk = proposed(desk.cx, Proposal::Change);
    assert!(!desk.shows("proposal-label-Instructions"));
    desk.click("proposal-edit");
    assert!(desk.shows("proposal-label-Used when") && desk.shows("proposal-label-Instructions"));

    // What was said yes to reads the same afterwards.
    let mut desk = proposed(desk.cx, Proposal::BotJob);
    desk.click("proposal-accept");
    desk.read();
    let id = ask(Proposal::BotJob, CHAT)["id"].as_str().unwrap().to_owned();
    assert!(desk.shows(&format!("proposed-{id}")), "its record");
    for label in ["New job", "In place of"] {
        assert!(desk.shows(&format!("proposed-{id}-label-{label}")), "{label}");
    }
}
