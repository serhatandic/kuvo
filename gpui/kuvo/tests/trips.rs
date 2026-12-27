//! A project's session taken along to another of your computers and home again, against stand-in
//! boxes of both: Runs on in the conversation, what's asked before it leaves, how far it is, and
//! where it's read from once it's there. The boxes' own part is played (`stand_in::trips`).

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::moves::{Kind, Target};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_signup";

/// Nothing to ask: no other session at work in the folder, no command running, no `.env`.
fn alone() -> Value {
    json!({ "name": "Website", "words": "Claude Code finishes its current step, then goes on there.", "sessions": [], "stops": [] })
}

fn crowded() -> Value {
    json!({
        "name": "Website", "words": "Claude Code finishes its current step, then goes on there.",
        "sessions": [
            { "id": "ses_dark", "title": "Dark mode for the settings page", "working": true },
            { "id": "ses_cms", "title": "Move the blog to the new CMS", "working": true },
            { "id": "ses_lighthouse", "title": "Get the Lighthouse score up", "working": false },
        ],
        "stops": [{ "session": SESSION, "command": "npm run dev" }, { "session": "ses_dark", "command": "npm test -- --watch" }],
        "env": { "files": [".env", ".env.local"] },
    })
}

/// A stand-in whose computers can take projects' sessions (`None`: they can't yet).
fn stand_in(project: Option<Value>) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    if let Some(project) = project {
        stand_in.set_trips(project);
    }
    // (The routes' new fields: this app comes before the boxes that say them.)
    stand_in.newer_than_today();
    stand_in
}

fn open(cx: &mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'static mut VisualTestContext) {
    open_session(cx, stand_in, SESSION)
}

