//! What an agent proposes, on its card over the composer: read, changed where it's read, added or
//! put away, and what stays when that can't be done; then the record the conversation keeps, and
//! the way back from "not now". Against the stand-in box; clicks and keys go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::ask_card::AskCard;
use kuvo::stand_in::proposals::{Proposal, ask};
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
        self.cx.simulate_keystrokes("cmd-a");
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
    let folded = desk.at("proposal-body").unwrap().size.height;
    desk.click("proposal-instructions-fold");
    assert!(desk.at("proposal-body").unwrap().size.height > folded, "all of its lines");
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