fn open_session(cx: &mut TestAppContext, stand_in: &StandIn, session: &str) -> (Entity<Workspace>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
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

fn moves(stand_in: &StandIn) -> Vec<Value> {
    stand_in.trip_calls().into_iter().filter(|call| call["route"] == "kuvo/moves").map(|call| call["body"].clone()).collect()
}

/// The same Runs on as a new session's, under a conversation: its computer picked, the others to
/// pick. With nothing to choose, picking one takes the session there.
#[gpui::test]
fn runs_on_in_a_running_session_takes_it_to_the_computer_picked(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let (_, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    assert!(shown(cx, "menu-item-This Mac"), "where it runs now");
    click(cx, "menu-item-devbox");
    assert!(!shown(cx, "trip-ask") && !shown(cx, "move-confirm"), "nothing to choose: no question");
    assert_eq!(moves(&stand_in), [json!({ "kind": "chat", "id": SESSION, "to": "key_devbox", "receipt": true, "project": true, "with": [] })]);
}

/// A computer that can't take projects along yet: Runs on says where it is, and offers nothing.
#[gpui::test]
fn runs_on_only_says_where_it_is_while_the_computer_cant_take_projects(cx: &mut TestAppContext) {
    let stand_in = stand_in(None);
    let (_, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    assert!(!shown(cx, "menu"));
    assert!(stand_in.seen_at("GET", "kuvo/moves/places").is_empty());
}

/// A chat takes no files: it goes as it always has, asked in its dialog.
#[gpui::test]
fn runs_on_in_a_chat_moves_it_as_its_menu_does(cx: &mut TestAppContext) {
    let stand_in = stand_in(None);
    stand_in.set_move_scenario(kuvo::stand_in::moves::Scenario::Ready);
    let (_, cx) = open_session(cx, &stand_in, "ses_recipes");
    click(cx, "runs-on-chip");
    click(cx, "menu-item-Studio");
    assert!(shown(cx, "move-confirm"));
}

/// Why a computer can't take it stands under that computer, and it can't be picked.
#[gpui::test]
fn a_computer_that_cant_take_it_says_why_in_the_menu(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let why = "devbox has 2 GB free. Website needs 3 GB.";
    stand_in.trip_refused("key_devbox", why);
    let (_, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    assert!(shown(cx, &format!("menu-failed-{why}")));
    click(cx, "menu-item-devbox");
    assert!(moves(&stand_in).is_empty());
}

/// Before it leaves: the others at work in the folder are ticked, `.env` isn't, and what's ticked is
/// what goes.
#[gpui::test]
fn before_leaving_it_asks_what_goes_along(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(crowded()));
    let (_, cx) = open(cx, &stand_in);
    let ask = |cx: &mut VisualTestContext| {
        click(cx, "runs-on-chip");
        click(cx, "menu-item-devbox");
        let (card, field) = (bounds(cx, "trip-ask").expect("the question"), bounds(cx, "composer-field").expect("the message box"));
        assert!(card.bottom() <= field.top(), "over the message box");
    };
    ask(cx);
    assert!(moves(&stand_in).is_empty(), "nothing goes before the answer");
    click(cx, "trip-no");
    assert!(!shown(cx, "trip-ask") && moves(&stand_in).is_empty());
    ask(cx);
    click(cx, "trip-go");
    let went = moves(&stand_in).pop().expect("it goes");
    assert_eq!((&went["with"], &went["env"]), (&json!(["ses_dark", "ses_cms"]), &json!(false)), "not the one that rests");
}

#[gpui::test]
fn what_is_ticked_before_leaving_is_what_goes(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(crowded()));
    let (_, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    click(cx, "trip-others");
    click(cx, "trip-env");
    click(cx, "trip-go");
    let went = moves(&stand_in).pop().expect("it goes");
    assert_eq!((&went["with"], &went["env"]), (&json!([]), &json!(true)));
}

fn read_receipt(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let moves = workspace.read_with(cx, |workspace, _| workspace.moves().clone());
    moves.update(cx, |moves, cx| moves.read_receipt_at_once(&Target::new(Kind::Chat, SESSION), cx));
    cx.run_until_parked();
}

/// How far it is, in the computer's words, until it's there: then what to know, and the same
/// conversation in the same place, read from the computer it went to.
#[gpui::test]
fn on_its_way_it_says_how_far_and_once_there_the_laptop_can_close(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert!(shown(cx, "trip-going") && shown(cx, "trip-spinner") && shown(cx, "trip-cancel"));

    stand_in.trip_says(json!({ "phase": "sending", "percent": 45, "progress": "Website is going to devbox… 45%" }));
    read_receipt(&workspace, cx);
    workspace.read_with(cx, |workspace, cx| {
        let moves = workspace.moves().read(cx);
        assert_eq!(moves.moving(&Target::new(Kind::Chat, SESSION)).and_then(|moving| moving.fraction()), Some(0.45));
    });
    stand_in.trip_says(json!({ "phase": "starting", "percent": null, "progress": "Starting on devbox…" }));
    read_receipt(&workspace, cx);
    assert!(shown(cx, "trip-going") && !shown(cx, "trip-cancel"), "it's starting there: no way back now");

    let row = bounds(cx, "session-project-ses_signup").expect("its row");
    stand_in.trip_ends(json!({ "state": "done", "title": "You can close your laptop", "message": "Claude Code keeps working on devbox." }));
    read_receipt(&workspace, cx);
    assert!(shown(cx, "trip-there") && !shown(cx, "trip-going"));
    assert_eq!(bounds(cx, "session-project-ses_signup"), Some(row), "the same row, in the same place");
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.opened(), Some(SESSION));
        let read = workspace.conversation().expect("still open").read(cx);
        assert_eq!(read.composer().read(cx).session_on(), Some("key_devbox"));
    });
    assert!(devbox.seen().iter().any(|seen| seen.path.contains(SESSION)));
    assert!(!shown(cx, "notifications-dot"), "said in the conversation, not twice");
}

/// Called off: the session stays, and nothing more is said of it.
#[gpui::test]
fn cancel_leaves_the_session_where_it_is(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    click(cx, "trip-cancel");
    assert!(stand_in.trip_calls().iter().any(|call| call["route"].as_str().is_some_and(|route| route.ends_with("/cancel"))));
    assert!(!shown(cx, "trip-going") && !shown(cx, "trip-failed"));
    workspace.read_with(cx, |workspace, cx| assert_eq!(workspace.conversation().unwrap().read(cx).composer().read(cx).session_on(), None));
    click(cx, "runs-on-chip");
    assert!(shown(cx, "menu-item-devbox"), "it can go again");
}

/// Pressed too late: it goes on, with no Cancel any more.
#[gpui::test]
fn a_cancel_that_comes_too_late_lets_it_go_on(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    stand_in.trip_says(json!({ "phase": "starting", "progress": "Starting on devbox…" }));
    click(cx, "trip-cancel");
    assert!(shown(cx, "trip-going"));
    read_receipt(&workspace, cx);
    assert!(!shown(cx, "trip-cancel"));
}

/// It ended before it was there: said where the person looks, and Try Again goes with what was
/// chosen, asking nothing twice.
#[gpui::test]
fn a_trip_that_failed_says_so_and_tries_again_with_the_same_choices(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(crowded()));
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    click(cx, "trip-env");
    click(cx, "trip-go");
    stand_in.trip_ends(json!({ "state": "failed", "title": "The session is still on This Mac", "message": "This Mac went to sleep before everything was on devbox." }));
    read_receipt(&workspace, cx);
    assert!(shown(cx, "trip-failed") && !shown(cx, "trip-going"));
    // Elsewhere in the window, the bell has it.
    assert!(!shown(cx, "notifications-dot"));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_cms", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "notifications-dot") && !shown(cx, "trip-failed"));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(SESSION, window, cx));
    cx.run_until_parked();
    click(cx, "trip-again");
    assert!(shown(cx, "trip-going") && !shown(cx, "trip-ask"));
    let went = moves(&stand_in);
    assert_eq!(went.len(), 2);
    assert_eq!(went[0], went[1]);
}

/// The session taken to devbox, this window's app opened afterwards: the next morning.
fn next_morning(cx: &mut TestAppContext, others: Value) -> (StandIn, Entity<Workspace>, &'static mut VisualTestContext) {
    let stand_in = stand_in(Some(alone()));
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let client = BoxClient::new(stand_in.clone());
    client.connect().unwrap();
    client.begin_move(&Target::new(Kind::Chat, SESSION), "key_devbox", Some(&Default::default())).unwrap();
    stand_in.trip_ends(json!({ "state": "done", "message": "It’s there." }));
    devbox.set_trip_project(json!({ "name": "Website", "sessions": others, "stops": [] }));
    let away = json!({ "home": { "computer": "key_stand_in", "name": "Studio Mac", "trip": "trp_1" } });
    stand_in.set_project(SESSION, Some(away.clone()));
    devbox.set_project(SESSION, Some(away));
    let (workspace, cx) = open(cx, &stand_in);
    (stand_in, workspace, cx)
}

/// Home again is picking that computer in Runs on.
fn pick_home(cx: &mut VisualTestContext) {
    click(cx, "runs-on-chip");
    click(cx, "menu-item-This Mac");
}

/// Away, its row says where it is and nothing else is said of it, at work there or done.
#[gpui::test]
fn away_only_its_row_says_where_it_is(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = next_morning(cx, json!([]));
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    for running in [true, false] {
        devbox.set_running(SESSION, running);
        read_again(&workspace, cx);
        assert!(shown(cx, "session-said-ses_signup-devbox"));
        for card in ["trip-home", "trip-ask", "trip-going", "trip-there", "project-place"] {
            assert!(!shown(cx, card), "{card}, running: {running}");
        }
    }
}

/// Picking home in Runs on brings it home, and what came with it is said there.
#[gpui::test]
fn picking_home_in_runs_on_brings_it_home(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = next_morning(cx, json!([{ "id": "ses_dark", "title": "Dark mode", "working": false }]));
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    pick_home(cx);
    assert_eq!(
        moves(&devbox),
        [json!({ "kind": "chat", "id": SESSION, "to": "key_stand_in", "receipt": true, "project": true, "with": ["ses_dark"] })],
        "asked of the computer it's on; the one that rests in that folder comes too, unasked",
    );
    assert!(shown(cx, "trip-going"));

    stand_in.set_project(SESSION, None);
    stand_in.set_landing(SESSION, Some(landed()));
    devbox.trip_ends(json!({ "state": "done", "message": "Back on This Mac." }));
    read_receipt(&workspace, cx);
    assert!(shown(cx, "landing-landed"), "what came with it");
    assert!(!shown(cx, "trip-there") && !shown(cx, "session-said-ses_signup-devbox"));
    workspace.read_with(cx, |workspace, cx| assert_eq!(workspace.conversation().unwrap().read(cx).composer().read(cx).session_on(), None, "read here again"));
}

fn landed() -> Value {
    json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "files": 4, "actions": [{ "id": "undo", "label": "Undo" }] })
}

/// Another session at work there: it's asked about, as when leaving.
#[gpui::test]
fn coming_home_asks_about_another_at_work_there(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = next_morning(cx, json!([{ "id": "ses_dark", "title": "Dark mode", "working": true }]));
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    pick_home(cx);
    assert!(shown(cx, "trip-ask") && moves(&devbox).is_empty());
    click(cx, "trip-others");
    click(cx, "trip-go");
    assert_eq!(moves(&devbox)[0]["with"], json!([]));
}

/// Home doesn't answer: Runs on says so under it, and it can't be picked.
#[gpui::test]
fn home_that_cant_be_reached_says_so_in_runs_on(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = next_morning(cx, json!([]));
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let why = "Studio Mac isn’t connected.";
    devbox.trip_refused("key_stand_in", why);
    pick_home(cx);
    assert!(shown(cx, &format!("menu-failed-{why}")));
    assert!(moves(&devbox).is_empty() && !shown(cx, "trip-going"));
}

/// Files that stayed behind are named once it's there, only where there are any.
#[gpui::test]
fn what_stayed_behind_is_named_once_it_is_there(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let (workspace, cx) = open(cx, &stand_in);
    for (stays, named) in [(json!({ "files": [".env", "assets/latest"], "count": 2 }), true), (Value::Null, false), (json!({ "files": [], "count": 0 }), false)] {
        // (Each time it leaves from here, as the first time.)
        stand_in.set_facts(SESSION, |facts| {
            let facts = facts.as_object_mut().unwrap();
            facts.remove("on");
            facts.remove("home");
        });
        workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
        cx.run_until_parked();
        read_again(&workspace, cx);
        click(cx, "runs-on-chip");
        click(cx, "menu-item-devbox");
        stand_in.trip_ends(json!({ "state": "done", "title": "You can close your laptop", "message": "Claude Code keeps working on devbox.", "stays": stays }));
        read_receipt(&workspace, cx);
        assert!(shown(cx, "trip-there"));
        assert_eq!(shown(cx, "trip-stays"), named, "{stays}");
    }
}

/// The others are counted with their names under it; one is named in the words themselves. However
/// long a name is, it stays inside the card.
#[gpui::test]
fn the_question_says_which_other_sessions_go(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(crowded()));
    let (_, cx) = open(cx, &stand_in);
    let ask = |cx: &mut VisualTestContext| {
        click(cx, "runs-on-chip");
        click(cx, "menu-item-devbox");
    };
    ask(cx);
    assert!(shown(cx, "trip-names") && !shown(cx, "trip-more-names"));
    click(cx, "trip-no");
    let long = "Rework the settings page so that every section can be found by its own words, in light and in dark, and on a narrow window as well";
    let others = |count: usize| {
        let sessions: Vec<Value> = (0..count).map(|at| json!({ "id": format!("ses_{at}"), "title": long, "working": true })).collect();
        json!({ "name": "Website", "sessions": sessions, "stops": [] })
    };
    cx.simulate_resize(size(px(720.), px(900.)));
    for (count, names, more) in [(1, false, false), (4, true, false), (9, true, true)] {
        stand_in.set_trip_project(others(count));
        ask(cx);
        assert_eq!((shown(cx, "trip-names"), shown(cx, "trip-more-names")), (names, more), "{count}");
        let card = bounds(cx, "trip-ask").unwrap();
        for part in ["trip-others-label", "trip-names"] {
            assert!(bounds(cx, part).is_none_or(|part| part.right() <= card.right() && part.bottom() <= card.bottom()), "{part} of {count}");
        }
        click(cx, "trip-no");
    }
}

fn read_again(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |workspace, cx| workspace.read_open_at_once(SESSION, cx));
    cx.run_until_parked();
}

/// Home with Undo, which takes it out of the folder again, and Put Back.
#[gpui::test]
fn undo_takes_what_came_home_out_again_and_put_back_puts_it_back(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    stand_in.set_landing(SESSION, Some(landed()));
    let (workspace, cx) = open(cx, &stand_in);
    assert!(shown(cx, "landing-landed") && shown(cx, "landing-review"));
    click(cx, "landing-undo");
    assert!(shown(cx, "landing-undone") && !shown(cx, "landing-review") && !shown(cx, "landing-undo"));
    click(cx, "landing-putBack");
    assert!(shown(cx, "landing-landed"));
    let asked: Vec<Value> = stand_in.trip_calls().into_iter().map(|call| call["body"]["action"].clone()).collect();
    assert_eq!(asked, ["undo", "putBack"]);
    click(cx, "landing-review");
    workspace.read_with(cx, |workspace, cx| assert!(workspace.panel().read(cx).changes().is_some(), "what changed, beside it"));

    // Written on, it's a line under the message box, its Undo still there.
    let mut quiet = landed();
    quiet["quiet"] = json!(true);
    stand_in.set_landing(SESSION, Some(quiet));
    read_again(&workspace, cx);
    assert!(!shown(cx, "landing-landed") && shown(cx, "landing-undo") && !shown(cx, "landing-review"));
}

/// What was made there and couldn't come is named as it lands, only where there's any, and not of
/// what was taken out again.
#[gpui::test]
fn what_was_left_there_is_named_once_it_is_home(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    stand_in.set_landing(SESSION, Some(landed()));
    let (workspace, cx) = open(cx, &stand_in);
    assert!(shown(cx, "landing-landed") && !shown(cx, "landing-stays"));
    let mut left = landed();
    left["from"] = json!("devbox");
    left["stays"] = json!({ "files": ["assets/latest", "vendor/theme"], "count": 2 });
    stand_in.set_landing(SESSION, Some(left));
    read_again(&workspace, cx);
    let (card, line) = (bounds(cx, "landing-landed").unwrap(), bounds(cx, "landing-stays").expect("what stayed there"));
    assert!(line.bottom() <= card.bottom() && line.right() <= card.right(), "inside the card");
    click(cx, "landing-undo");
    assert!(shown(cx, "landing-undone") && !shown(cx, "landing-stays"));
}

/// Both changed the same lines: the agent combines them, with nothing to press; where it can't, why
/// and Try Again.
#[gpui::test]
fn combining_shows_itself_and_waits_with_try_again_where_it_cant(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(alone()));
    let combining = json!({ "id": "lnd_1", "state": "combining", "title": "You both changed 2 files", "words": "Claude Code is combining SignupForm.tsx and errors.ts.", "files": 4, "actions": [] });
    stand_in.set_landing(SESSION, Some(combining));
    let (workspace, cx) = open(cx, &stand_in);
    assert!(shown(cx, "landing-combining") && shown(cx, "landing-spinner") && !shown(cx, "landing-undo") && !shown(cx, "landing-review"));
    let waits = json!({ "id": "lnd_1", "state": "waits", "title": "You both changed 2 files", "words": "Claude Code couldn’t combine them.", "why": "It’s at its limit until 3:00 PM.", "files": 4, "actions": [{ "id": "retry", "label": "Try Again" }] });
    stand_in.set_landing(SESSION, Some(waits));
    read_again(&workspace, cx);
    assert!(shown(cx, "landing-waits"));
    click(cx, "landing-retry");
    assert!(shown(cx, "landing-combining"));
}

/// An older computer still says its changes could come as a branch: they're named, and that way of
/// bringing them isn't offered beside the new one.
#[gpui::test]
fn an_older_computers_changes_are_named_without_bring_changes(cx: &mut TestAppContext) {
    let said = |id: &str| json!({
        "placement": "plc_1", "computer": "key_studio", "directory": "/home/kuvo/website", "state": "ready",
        "shown": { "tone": "quiet", "words": "Studio changed 3 files in website", "short": "Studio changed 3 files in website", "card": false, "action": { "id": id, "label": "Bring Changes" } },
    });
    let stand_in = stand_in(Some(alone()));
    stand_in.set_project(SESSION, Some(said("bring_back")));
    let (workspace, cx) = open(cx, &stand_in);
    assert!(shown(cx, "project-place") && !shown(cx, "project-place-action"));
    // (Any other thing it offers stays.)
    stand_in.set_project(SESSION, Some(said("retry")));
    read_again(&workspace, cx);
    assert!(shown(cx, "project-place-action"));
}

/// A narrow window: the question's buttons go under its words, which keep their width.
#[gpui::test]
fn in_a_narrow_window_the_questions_buttons_go_under_its_words(cx: &mut TestAppContext) {
    let stand_in = stand_in(Some(crowded()));
    let (_, cx) = open(cx, &stand_in);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    let below = |cx: &mut VisualTestContext| bounds(cx, "trip-go").expect("its button").top() > bounds(cx, "trip-env").expect("its box").bottom();
    assert!(!below(cx), "beside them where there's room");
    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    assert!(below(cx));
    let (card, go) = (bounds(cx, "trip-ask").unwrap(), bounds(cx, "trip-go").unwrap());
    assert!(go.right() <= card.right() && go.bottom() <= card.bottom(), "inside the card");
}
