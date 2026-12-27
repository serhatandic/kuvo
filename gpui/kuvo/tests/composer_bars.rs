//! The composer’s permissions (in the model picker, #975), Local or Worktree for a new session, and the conversation’s Activity,
//! as someone uses them against the stand-in box (nothing real is reached): picking a mode sets it
//! on the box, Full Access asks once on this computer first; a new session starts in a worktree
//! when picked; and Activity lists what the box says runs for a conversation (a bot's sessions, its
//! subagents, the commands it left running), open each, and offer controls to stop work. Clicks
//! go through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;
const WEBSITE: &str = "/Users/sam/Projects/website";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1200.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn conversation<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn, session: &str) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now(session, window, cx));
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// Closes the Activity column from its button and opens it again (read again, as it opens).
fn reopen_activity(cx: &mut VisualTestContext) {
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "conversation-activity-popover"), "its button closes it");
    click(cx, "conversation-activity-button");
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Points at `selector`, and says where it is.
fn point_at(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_mouse_move(at.center(), None, Modifiers::default());
    cx.run_until_parked();
    at
}

/// Clicks `selector` at the end of the open card's list, scrolled to.
fn click_scrolled(cx: &mut VisualTestContext, selector: &str) {
    let card = bounds(cx, "conversation-activity-popover").expect("the card").center();
    cx.simulate_mouse_move(card, None, Modifiers::default());
    cx.simulate_event(gpui::ScrollEvent { position: card, delta: gpui::ScrollDelta::Lines(gpui::point(0., -10_000.)), ..Default::default() });
    cx.run_until_parked();
    click(cx, selector);
}

/// Opens the permissions, in the model picker over the composer.
fn permissions(cx: &mut VisualTestContext) {
    if !shown(cx, "model-picker") {
        click(cx, "model-chip");
    }
    click(cx, "model-permissions");
}

fn mode_label(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.conversation().and_then(|view| view.read(cx).composer().read(cx).approval()).map(|shown| shown.approval.title().to_owned()))
}

/// A command left running and a subagent at work, as the box lists them.
fn running(stand_in: &StandIn) {
    stand_in.set_background(
        "ses_signup",
        json!({
            "commands": [{ "id": "sh_dev", "command": "npm run dev", "started": NOW - 95_000.0, "folder": WEBSITE }],
            "subagents": [{ "session": "ses_sub", "since": NOW - 30_000.0, "title": "Check the other forms" }],
        }),
        &[("sh_dev", "VITE v6 ready in 412 ms\n➜  Local: http://localhost:5173/")],
    );
}

#[gpui::test]
fn picking_a_mode_sets_it_on_the_box_and_the_chip_says_the_boxs_answer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_full_access(true);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    assert_eq!(mode_label(&workspace, cx).as_deref(), Some("Ask First"), "this computer's default, as its box says");
    permissions(cx);
    assert!(shown(cx, "model-permission-askFirst") && shown(cx, "model-permission-acceptEdits") && shown(cx, "model-permission-fullAccess"));
    assert!(!shown(cx, "model-permission-auto"), "only the modes the box offers");
    click(cx, "model-permission-acceptEdits");
    assert_eq!(stand_in.approval_of("ses_signup").as_deref(), Some("acceptEdits"));
    assert_eq!(mode_label(&workspace, cx).as_deref(), Some("Accept Edits"));
}

#[gpui::test]
fn full_access_asks_once_on_this_computer_and_cancel_leaves_everything_as_it_was(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    permissions(cx);
    click(cx, "model-permission-fullAccess");
    assert!(shown(cx, "full-access-question"), "asked first, in the composer");
    assert_eq!((stand_in.full_access(), stand_in.approval_of("ses_signup")), (false, None), "nothing changed on the box yet");
    click(cx, "full-access-cancel");
    assert!(!shown(cx, "full-access-question"));
    assert_eq!((stand_in.full_access(), mode_label(&workspace, cx).as_deref()), (false, Some("Ask First")));

    permissions(cx);
    click(cx, "model-permission-fullAccess");
    click(cx, "full-access-allow");
    assert!(stand_in.full_access(), "switched on for this computer");
    assert_eq!(stand_in.approval_of("ses_signup").as_deref(), Some("fullAccess"));
    assert_eq!(mode_label(&workspace, cx).as_deref(), Some("Full Access"));
    // Confirmed here: picking it again doesn't ask.
    permissions(cx);
    click(cx, "model-permission-askFirst");
    permissions(cx);
    click(cx, "model-permission-fullAccess");
    assert!(!shown(cx, "full-access-question"));
    assert_eq!(stand_in.approval_of("ses_signup").as_deref(), Some("fullAccess"));
}

#[gpui::test]
fn a_new_session_starts_in_a_worktree_and_in_the_mode_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_full_access(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.new_session(None, window, cx);
        workspace.pick_place(StartIn::Project(WEBSITE.into()), cx);
        workspace.landing().clone().update(cx, |composer, cx| composer.read_at_once(cx));
    });
    cx.run_until_parked();
    assert!(shown(cx, "worktree-chip"), "a project's new session offers Local or Worktree");
    click(cx, "worktree-chip");
    click(cx, "menu-item-Worktree");
    permissions(cx);
    // (Not this computer's default, Ask First: a pick that changes the mode.)
    click(cx, "model-permission-acceptEdits");
    workspace.update_in(cx, |workspace, window, cx| window.focus(&gpui::Focusable::focus_handle(workspace.landing().read(cx), cx), cx));
    cx.simulate_input("Fix the footer");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let starts = stand_in.starts();
    assert_eq!(starts.last().map(|start| (start["worktree"].clone(), start["approval"].clone())), Some((json!(true), json!("acceptEdits"))));

    // A chat has no project to make a worktree of: nothing to pick.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.new_session(None, window, cx);
        workspace.pick_place(StartIn::Chat, cx);
    });
    cx.run_until_parked();
    assert!(!shown(cx, "worktree-chip"));
}

/// Each section is one line that already says what's going on, with how many it opens; one with
/// nothing in it has none. A line opens its list in the card's place.
#[gpui::test]
fn activity_says_what_goes_on_a_line_each_and_opens_a_command_and_the_subagents(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    assert!(!shown(cx, "work-bars"));
    assert!(shown(cx, "conversation-activity-running"));
    click(cx, "conversation-activity-button");
    let trigger = bounds(cx, "conversation-activity-button").unwrap();
    let popover = bounds(cx, "conversation-activity-popover").unwrap();
    assert!(popover.top() >= trigger.bottom());
    assert!(!shown(cx, "activity-empty") && !shown(cx, "activity-outputs"));
    assert!(shown(cx, "activity-processes-words-npm run dev, 1m") && shown(cx, "activity-processes-count-1"));
    // Its subagent is on the Subagents line, not listed as a session of its own.
    assert!(shown(cx, "activity-subagents-words-1 at work") && shown(cx, "activity-subagents-count-1"));
    assert!(!shown(cx, "activity-wake-ups") && !shown(cx, "activity-sessions") && !shown(cx, "activity-session-ses_sub"));

    // A command opens what it prints in a tab of its own in the side panel, as the box reads it;
    // Activity stays open (only its button closes it).
    click(cx, "activity-processes");
    assert!(shown(cx, "activity-all-processes") && !shown(cx, "activity-subagents"), "the list in the lines' place");
    click(cx, "activity-process-sh_dev");
    assert!(shown(cx, "conversation-activity-popover"), "Activity stays open");
    let showing = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()));
    assert_eq!(showing, Some(kuvo::panel::Kind::Process { session: "ses_signup".into(), command: "sh_dev".into() }));
    assert!(shown(cx, "process-text"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/work/background/ses_signup/commands/sh_dev/output").len(), 1);
    // Stopped there, it says it ended, its last output kept.
    click(cx, "process-stop");
    assert_eq!(stand_in.stopped_commands(), vec!["sh_dev".to_owned()]);
    assert!(shown(cx, "process-text") && shown(cx, "process-note"));
    // (The bars read again, as their follow would hand them what the box says.)
    let bars = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    bars.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "activity-processes-none"));
    click(cx, "activity-list-processes-back");
    // Its line stays while the card is open, saying so: nothing under the pointer moves.
    assert!(shown(cx, "activity-processes-words-none running") && shown(cx, "activity-subagents"));

    // The Subagents line opens the side panel's Subagents tab, the conversation staying.
    click(cx, "activity-subagents");
    let showing = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()));
    assert_eq!(showing, Some(kuvo::panel::Kind::Subagents));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".into()), "the conversation stays");
    assert!(shown(cx, "conversation-activity-popover") && shown(cx, "subagent-ses_sub"), "Activity stays open");

    reopen_activity(cx);
    assert!(!shown(cx, "activity-processes") && shown(cx, "activity-subagents"), "opened again, what's empty has no line");
}

/// A coding agent's command its turn waits on (a long script run in the foreground), as the box
/// lists it while it runs: under Commands, with what it printed on click, and Stop there.
#[gpui::test]
fn a_command_running_in_the_foreground_is_listed_under_processes_and_stops_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background(
        "ses_signup",
        json!({ "commands": [{ "id": "shl_triage", "command": "bash scripts/triage.sh --all", "started": NOW - 200_000.0, "agents": true }], "subagents": [] }),
        &[("shl_triage", "checked 12 of 40 reports")],
    );
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    click(cx, "activity-processes");
    assert!(shown(cx, "activity-process-shl_triage"));
    click(cx, "activity-process-shl_triage");
    let showing = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()));
    assert_eq!(showing, Some(kuvo::panel::Kind::Process { session: "ses_signup".into(), command: "shl_triage".into() }));
    assert_eq!(stand_in.seen_at("GET", "kuvo/work/background/ses_signup/commands/shl_triage/output").len(), 1);
    click(cx, "process-stop");
    assert_eq!(stand_in.stopped_commands(), vec!["shl_triage".to_owned()]);
}

#[gpui::test]
fn empty_activity_opens_and_closes_from_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_recipes");
    let activity = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    let focus = activity.read_with(cx, |activity, cx| activity.focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    // One calm note, never section headings over nothing.
    assert!(shown(cx, "activity-empty"));
    for hidden in ["activity-outputs", "activity-sessions", "activity-subagents", "activity-side-chats", "activity-processes", "activity-wake-ups", "conversation-activity-running"] {
        assert!(!shown(cx, hidden), "{hidden}");
    }
    // (A column beside the chat: the button keeps the keyboard, and Enter closes it again.)
    assert!(cx.update(|window, _| focus.is_focused(window)));
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    assert!(!shown(cx, "conversation-activity-popover"));
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "conversation-activity-popover"));
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "conversation-activity-popover"));
}

#[gpui::test]
fn activity_lists_this_conversations_outputs_and_opens_the_recorded_version(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (session, id, name) in [("ses_signup", "art_000000000000000000000001", "report.md"), ("ses_recipes", "art_000000000000000000000002", "recipes.md")] {
        stand_in.add_output(session, json!({
            "id": id, "path": format!("/tmp/{name}"), "name": name, "kind": "document",
            "type": "text/markdown", "latest": { "n": 3 },
        }), b"# Report");
    }
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-outputs-words-report.md") && shown(cx, "activity-outputs-count-1"));
    click(cx, "activity-outputs");
    assert!(!shown(cx, "activity-empty") && !shown(cx, "activity-output-art_000000000000000000000002"));
    click(cx, "activity-output-art_000000000000000000000001");
    assert!(shown(cx, "activity-output-preview"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/artifacts/art_000000000000000000000001/versions/3").len(), 1);
    // Escape goes back to the files, then to the lines; the column stays.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "activity-all-outputs") && !shown(cx, "activity-output-preview"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "activity-lines") && !shown(cx, "activity-all-outputs"));
}

#[gpui::test]
fn a_deleted_file_without_a_last_copy_stays_listed_and_says_why(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_output("ses_signup", json!({
        "id": "art_went", "path": "/tmp/went.md", "name": "went.md", "kind": "document", "type": "text/markdown",
        "gone": 1_760_000_000., "latest": { "n": 1, "reason": "cleared" },
    }), b"");
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    click(cx, "activity-outputs");
    click(cx, "activity-output-art_went");
    assert!(shown(cx, "activity-preview-none") && !shown(cx, "activity-preview-failed"));
}

/// The button's dot says what's most pressing while the column is closed: something waits on you,
/// else something runs.
#[gpui::test]
fn the_activity_buttons_dot_says_something_waits_on_you_or_runs(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [{ "session": "ses_sub", "since": NOW, "title": "Check the other forms", "asking": true }] }), &[]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    assert!(shown(cx, "conversation-activity-waiting") && !shown(cx, "conversation-activity-running"));
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-subagents-words-1 waiting on you") && !shown(cx, "activity-processes"));
    assert!(!shown(cx, "conversation-activity-waiting"), "no dot on the button while its column shows it");
    let view = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());

    stand_in.set_background("ses_signup", json!({ "commands": [{ "id": "sh_1", "command": "sleep 180", "started": NOW }], "subagents": [] }), &[]);
    view.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    // (Opened again: a column read once, as tests read, keeps the subagents it read then.)
    reopen_activity(cx);
    assert!(shown(cx, "activity-processes") && !shown(cx, "conversation-activity-running"));
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "conversation-activity-running"), "closed, the dot says something runs");

    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [] }), &[]);
    view.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "conversation-activity-running") && !shown(cx, "conversation-activity-waiting"));
}

/// Its subagents on one line: the mark of each agent at work once, how many work, and how many
/// there are with those done; no row for each.
#[gpui::test]
fn subagents_show_in_one_row_with_their_marks_and_counts(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({
        "subagents": [
            { "session": "ses_sub", "since": NOW, "title": "Check the forms", "provider": "codex" },
            { "session": "ses_sub2", "since": NOW, "title": "Read the logs", "provider": "claude" },
        ],
    }), &[]);
    stand_in.set_subagents_done("ses_signup", (0..6).map(|ix| json!({
        "session": format!("ses_done{ix}"), "title": format!("Done {ix}"), "started": NOW - 9_000., "ended": NOW - 1_000.,
        "state": "finished", "provider": if ix % 2 == 0 { "claude" } else { "grok" }, "model": if ix % 2 == 0 { "Claude Sonnet 4.6" } else { "GPT-5.4" },
    })).collect());
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-subagents-words-2 at work") && shown(cx, "activity-subagents-count-8"), "who works, and all there are");
    assert!(shown(cx, "activity-subagents-mark-codex") && shown(cx, "activity-subagents-mark-claude"));
    assert!(!shown(cx, "activity-session-ses_sub") && !shown(cx, "activity-session-ses_done0"));
    assert!(!shown(cx, "activity-subagents-mark-grok"));
}

/// The card's Subagents line counts what the side panel's Subagents tab lists, from the one list its
/// box keeps, never Activity's other rows (#5601: a bot's card said "3 working", its other
/// sessions' subagents, while the tab said "Active · 0"). The same while its box hasn't said yet
/// that it has that list, as while it starts again after an update.
#[gpui::test]
fn the_cards_subagents_are_the_side_panels_and_no_others(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::subagents::SUBAGENTS]);
    // Activity has subagents at work under its bot's other sessions; none are this conversation's.
    let others: Vec<_> = ["ses_w1sub", "ses_w2sub", "ses_w3sub"].iter().map(|id| json!({
        "session": id, "title": "Review the change", "state": "working", "subagent": true, "provider": "claude",
    })).collect();
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [], "activity": { "working": 3, "asking": 0, "sessions": others } }), &[]);
    stand_in.set_subagents_done("ses_signup", vec![json!({
        "session": "ses_done", "title": "Read the logs", "started": NOW - 9_000., "ended": NOW - 1_000., "state": "finished", "provider": "claude",
    })]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-subagents-words-all done") && shown(cx, "activity-subagents-count-1"), "the one done, as the tab lists it, and none at work");
    click(cx, "activity-subagents");
    assert!(shown(cx, "subagent-ses_done") && !shown(cx, "subagent-ses_w1sub"), "the tab lists the same");
}

/// Any conversation's own wake-ups and checks are on one line (#5157), the next wake-up by name and
/// all of them counted; its list says when each comes and how often, the next first.
#[gpui::test]
fn activity_says_the_next_wake_up_and_lists_them_all(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_session_wakes("ses_signup",
        vec![
            json!({ "id": "report", "due": NOW / 1000. + 7200., "every": "1h", "summary": "Write the report", "cancelKey": "report" }),
            json!({ "id": "deploy", "due": NOW / 1000. + 600., "summary": "Check the deploy", "cancelKey": "deploy" }),
        ],
        vec![json!({ "letters": "ci", "next": NOW / 1000. + 300., "every": "5m", "summary": "Watch the build" })]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-wake-ups-words-in 10m, Check the deploy"), "the next wake-up, though a check looks sooner");
    assert!(shown(cx, "activity-wake-ups-count-3"));
    click(cx, "activity-wake-ups");
    assert!(shown(cx, "wake-deploy-value-in 10m") && shown(cx, "wake-report-value-in 2h") && shown(cx, "watch-ci-value-in 5m"));
    let top = |cx: &mut VisualTestContext, row: &str| bounds(cx, row).unwrap().top();
    assert!(top(cx, "wake-deploy") < top(cx, "wake-report") && top(cx, "wake-report") < top(cx, "watch-ci"), "the next first, then the checks");
}

/// With nothing of a kind, its section isn't there.
#[gpui::test]
fn activity_has_no_pictures_or_wake_ups_section_with_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-processes"));
    assert!(!shown(cx, "activity-pictures") && !shown(cx, "activity-wake-ups"));
}

#[gpui::test]
fn a_bots_conversation_shows_its_sessions_and_wake_schedule(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_wakes("bot_mira", vec![json!({
        "id": "build", "due": NOW / 1000. + 180., "summary": "Review the build", "cancelKey": "build"
    })], vec![]);
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions") && shown(cx, "activity-wake-ups") && shown(cx, "activity-wake-ups-words-in 3m, Review the build"));
    // Bot-started sessions show their own agent/provider mark, not the bot's face.
    assert!(shown(cx, "activity-row-avatar-ses_signup-claude"));
    assert!(!shown(cx, "activity-row-avatar-ses_signup-bot-bot_mira"));
    assert!(shown(cx, "activity-session-ses_cms"));
    click(cx, "activity-session-ses_cms");
    assert_eq!(workspace.read_with(cx, |workspace, _| (workspace.area(), workspace.opened().map(str::to_owned))), (Area::Sessions, Some("ses_cms".into())));
}

/// A bot's conversation's dot is its own work alone, as its box says (#5606): the sessions the bot
/// started are at work on their own rows in its Activity and put no dot on its button; a command
/// its conversation left running does.
#[gpui::test]
fn a_bots_dot_is_its_own_work_not_the_sessions_it_started(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let work = |session: &str, title: &str| json!({ "session": session, "title": title, "folder": WEBSITE, "startedBy": "bot_mira", "depth": 1, "state": "working", "started": NOW - 60_000. });
    stand_in.set_bot_work("bot_mira", vec![work("ses_signup", "Fix the sign-up form"), work("ses_cms", "Move the blog to the new CMS")]);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    assert!(!shown(cx, "conversation-activity-running"), "its sessions at work aren't its own work");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-session-ses_signup") && shown(cx, "activity-session-ses_cms"), "they're on their own rows");
    click(cx, "conversation-activity-button");

    stand_in.set_background("ses_mira", json!({ "commands": [{ "id": "sh_1", "command": "npm run dev", "started": NOW }], "subagents": [] }), &[]);
    let view = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).bars().clone());
    view.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "conversation-activity-running"), "a command it left running is");
}

#[gpui::test]
fn a_bots_sessions_show_their_agents_marks_and_stop_all_under_the_pointer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_work(
        "bot_mira",
        vec![
            json!({
                "session": "ses_signup", "title": "Fix the sign-up form",
                "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
                "depth": 1, "state": "working", "started": NOW - 60_000., "tokens": 12_000,
                "provider": "claude", "model": { "providerID": "auto", "id": "gpt-5.4" }
            }),
            json!({
                "session": "ses_cms", "title": "Move the blog to the new CMS",
                "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
                "depth": 1, "state": "asking", "started": NOW - 120_000., "tokens": 18_000,
                "asks": "Wants to run a command",
                "provider": "codex", "model": { "providerID": "codex-cli", "id": "gpt-5.4" }
            }),
            json!({
                "session": "ses_gem", "title": "Audit onboarding spacing",
                "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
                "depth": 1, "state": "working", "started": NOW - 30_000., "tokens": 9_000,
                "provider": "google", "model": { "providerID": "google", "id": "gemini-3-pro" }
            }),
            json!({
                "session": "ses_ag", "title": "Verify antigravity flow",
                "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
                "depth": 1, "state": "working", "started": NOW - 20_000., "tokens": 6_000,
                "provider": "antigravity", "model": { "providerID": "antigravity", "id": "gemini-3.1-pro" }
            }),
            json!({
                "session": "ses_grok", "title": "Check rate limits",
                "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
                "depth": 1, "state": "working", "started": NOW - 10_000., "tokens": 4_000,
                "provider": "grok", "model": { "providerID": "grok-cli", "id": "grok-4" }
            }),
            json!({
                "session": "ses_dark", "title": "Dark mode for settings",
                "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
                "depth": 1, "state": "finished", "started": NOW - 3_600_000., "tokens": 22_000,
                "provider": "codex", "model": { "providerID": "codex-cli", "id": "gpt-5.4" }
            }),
        ],
    );
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");

    for (session, service) in [
        ("ses_signup", "claude"),
        ("ses_cms", "codex"),
        ("ses_gem", "google"),
        ("ses_ag", "antigravity"),
        ("ses_grok", "grok"),
    ] {
        assert!(
            shown(cx, &format!("activity-row-avatar-{session}-{service}")),
            "expected {service} icon for {session}"
        );
        assert!(
            !shown(cx, &format!("activity-row-avatar-{session}-bot-bot_mira")),
            "did not expect bot face for {session}"
        );
    }

    // What waits on you first; the one that finished is only in the number.
    let top = |cx: &mut VisualTestContext, session: &str| bounds(cx, &format!("activity-session-{session}")).unwrap().top();
    assert!(top(cx, "ses_cms") < top(cx, "ses_signup"));
    assert!(!shown(cx, "activity-session-ses_dark") && shown(cx, "activity-sessions-count-6"));

    // Stop All takes the number's place under the pointer, whole.
    assert!(!shown(cx, "activity-stop-all"));
    let line = point_at(cx, "activity-sessions");
    let stop_all = bounds(cx, "activity-stop-all").expect("Stop All button");
    assert!(!shown(cx, "activity-sessions-count-6"));
    assert!(stop_all.left() > line.center().x && stop_all.right() <= line.right() && stop_all.top() >= line.top() && stop_all.bottom() <= line.bottom(), "in its line: {stop_all:?} {line:?}");
    assert!(stop_all.size.width >= px(52.), "its whole label: {stop_all:?}");
}

/// Stop All stops them where they are: each row stays, quieter, until the card is opened again, and
/// the list still has every one that ended.
#[gpui::test]
fn stop_all_leaves_the_stopped_sessions_in_place_and_openable(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    let row = bounds(cx, "activity-session-ses_signup").expect("one at work");
    assert!(!shown(cx, "activity-session-ses_dark"), "what finished is in the list, not here");
    point_at(cx, "activity-sessions");
    click(cx, "activity-stop-all");
    assert!(shown(cx, "activity-lines"), "stopping them doesn't open their list");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bots/bot_mira/stop-all").len(), 1);
    assert!(!shown(cx, "activity-stop-all"));
    assert_eq!(bounds(cx, "activity-session-ses_signup"), Some(row), "its row hasn't moved");
    assert!(shown(cx, "activity-session-ses_signup-value-stopped"));

    click(cx, "activity-sessions");
    assert!(shown(cx, "activity-all-sessions") && shown(cx, "activity-session-ses_signup") && shown(cx, "activity-session-ses_dark"));
    click(cx, "activity-session-ses_dark");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_dark"));
}

#[gpui::test]
fn a_git_backed_output_labels_the_current_file(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_output("ses_signup", json!({
        "id": "art_000000000000000000000001",
        "path": format!("{WEBSITE}/src/components/SignupForm.tsx"),
        "name": "SignupForm.tsx", "kind": "code", "type": "text/plain",
        "latest": { "n": 3, "reason": "git" },
    }), &[]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    click(cx, "activity-outputs");
    click(cx, "activity-output-art_000000000000000000000001");
    assert!(shown(cx, "activity-current-file"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/file/text").len(), 1);
}

#[gpui::test]
fn files_and_pictures_have_a_line_each_with_three_pictures_under_theirs(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    // 1x1 PNG bytes so thumbnail decoding succeeds via the existing artifact_bytes route.
    let png = {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([10, 122, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    for i in 1..=5 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("art_img_{i:024}"),
            "path": format!("/tmp/shot-{i}.png"),
            "name": format!("shot-{i}.png"),
            "kind": "image", "type": "image/png",
            "latest": { "n": 1 },
        }), &png);
    }
    for i in 1..=5 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("art_doc_{i:024}"),
            "path": format!("/tmp/report-{i}.md"),
            "name": format!("report-{i}.md"),
            "kind": "document", "type": "text/markdown",
            "latest": { "n": 1 },
        }), b"# Report");
    }

    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");

    let button = bounds(cx, "conversation-activity-button").unwrap();
    let column = bounds(cx, "conversation-activity-popover").unwrap();
    assert!(column.left() >= button.right() || column.top() >= button.bottom(), "the column never covers its own button");

    // The latest three pictures share the row's width, whatever their number.
    let strip = bounds(cx, "activity-media-strip").expect("a row of pictures");
    let tiles: Vec<_> = (1..=5).filter_map(|i| bounds(cx, &format!("activity-output-art_img_{i:024}"))).collect();
    assert_eq!(tiles.len(), 3);
    assert!(tiles.iter().all(|tile| tile.top() == tiles[0].top() && tile.size.height == tiles[0].size.height && (tile.size.width - tiles[0].size.width).abs() < px(1.) && tile.left() >= strip.left() && tile.right() <= strip.right()), "{tiles:?} in {strip:?}");
    assert!(shown(cx, "activity-pictures-count-5"));

    // The files are one line: the newest by name, and how many.
    assert!(shown(cx, "activity-outputs-words-report-1.md") && shown(cx, "activity-outputs-count-5"));
    assert!(!shown(cx, &format!("activity-output-art_doc_{:024}", 1)));

    // Only the pictures drawn have their small copies read.
    assert_eq!(stand_in.seen_at("GET", &format!("kuvo/artifacts/art_img_{:024}/versions/1", 1)).len(), 1);
    assert_eq!(stand_in.seen_at("GET", &format!("kuvo/artifacts/art_img_{:024}/versions/1", 5)).len(), 0);

    // Each opens its own list, files without the pictures and pictures without the files.
    click(cx, "activity-outputs");
    assert!(shown(cx, "activity-all-outputs") && shown(cx, &format!("activity-output-art_doc_{:024}", 5)) && !shown(cx, &format!("activity-output-art_img_{:024}", 1)));
    click(cx, "activity-list-outputs-back");
    assert!(shown(cx, "activity-media-strip") && !shown(cx, "activity-all-outputs"));
    click(cx, "activity-pictures");
    assert!(shown(cx, "activity-images-grid") && shown(cx, &format!("activity-output-art_img_{:024}", 5)) && !shown(cx, &format!("activity-output-art_doc_{:024}", 1)));
}

/// How the box words the outputs' computers: this one and the Mac Studio answered (the box has
/// words for it too), lokum didn't.
fn lokum_didnt_answer(stand_in: &StandIn, session: &str) {
    stand_in.set_output_computers(session, json!([
        { "id": "key_here", "name": "MacBook Pro", "here": true, "state": "here" },
        { "id": "key_studio", "name": "Mac Studio", "state": "there", "message": STUDIO_SAID },
        { "id": "key_lokum", "name": "lokum", "state": "away", "message": LOKUM_AWAY },
    ]));
}

const LOKUM_AWAY: &str = "lokum didn’t answer, so its outputs aren’t included.";
const STUDIO_SAID: &str = "Mac Studio answered with only part of its outputs.";

/// A computer that didn't answer, or runs an older Kuvo, adds no words to the card or to their list:
/// what the others made shows as it is (#5380: "mini-local needs a newer version of Kuvo to show its
/// outputs here." and "lokum-tailscale's outputs couldn't be read…" ended the section).
#[gpui::test]
fn outputs_say_nothing_of_a_computer_that_didnt_answer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for i in 1..=5 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("art_doc_{i:024}"), "path": format!("/tmp/report-{i}.md"), "name": format!("report-{i}.md"),
            "kind": "document", "type": "text/markdown", "latest": { "n": 1 },
        }), b"# Report");
    }
    lokum_didnt_answer(&stand_in, "ses_signup");
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-outputs-words-report-1.md"));
    for said in [LOKUM_AWAY, STUDIO_SAID] {
        assert!(!shown(cx, &format!("activity-outputs-note-{said}")));
    }
    click(cx, "activity-outputs");
    assert!(shown(cx, "activity-all-outputs") && !shown(cx, &format!("activity-outputs-note-{LOKUM_AWAY}")));
}

#[gpui::test]
fn with_nothing_listed_and_a_computer_away_the_outputs_show_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    lokum_didnt_answer(&stand_in, "ses_signup");
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    // No line for a computer's words: nothing was made that can be shown.
    assert!(!shown(cx, "activity-outputs") && !shown(cx, &format!("activity-outputs-note-{LOKUM_AWAY}")));
}

#[gpui::test]
fn a_pictures_whole_name_is_in_its_tooltip(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(4, 4, image::Rgb([10, 122, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    stand_in.add_output("ses_signup", json!({
        "id": "art_img_1", "path": "/tmp/screens-insights-overview-light.png", "name": "screens-insights-overview-light.png",
        "kind": "image", "type": "image/png", "latest": { "n": 1 },
    }), png.get_ref());
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    point_at(cx, "activity-output-art_img_1");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "tooltip-screens-insights-overview-light.png"));
}

#[gpui::test]
fn the_pictures_and_files_lists_hold_their_own_and_a_picture_opens_the_viewer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let png = {
        let img = image::RgbImage::from_pixel(1280, 640, image::Rgb([32, 140, 240]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    for i in 1..=5 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("art_img_{i:024}"),
            "path": format!("/tmp/chart-{i}.png"),
            "name": format!("chart-{i}.png"),
            "kind": "image", "type": "image/png", "shelf": "images",
            "latest": { "n": 1 },
        }), &png);
    }
    for i in 1..=5 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("art_doc_{i:024}"),
            "path": format!("/tmp/notes-{i}.md"),
            "name": format!("notes-{i}.md"),
            "kind": "document", "type": "text/markdown", "shelf": "docs",
            "latest": { "n": 1 },
        }), b"# Notes");
    }
    stand_in.add_output("ses_signup", json!({
        "id": "art_csv_000000000000000000000001",
        "path": "/tmp/metrics.csv",
        "name": "metrics.csv",
        "kind": "document", "type": "text/csv", "shelf": "data",
        "latest": { "n": 1 },
    }), b"a,b\n1,2\n");

    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");

    click(cx, "activity-pictures");
    assert!(shown(cx, "activity-all-pictures") && shown(cx, "activity-output-art_img_000000000000000000000005"));
    assert!(!shown(cx, "activity-output-art_doc_000000000000000000000001") && !shown(cx, "activity-output-art_csv_000000000000000000000001"));

    // Clicking an image in the grid opens the unified Stage viewer over the window.
    click(cx, "activity-output-art_img_000000000000000000000002");
    assert!(shown(cx, "picture-viewer") && shown(cx, "picture-next") && shown(cx, "picture-prev"));
    assert!(shown(cx, "picture-dimensions-1280x640"), "Stage shows the original instead of the resized thumbnail");
    click(cx, "picture-next");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "picture-viewer"));

    // Everything that's no picture is a file.
    reopen_activity(cx);
    click(cx, "activity-outputs");
    assert!(shown(cx, "activity-output-art_doc_000000000000000000000005") && shown(cx, "activity-output-art_csv_000000000000000000000001"));
    assert!(!shown(cx, "activity-output-art_img_000000000000000000000001"));

    // Back at the lines, a picture there opens it too.
    click(cx, "activity-list-outputs-back");
    click(cx, "activity-output-art_img_000000000000000000000001");
    assert!(shown(cx, "picture-viewer"));
    click(cx, "picture-close");
    assert!(!shown(cx, "picture-viewer"));
}

/// #5510: the Activity panel never headlines "Last known activity", live or when a read of what
/// runs fails (the box away for a moment): its sections stay as they were, with no line over them.
#[gpui::test]
fn the_activity_panel_has_no_last_known_activity_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "activity-last-known"), "live");
    stand_in.set_down(true);
    let bars = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).bars().clone());
    bars.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-last-known"), "with its box away");
    assert!(shown(cx, "activity-sessions") && shown(cx, "activity-session-ses_signup"), "what it said last stays");
    assert!(shown(cx, "activity-away-Can’t be reached, as last heard"), "and the foot says that's what it is");
}

/// Cancelling a wake-up asks in its own row, where it was clicked, and does nothing until it's
/// answered; a check is stopped the same way.
#[gpui::test]
fn cancelling_a_wake_up_asks_in_its_own_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_wakes(
        "bot_mira",
        vec![json!({ "id": "wk_1", "due": NOW / 1000. + 600., "summary": "Send morning briefing", "cancelKey": "wk_1" })],
        vec![json!({ "letters": "ci", "next": NOW / 1000. + 180., "every": "5m", "summary": "Check CI status" })],
    );
    let (_, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    click(cx, "activity-wake-ups");
    assert!(!shown(cx, "wake-wk_1-cancel"), "nothing to cancel until you point at it");
    let row = point_at(cx, "wake-wk_1");
    click(cx, "wake-wk_1-cancel");
    let question = bounds(cx, "wake-wk_1-go").expect("asked");
    assert!(question.top() >= row.top() && question.top() < row.bottom(), "in its own row: {question:?} {row:?}");
    let sent = |stand_in: &StandIn| stand_in.seen_at("POST", "kuvo/wakes/ses_mira/cancel").into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>();
    assert!(sent(&stand_in).is_empty());
    click(cx, "wake-wk_1-keep");
    assert!(shown(cx, "wake-wk_1-title") && !shown(cx, "wake-wk_1-go") && sent(&stand_in).is_empty());

    point_at(cx, "wake-wk_1");
    click(cx, "wake-wk_1-cancel");
    click(cx, "wake-wk_1-go");
    assert_eq!(sent(&stand_in), [json!({ "wake": "wk_1" })]);
    assert!(!shown(cx, "wake-wk_1") && shown(cx, "watch-ci"), "gone from the list, which stays open");
    point_at(cx, "watch-ci");
    click(cx, "watch-ci-cancel");
    click(cx, "watch-ci-go");
    assert_eq!(sent(&stand_in)[1], json!({ "watch": "ci" }));
}

fn paused_check(letters: &str, summary: &str, check: &str) -> serde_json::Value {
    json!({ "letters": letters, "every": "1h", "summary": summary, "check": check, "waits": { "words": "Paused until you allow it", "allow": {
        "question": "Let this check run every hour?", "about": format!("{summary}. This bot asks before it runs commands."), "check": check,
    } } })
}

/// A check that waits says so in its row and in Activity's line, and runs only once the person
/// has seen the whole command and allowed it: each for itself.
#[gpui::test]
fn a_paused_check_is_allowed_in_its_own_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let long = format!("gh run list --json {}", "conclusion,".repeat(120));
    stand_in.set_bot_wakes("bot_mira", vec![], vec![
        paused_check("build", "Tell when the build breaks", &long),
        paused_check("disk", "Watch free disk space", "df -h /"),
        json!({ "letters": "keys", "every": "1d", "summary": "Watch the certificate", "waits": { "words": "Your permissions don’t let it run" } }),
    ]);
    let (_, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-wake-ups-words-2 checks wait for your OK"));
    click(cx, "activity-wake-ups");
    assert!(shown(cx, "watch-build-allow") && shown(cx, "watch-disk-allow"), "offered without pointing at it");
    assert!(shown(cx, "watch-keys") && !shown(cx, "watch-keys-allow"), "what the permissions refuse isn't theirs to allow here");
    let sent = |stand_in: &StandIn| stand_in.seen_at("POST", "kuvo/wakes/ses_mira/allow").into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>();

    click(cx, "watch-build-allow");
    let (question, command) = (bounds(cx, "watch-build").expect("asked"), bounds(cx, "watch-build-command").expect("the command"));
    assert!(command.left() >= question.left() && command.right() <= question.right() && command.size.height > px(200.), "whole, and within its row: {command:?} {question:?}");
    assert!(sent(&stand_in).is_empty());
    click_scrolled(cx, "watch-disk-allow");
    assert!(shown(cx, "watch-disk-command") && !shown(cx, "watch-build-command"), "one question at a time");
    click(cx, "watch-disk-keep");
    assert!(!shown(cx, "watch-disk-command") && sent(&stand_in).is_empty());

    click(cx, "watch-disk-allow");
    click(cx, "watch-disk-go");
    assert_eq!(sent(&stand_in), [json!({ "watch": "disk", "check": "df -h /" })]);
    assert!(shown(cx, "watch-disk") && !shown(cx, "watch-disk-allow") && shown(cx, "watch-build-allow"), "only that one runs now");
}

/// One that couldn't be allowed is still paused, and the list says why.
#[gpui::test]
fn a_check_that_couldnt_be_allowed_stays_paused(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_wakes("bot_mira", vec![], vec![paused_check("disk", "Watch free disk space", "df -h /")]);
    let (_, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    click(cx, "activity-wake-ups");
    click(cx, "watch-disk-allow");
    stand_in.set_down(true);
    click(cx, "watch-disk-go");
    assert!(shown(cx, "activity-cancel-failure") && shown(cx, "watch-disk-title") && !shown(cx, "watch-disk-go"));
}

/// One that wasn't cancelled is still planned, and the list says so.
#[gpui::test]
fn a_wake_up_that_couldnt_be_cancelled_stays_and_says_why(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_wakes("bot_mira", vec![json!({ "id": "wk_1", "due": NOW / 1000. + 600., "summary": "Send morning briefing", "cancelKey": "wk_1" })], vec![]);
    let (_, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    click(cx, "activity-wake-ups");
    point_at(cx, "wake-wk_1");
    click(cx, "wake-wk_1-cancel");
    stand_in.set_down(true);
    click(cx, "wake-wk_1-go");
    assert!(shown(cx, "activity-cancel-failure") && shown(cx, "wake-wk_1-title"));
}

#[gpui::test]
fn stage_viewer_opens_from_composer_attachments_and_side_panel_images(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let png = {
        let img = image::RgbImage::from_pixel(12, 12, image::Rgb([220, 80, 60]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let tmp = std::env::temp_dir().join("kuvo-stage-attach-test.png");
    std::fs::write(&tmp, &png).unwrap();

    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");

    // 1. Composer attachment thumbnail opens Stage viewer.
    workspace.update_in(cx, |workspace, _, cx| {
        let composer = workspace.conversation().unwrap().read(cx).composer().clone();
        composer.update(cx, |composer, cx| composer.attach([tmp.clone()], cx));
    });
    cx.run_until_parked();
    assert!(shown(cx, "attached-0"));
    click(cx, "attached-0");
    assert!(shown(cx, "picture-viewer"));
    click(cx, "picture-close");
    assert!(!shown(cx, "picture-viewer"));
    let _ = std::fs::remove_file(&tmp);

    // 2. Files side panel image opens Stage viewer via "View Image".
    stand_in.put_file(&format!("{WEBSITE}/public/favicon.png"), png);
    cx.simulate_keystrokes("secondary-alt-f");
    cx.run_until_parked();
    click(cx, &format!("tree-{WEBSITE}/public"));
    click(cx, &format!("tree-{WEBSITE}/public/favicon.png"));
    assert!(shown(cx, "files-open-image"));
    click(cx, "files-open-image");
    assert!(shown(cx, "picture-viewer"));
    click(cx, "picture-close");
    assert!(!shown(cx, "picture-viewer"));

    // 3. Changes side panel binary image opens Stage viewer via "View Image".
    stand_in.set_git_files(
        WEBSITE,
        vec![json!({ "path": "public/favicon.png", "group": "unstaged", "status": "modified", "scope": "unstaged" })],
    );
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let changes = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap());
    changes.update(cx, |view, cx| view.take(client.git_files(WEBSITE), cx));
    cx.run_until_parked();
    // (The first file shows open, under its header.)
    assert!(shown(cx, "changes-open-image"));
    click(cx, "changes-open-image");
    assert!(shown(cx, "picture-viewer"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "picture-viewer"));
}

/// The Stage viewer covers the whole window, title bar included: its name pill is centred, clear of
/// the window's own buttons at the top left (the user's beta.37: they sat over "Outputs"), and Esc
/// still closes it, with no key label beside its close button.
#[gpui::test]
fn stage_viewer_leaves_room_for_the_window_buttons_and_esc_closes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let png = {
        let img = image::RgbImage::from_pixel(12, 12, image::Rgb([60, 80, 220]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("stage-inset.png");
    std::fs::write(&path, &png).unwrap();
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    workspace.update_in(cx, |workspace, _, cx| {
        let composer = workspace.conversation().unwrap().read(cx).composer().clone();
        composer.update(cx, |composer, cx| composer.attach([path.clone()], cx));
    });
    cx.run_until_parked();
    click(cx, "attached-0");
    let pill = bounds(cx, "picture-identity-pill").expect("the viewer's name pill");
    assert!(pill.origin.x >= px(kuvo::title_bar::LIGHTS), "starts at {:?}, under the window's buttons", pill.origin.x);
    // Centred over the picture, as Preview titles it (#948): its middle is the window's.
    let middle = pill.origin.x + pill.size.width / 2.;
    assert!((f32::from(middle) - 640.).abs() <= 1., "its middle is at {middle:?}, not the window's");
    let close = bounds(cx, "picture-close").expect("its close button");
    assert_eq!(close.size.width, close.size.height, "a plain round close button, no Esc label");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "picture-viewer"));
}

#[gpui::test]
fn the_line_over_the_context_is_as_wide_as_its_bar(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    stand_in.set_context("ses_signup", json!({ "used": 382_000, "window": 1_000_000 }));
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    let (bar, line) = (bounds(cx, "activity-context-muted").unwrap(), bounds(cx, "activity-divider").unwrap());
    assert_eq!((line.left(), line.size.width), (bar.left(), bar.size.width));
}

/// Activity says how full the conversation's context is, in its box's numbers: used of the model's
/// window, a mark where the box's "Summarize long conversations at" setting summarizes it, and,
/// near there, that it will.
#[gpui::test]
fn activity_shows_the_boxs_context_with_its_summarize_mark(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_context("ses_signup", json!({ "used": 382_000, "window": 1_000_000, "summarizeAt": 400_000 }));
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "summary-change"), "older computers offer no control");
    assert!(shown(cx, "activity-context-percent-warning-382k of 1M"));
    let bar = bounds(cx, "activity-context-muted").unwrap();
    let mark = bounds(cx, "activity-context-pause-mark").unwrap();
    let at = (mark.center().x - bar.left()) / bar.size.width;
    assert!((at - 0.4).abs() < 0.01, "the mark sits at 400k of 1M, not {at}");
    assert!(shown(cx, "activity-context-words-summarizes soon"), "382k is near 400k");

    // Read again as it's opened: far from the mark, it says where that is.
    click(cx, "conversation-activity-button");
    stand_in.set_context("ses_signup", json!({ "used": 12_000, "window": 1_000_000, "summarizeAt": 400_000 }));
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-context-percent-plain-12k of 1M") && shown(cx, "activity-context-words-summarizes at 400k"));
}

#[gpui::test]
fn activity_summarize_hides_a_stale_mark_and_cancels_without_writing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_context("ses_signup", json!({"used":119481,"window":258400,"summarizeAt":245000}));
    stand_in.set_summarize("ses_signup", json!({
        "kind":"text", "label":"Summarize at", "suffix":"k", "value":"240", "placeholder":"400k",
        "line":"Summarizes at 240k or sooner", "source":"This conversation", "can":true,
        "canFollow":true, "followTitle":"Follow Settings", "effective":null
    }));
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "summary-Summarizes at 240k or sooner"));
    assert!(!shown(cx, "activity-context-pause-mark"));
    click(cx, "summary-change");
    cx.simulate_input("100");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "summary-Summarizes at 240k or sooner"));
    assert!(stand_in.seen_at("PATCH", "kuvo/agents/api/session/ses_signup/summarize").is_empty());
}

#[gpui::test]
fn activity_summarize_changes_just_this_conversation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let mini = stand_in.peer_box("key_devbox").unwrap();
    mini.set_computer_name("Mini");
    let session = "ses_releases";
    let route = "kuvo/agents/api/session/ses_releases/summarize";
    let inherited = json!({
        "kind":"text", "label":"Summarize at", "suffix":"k", "value":"", "placeholder":"400k",
        "line":"400k exceeds model limit", "source":"Sessions and chats", "can":true,
        "canFollow":false, "followTitle":"Follow Settings", "effective":null
    });
    let context = json!({"used":196000, "window":258400});
    mini.set_summarize(session, inherited.clone());
    mini.set_context(session, context.clone());
    mini.summary_reply(session, "", json!({"id":session, "summarize":inherited, "context":context}));
    mini.summary_reply(session, "20", json!({"message":"Enter 50k or more."}));
    mini.summary_reply(session, "150", json!({"id":session, "context":{"used":196000,"window":258400,"summarizeAt":150000},
        "summarize":{"kind":"text","label":"Summarize at","suffix":"k","value":"150","placeholder":"400k",
        "line":"Summarizes at 150k","can":true,"canFollow":true,"followTitle":"Follow Settings","effective":150000}
    }));
    mini.summary_reply(session, "200", json!({"id":session, "context":{"used":196000,"window":258400,"summarizeAt":200000},
        "summarize":{"kind":"text","label":"Summarize at","suffix":"k","value":"200","placeholder":"400k",
        "line":"Summarizes at 200k","source":"This conversation","can":true,"canFollow":true,"followTitle":"Follow Settings","effective":200000}
    }));
    let (_, cx) = conversation(cx, &stand_in, session);
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-context-percent-plain-196k of 258k"));
    assert!(shown(cx, "summary-400k exceeds model limit"));
    assert!(!shown(cx, "activity-context-pause-mark") && !shown(cx, "summary-reset"));
    click(cx, "summary-change");
    cx.simulate_input("20");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "summary-save") && shown(cx, "activity-summarize-failure"));
    // Append to the refused number in place.
    cx.simulate_input("0");
    click(cx, "summary-save");
    assert!(!shown(cx, "activity-summarize-failure"));
    assert!(!shown(cx, "summary-change"));
    reopen_activity(cx);
    let bar = bounds(cx, "activity-context-pause").unwrap();
    let target = gpui::point(bar.left() + bar.size.width * 0.58, bar.center().y);
    cx.simulate_mouse_down(bar.center(), gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_move(target, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "activity-context-words-summarize at 150k"), "said as it's dragged");
    assert_eq!(mini.seen_at("PATCH", route).len(), 2);
    cx.simulate_mouse_up(target, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(mini.seen_at("PATCH", route)[2].body.as_ref().unwrap()["value"], "150");
    cx.simulate_mouse_down(bar.center(), gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(bar.center(), gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(stand_in.seen_at("PATCH", route).is_empty());
    assert_eq!(mini.seen_at("PATCH", route).len(), 4);
    for computer in [&stand_in, &mini] {
        assert!(computer.seen_at("PATCH", "kuvo/settings/conversations").is_empty());
    }
    assert!(shown(cx, "summary-400k exceeds model limit"));
    assert!(!shown(cx, "activity-context-pause-mark") && !shown(cx, "summary-reset"));
}

/// Four documents it made, as the box lists them (more than its overview shows).
fn made(stand_in: &StandIn) {
    for i in 1..=4 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("art_doc_{i:024}"), "path": format!("/tmp/report-{i}.md"), "name": format!("report-{i}.md"),
            "kind": "document", "type": "text/markdown", "latest": { "n": 1 },
        }), b"# Report");
    }
}

/// The Sessions line says what matters first (waiting on you, failed, at work), and the rows under
/// it stand in that order, five at most; what finished or was stopped is only in the number.
#[gpui::test]
fn the_sessions_line_and_rows_say_first_what_needs_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let work = |session: &str, title: &str, state: &str| json!({
        "session": session, "title": title, "folder": WEBSITE, "project": WEBSITE, "startedBy": "bot_mira",
        "depth": 1, "state": state, "started": NOW - 60_000., "tokens": 1_000,
        "provider": "claude", "model": { "providerID": "claude-code@work", "id": "claude-opus-4-6" }
    });
    stand_in.set_bot_work("bot_mira", vec![
        work("ses_signup", "Fix the sign-up form", "working"),
        work("ses_gem", "Audit onboarding spacing", "working"),
        work("ses_grok", "Check rate limits", "working"),
        work("ses_cms", "Move the blog to the new CMS", "asking"),
        work("ses_dark", "Dark mode for settings", "finished"),
        work("ses_fail", "Port the limits view", "failed"),
        work("ses_stop", "Say when the bot is busy", "stopped"),
    ]);
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-words-1 waiting on you, 1 failed, 3 at work") && shown(cx, "activity-sessions-count-7"));
    let tops: Vec<_> = ["ses_cms", "ses_fail", "ses_signup", "ses_gem", "ses_grok"].iter().map(|id| bounds(cx, &format!("activity-session-{id}")).unwrap().top()).collect();
    assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
    assert!(shown(cx, "activity-session-ses_fail-value-failed"));
    assert!(!shown(cx, "activity-session-ses_dark") && !shown(cx, "activity-session-ses_stop"));
}

/// Sessions at work on a computer that can't be reached now haven't ended: they stay on their rows,
/// away, counted and told apart from those at work, and the foot says which computer (they used to
/// go, as if they had finished).
#[gpui::test]
fn sessions_on_a_computer_out_of_reach_stay_as_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let row = |id: &str, title: &str| json!({ "session": id, "title": title, "state": "working", "provider": "claude" });
    let mut away = row("ses_far", "Ask before it closes the app");
    away["computer"] = json!("key_devbox");
    away["lastSeen"] = json!(NOW - 7_200_000.);
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [], "activity": {
        "working": 1, "asking": 0, "sessions": [row("ses_near", "Fix the form")], "lastSeenSessions": [away], "awayWords": "devbox last seen 2h ago",
    } }), &[]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-words-1 at work, 1 away") && shown(cx, "activity-sessions-count-2"));
    assert!(shown(cx, "activity-session-ses_far-value-away") && shown(cx, "activity-away-devbox last seen 2h ago"));
    point_at(cx, "activity-session-ses_far");
    assert!(!shown(cx, "activity-stop-ses_far"), "it can't be stopped from here");
    click(cx, "activity-sessions");
    assert!(shown(cx, "activity-session-ses_far-value-away"), "in the list too");
}

/// Activity is a column of its own right of the chat, as Codex's: its header button opens it, the
/// chat narrows (never covered), and it holds one floating card at its top with no tab bar, tab,
/// `+` or ×. Clicks, typing, Escape and scrolling in the chat leave it open; only its button closes
/// it, for the window. The side panel is apart: its own button opens it at the far right, beside
/// the column, and its tabs never hold Activity.
#[gpui::test]
fn activity_is_its_own_column_right_of_the_chat_not_a_side_panel_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    cx.simulate_resize(size(px(1600.), px(1000.)));
    cx.run_until_parked();
    let before = bounds(cx, "workspace-content").unwrap();
    assert!(!shown(cx, "conversation-activity-open"));
    click(cx, "conversation-activity-button");
    let column = bounds(cx, "activity-column").expect("Activity opens as a column of its own");
    assert!(shown(cx, "conversation-activity-open"), "its button shows pressed while it's open");
    let card = bounds(cx, "conversation-activity-popover").unwrap();
    let chat = bounds(cx, "workspace-content").unwrap();
    assert!(chat.size.width < before.size.width, "the chat narrows: {before:?} to {chat:?}");
    assert!(column.left() >= chat.right(), "right of the chat, not over it: {chat:?} {column:?}");
    assert!(card.left() >= column.left() && card.right() <= column.right() && card.top() >= column.top(), "its card is in the column: {card:?} {column:?}");
    assert!(card.size.height < column.size.height, "the card grows with what it holds, the column below it empty");
    assert!(!shown(cx, "side-panel") && !shown(cx, "panel-strip"), "no side panel, no tab bar, no tab, + or ×");

    // Clicking, typing and Escape in the chat, and scrolling it, leave it open.
    click(cx, "composer-card");
    cx.simulate_input("Still reading");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let middle = bounds(cx, "workspace-content").unwrap().center();
    cx.simulate_click(middle, Modifiers::default());
    cx.simulate_event(gpui::ScrollEvent { position: middle, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-200.))), ..Default::default() });
    cx.run_until_parked();
    assert!(shown(cx, "activity-column"), "the chat's clicks, keys and scrolling leave it open");

    // The side panel opens from its own button at the far right; Activity stays right of the
    // chat, and both narrow it. Its tabs, and its New tab page, never hold Activity.
    click(cx, "toggle-panel");
    let (chat_now, column, panel) = (bounds(cx, "workspace-content").unwrap(), bounds(cx, "activity-column").unwrap(), bounds(cx, "side-panel").unwrap());
    assert!(chat_now.right() <= column.left() && column.right() <= panel.left(), "chat, Activity, then the panel: {chat_now:?} {column:?} {panel:?}");
    assert!(chat_now.size.width < chat.size.width, "both narrow the chat");
    let tabs = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().map(|strip| strip.tabs().iter().map(|tab| format!("{:?}", tab.kind)).collect::<Vec<_>>()).unwrap_or_default());
    assert!(tabs.iter().all(|kind| !kind.contains("Activity")), "the panel's tabs: {tabs:?}");

    // Another conversation shows its own Activity, still open; and back again.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_dark", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "activity-column"), "it stays open in the window");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "activity-column") && shown(cx, "activity-processes"));

    // Only its button closes it; the side panel stays.
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "activity-column") && !shown(cx, "conversation-activity-open"));
    assert!(shown(cx, "side-panel"));
    click(cx, "toggle-panel");
    assert_eq!(bounds(cx, "workspace-content").unwrap().size.width, before.size.width, "the chat has its width back");

    // Closed in another conversation, it's closed for the window.
    click(cx, "conversation-activity-button");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_dark", window, cx));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-column"), "closed in another conversation, closed here too");
}

/// In a window too narrow for the chat, Activity and the side panel together, a header button
/// opening one closes the other; what opens in the panel from elsewhere (a row of Activity) slides
/// it over and leaves Activity open. Activity alone fits beside the chat, never over it: the
/// sidebar folds away first, and at the app's smallest window Activity narrows.
#[gpui::test]
fn in_a_window_too_narrow_for_both_opening_one_closes_the_other(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (_workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    cx.simulate_resize(size(px(1000.), px(900.)));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    let (chat, column) = (bounds(cx, "workspace-content").unwrap(), bounds(cx, "activity-column").expect("Activity opens as a column of its own"));
    assert!(column.left() >= chat.right() && chat.size.width >= px(360.), "beside the chat: {chat:?} {column:?}");

    // A process opened from Activity: the panel slides over, Activity stays; closed, Activity's there.
    click(cx, "activity-processes");
    click(cx, "activity-process-sh_dev");
    assert!(shown(cx, "panel-sheet") && shown(cx, "activity-column"), "the panel over the chat, Activity open");
    click(cx, "toggle-panel");
    assert!(!shown(cx, "side-panel") && shown(cx, "activity-column"));

    // The header buttons: opening one closes the other.
    click(cx, "toggle-panel");
    assert!(shown(cx, "side-panel") && !shown(cx, "activity-column"), "the panel opened, Activity closed");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-column") && !shown(cx, "side-panel"), "Activity opened, the panel closed");

    // A window with room for the sidebar but not for it and Activity: the sidebar folds away.
    for wide in [850., 720.] {
        cx.simulate_resize(size(px(wide), px(600.)));
        cx.run_until_parked();
        let (chat, column) = (bounds(cx, "workspace-content").unwrap(), bounds(cx, "activity-column").unwrap());
        assert!(column.left() >= chat.right() && chat.size.width >= px(359.), "{wide}: {chat:?} {column:?}");
    }
}

/// Customize switches sections off and on; the box keeps the choice, so the card in another
/// conversation (and Settings) shows the same.
#[gpui::test]
fn customize_chooses_the_cards_sections_and_the_box_keeps_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    made(&stand_in);
    stand_in.add_side_chat("ses_signup", "ses_side_q1", "Why twice?", false, Vec::new(), NOW - 50_000.0);
    stand_in.set_activity_card(&[("side-chats", false)]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-outputs") && shown(cx, "activity-processes"), "every section shows until it's switched off");
    assert!(!shown(cx, "activity-side-chats"));
    let threads = "kuvo/sessions/ses_signup/sides";
    assert!(stand_in.seen_at("GET", threads).is_empty(), "a hidden section reads nothing");

    click(cx, "activity-customize");
    assert!(shown(cx, "activity-customize-view"));
    click(cx, "activity-switch-outputs");
    click(cx, "activity-switch-side-chats");
    assert_eq!(stand_in.seen_at("GET", threads).len(), 1, "shown, its side chats are read");
    assert!(shown(cx, "conversation-activity-popover"), "the card stays open while choosing");
    let kept = stand_in.activity_card();
    assert_eq!((kept.get("outputs"), kept.get("side-chats")), (Some(&false), Some(&true)), "the box keeps the choice");

    click(cx, "activity-customizing-back");
    assert!(!shown(cx, "activity-outputs") && shown(cx, "activity-side-chats-words-Why twice?") && shown(cx, "activity-processes"));

    // Another conversation's Activity shows the same (the column stays open as you go).
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_dark", window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-outputs") && shown(cx, "conversation-activity-popover"));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-outputs") && shown(cx, "activity-side-chats"));
}

/// An open card holds still: a session that ends keeps its row, one that starts takes an ended one's
/// place or waits while the pointer is on the card, and a section that empties keeps its line.
/// Opened again, it shows what's so now.
#[gpui::test]
fn an_open_card_holds_still_while_sessions_start_and_end(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let at_work = |ids: &[&str]| {
        let rows: Vec<_> = ids.iter().map(|id| json!({ "session": id, "title": format!("Task {id}"), "state": "working" })).collect();
        json!({ "commands": [], "subagents": [], "activity": { "working": rows.len(), "asking": 0, "sessions": rows } })
    };
    stand_in.set_background("ses_signup", at_work(&["ses_a", "ses_b"]), &[]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    let bars = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    let says = |cx: &mut VisualTestContext, ids: &[&str]| {
        stand_in.set_background("ses_signup", at_work(ids), &[]);
        bars.update(cx, |bars, cx| bars.read_at_once(cx));
        cx.run_until_parked();
    };
    click(cx, "conversation-activity-button");
    let (a, b) = (bounds(cx, "activity-session-ses_a").unwrap(), bounds(cx, "activity-session-ses_b").unwrap());
    let card = bounds(cx, "conversation-activity-popover").unwrap();

    point_at(cx, "activity-session-ses_b");
    says(cx, &["ses_b", "ses_c"]);
    assert_eq!((bounds(cx, "activity-session-ses_a"), bounds(cx, "activity-session-ses_b")), (Some(a), Some(b)), "nothing moves under the pointer");
    assert!(shown(cx, "activity-session-ses_a-value-ended") && !shown(cx, "activity-session-ses_c"));

    cx.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(bounds(cx, "activity-session-ses_c"), Some(a), "off it, the new one takes the ended one's place");
    assert_eq!(bounds(cx, "activity-session-ses_b"), Some(b));

    says(cx, &[]);
    assert!(shown(cx, "activity-sessions-words-none at work"));
    assert_eq!(bounds(cx, "conversation-activity-popover"), Some(card), "as tall as it was");
    reopen_activity(cx);
    assert!(!shown(cx, "activity-sessions") && shown(cx, "activity-empty"));
}

/// Each session at work in Activity shows its provider's mark as the row first shows, from the
/// rows its box lists (here and on another computer): no second read after them, no robot face
/// swapped for the mark, no spinners (#5380). A row its box gives no provider for shows no mark.
#[gpui::test]
fn activity_sessions_show_their_box_provider_marks_from_the_first_paint(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rows = json!([
        { "session": "ses_w0", "title": "Check the signup forms", "state": "working", "provider": "claude-code" },
        { "session": "ses_w1", "title": "Run the browser tests", "state": "working", "provider": "codex-cli", "computer": "key_devbox" },
        { "session": "ses_w2", "title": "From an older computer", "state": "working" },
    ]);
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [], "activity": { "working": 3, "asking": 0, "sessions": rows } }), &[]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    let model_reads = stand_in.seen_at("GET", "kuvo/sessions/models").len();
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-row-avatar-ses_w0-claude"), "Claude's mark");
    assert!(shown(cx, "activity-row-avatar-ses_w1-codex"), "Codex's mark, for a row on another computer too");
    assert!(shown(cx, "activity-row-avatar-ses_w2-none"), "no mark where its box says none, never a robot face");
    for id in ["ses_w0", "ses_w1", "ses_w2"] {
        assert!(!shown(cx, &format!("activity-working-{id}")), "no spinner on {id}");
    }
    let asked = stand_in.seen_at("GET", "kuvo/sessions/models");
    assert_eq!(asked.len(), model_reads, "no read after the rows arrived");
    assert!(!asked.iter().any(|seen| seen.path.contains("ses_w0") || seen.path.contains("ses_w1")), "no extra read for explicit provider fields: {:?}", asked.iter().map(|seen| &seen.path).collect::<Vec<_>>());
}

/// An older Activity feed without a provider doesn't trigger model reads or guessed marks.
#[gpui::test]
fn activity_sessions_on_an_older_box_show_no_provider_marks(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let peer = stand_in.peer_box("key_devbox").unwrap();
    stand_in.set_model_state("ses_w0", json!({"model":{"providerID":"claude-code","id":"opus"},"runs":true}));
    peer.set_model_state("ses_w1", json!({"model":{"providerID":"codex-cli","id":"gpt-6"},"runs":true}));
    let rows = json!([
        {"session":"ses_w0","title":"Local work","state":"working"},
        {"session":"ses_w1","title":"Remote work","state":"working","computer":"key_devbox"},
        {"session":"ses_w2","title":"No known model","state":"working"},
    ]);
    stand_in.set_background("ses_signup", json!({"commands":[],"subagents":[],"activity":{"working":3,"asking":0,"sessions":rows}}), &[]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    let before = stand_in.seen_at("GET", "kuvo/sessions/models").len();
    let peer_before = peer.seen_at("GET", "kuvo/sessions/models").len();
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-row-avatar-ses_w0-none"), "no local guessed mark");
    assert!(shown(cx, "activity-row-avatar-ses_w1-none"), "no remote guessed mark");
    assert!(shown(cx, "activity-row-avatar-ses_w2-none"), "no guessed face");
    for id in ["ses_w0","ses_w1","ses_w2"] {
        assert!(!shown(cx, &format!("activity-working-{id}")), "no spinner on {id}");
    }
    assert_eq!(stand_in.seen_at("GET", "kuvo/sessions/models").len(), before, "no extra model read after the rows have been taken");
    assert_eq!(peer.seen_at("GET", "kuvo/sessions/models").len(), peer_before);
    // An unrelated background command changes; the existing session rows don't need more reads.
    stand_in.set_background("ses_signup", json!({"commands":[{"id":"shl_1","command":"build","started":NOW}],"subagents":[],"activity":{"working":3,"asking":0,"sessions":rows}}), &[]);
    let bars = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    bars.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "activity-row-avatar-ses_w0-none") && shown(cx, "activity-row-avatar-ses_w1-none"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/sessions/models").len(), before);
    assert_eq!(peer.seen_at("GET", "kuvo/sessions/models").len(), peer_before);
}

/// A session's Stop is at its row's end only while you point at the row, inside the row, and
/// stops that session; no other row has one, so none is focused unseen (#5380).
#[gpui::test]
fn a_sessions_stop_shows_on_the_row_you_point_at_and_stops_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rows = json!([
        { "session": "ses_w0", "title": "Check the signup forms", "state": "working", "provider": "claude-code" },
        { "session": "ses_w1", "title": "Run the browser tests", "state": "working", "provider": "codex-cli" },
    ]);
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [], "activity": { "working": 2, "asking": 0, "sessions": rows } }), &[]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "activity-stop-ses_w0") && !shown(cx, "activity-stop-ses_w1"), "no stop until you point at a row");

    let row = bounds(cx, "activity-session-ses_w0").expect("its row");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    let stop = bounds(cx, "activity-stop-ses_w0").expect("its stop, as you point at it");
    assert!(!shown(cx, "activity-stop-ses_w1"), "only the row pointed at");
    let line = bounds(cx, "activity-session-ses_w0").unwrap();
    assert!(stop.right() <= line.right() && stop.top() >= line.top() && stop.bottom() <= line.bottom(), "inside its row: {stop:?} in {line:?}");
    assert!((stop.center().y - line.center().y).abs() < px(1.), "centred on it");

    cx.simulate_click(stop.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_w0/stop").len(), 1);
}

// The simulated computer advertises the new route and pages the ordinary answer: the app
// asks separately for pictures, including those it cannot find among the first 200 documents.
#[gpui::test]
fn activity_fills_its_picture_row_when_the_mixed_page_has_no_pictures(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.enable_output_kind_filter();
    for i in 0..300 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("doc_{i}"), "name": format!("doc-{i}.md"),
            "path": format!("/tmp/doc-{i}.md"), "kind": "document", "type": "text/markdown", "latest": {"n":1}
        }), b"notes");
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(4,4,image::Rgb([10,122,255])).write_to(&mut png,image::ImageFormat::Png).unwrap();
    for i in 0..5 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("pic_{i}"), "name": format!("pic-{i}.png"),
            "path": format!("/tmp/pic-{i}.png"), "kind": "image", "type": "image/png", "latest": {"n":1}
        }), png.get_ref());
    }
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(stand_in.seen_at("GET", "kuvo/setup/outputs").iter().any(|seen| seen.path.contains("kind=picture")));
    assert!(shown(cx, "activity-media-strip"));
    assert!(shown(cx, "activity-output-pic_0"));
    click(cx, "activity-output-pic_0");
    assert!(shown(cx, "picture-viewer"));
    click(cx, "picture-close");
    click(cx, "activity-pictures");
    assert!(shown(cx, "activity-output-pic_4"));
}

/// #5505: Files and Pictures say how many there are in all, as their box counts them (not the page it
/// read, which stops at 200), and their lists read on past it.
#[gpui::test]
fn files_and_pictures_say_how_many_there_are_in_all(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.enable_output_kind_filter();
    for i in 0..300 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("doc_{i}"), "name": format!("doc-{i}.md"),
            "path": format!("/tmp/doc-{i}.md"), "kind": "document", "type": "text/markdown", "latest": {"n":1}
        }), b"notes");
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(4, 4, image::Rgb([10, 122, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    for i in 0..9 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("pic_{i}"), "name": format!("pic-{i}.png"),
            "path": format!("/tmp/pic-{i}.png"), "kind": "image", "type": "image/png", "latest": {"n":1}
        }), png.get_ref());
    }
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-outputs-count-300") && shown(cx, "activity-pictures-count-9"), "the true totals, not the 200 of a page");
    click(cx, "activity-outputs");
    assert!(shown(cx, "activity-shown-8 of 300") && !shown(cx, "activity-output-doc_8"));
    for shown_now in (28..=228).step_by(20) {
        click_scrolled(cx, "activity-show-older");
        assert!(shown(cx, &format!("activity-shown-{shown_now} of 300")), "{shown_now}: past a page's end too");
    }
}

/// A box that doesn't count them has said every one it has once there's no next page; before then no
/// number is made up.
#[gpui::test]
fn a_box_that_gives_no_count_gets_no_number_it_didnt_say(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(4, 4, image::Rgb([10, 122, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    for i in 0..9 {
        stand_in.add_output("ses_signup", json!({
            "id": format!("pic_{i}"), "name": format!("pic-{i}.png"),
            "path": format!("/tmp/pic-{i}.png"), "kind": "image", "type": "image/png", "latest": {"n":1}
        }), png.get_ref());
    }
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-media-strip") && shown(cx, "activity-pictures-count-9") && !shown(cx, "activity-outputs"));
}

/// With over two hundred of everything (#5314) the card is no taller: a line each, and all of them in
/// a list of their own.
#[gpui::test]
fn the_card_stays_small_with_hundreds_of_everything(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::conversation(&stand_in, "ses_signup", NOW);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");

    // One line each, sessions with five rows, pictures with three: everything within the window.
    for line in ["sessions", "subagents", "processes", "outputs", "pictures", "side-chats"] {
        assert_eq!(bounds(cx, &format!("activity-{line}")).unwrap_or_else(|| panic!("{line}")).size.height, px(30.), "{line}");
    }
    assert!(shown(cx, "activity-processes-count-216") && shown(cx, "activity-subagents-count-432") && shown(cx, "activity-side-chats-count-216"));
    let rows = (0..216).filter(|ix| shown(cx, &format!("activity-session-ses_many_{ix:03}"))).count();
    assert_eq!(rows, 5);
    let customize = bounds(cx, "activity-customize").expect("Customize");
    assert!(customize.bottom() < px(620.), "the whole card in a small window: {customize:?}");

    // All of them in a list in the lines' place, scrolling within the card under its header.
    click(cx, "activity-processes");
    assert!(shown(cx, "activity-all-processes") && shown(cx, "activity-process-sh_many_215") && !shown(cx, "activity-sessions"));
    let (list, card) = (bounds(cx, "activity-scroll").expect("the list"), bounds(cx, "conversation-activity-popover").expect("the card"));
    assert!(list.bottom() <= card.bottom() + px(1.) && card.bottom() <= px(1200.), "{list:?} {card:?}");
    click(cx, "activity-list-processes-back");
    click(cx, "activity-sessions");
    assert!(shown(cx, "activity-all-sessions") && shown(cx, "activity-session-ses_many_215"));
    click(cx, "activity-list-sessions-back");
    click(cx, "activity-side-chats");
    assert!(shown(cx, "activity-all-side-chats") && shown(cx, "activity-side-chat-ses_many_side005"));
}

/// A long list scrolls under its header, which stays with its way back.
#[gpui::test]
fn a_long_list_scrolls_under_its_header(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::conversation(&stand_in, "ses_signup", NOW);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    cx.simulate_resize(size(px(1240.), px(820.)));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    click(cx, "activity-processes");
    let header = bounds(cx, "activity-list-processes-back");
    assert!(wheel_moves(cx, "activity-process-sh_many_000") > px(0.));
    assert_eq!(bounds(cx, "activity-list-processes-back"), header);
}

/// Many that finished can be searched, among those at work too, and are shown a few at a time.
#[gpui::test]
fn the_sessions_list_searches_and_shows_older(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_cases::set(&stand_in, "busy", NOW);
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-words-4 at work") && shown(cx, "activity-sessions-count-64"));
    click(cx, "activity-sessions");
    assert!(shown(cx, "activity-group-working") && !shown(cx, "activity-group-asking") && !shown(cx, "activity-group-since"));
    assert!(shown(cx, "activity-shown-Earlier sessions") && !shown(cx, "activity-session-ses_case_done0"), "those from before you last looked wait to be asked for");
    click_scrolled(cx, "activity-show-older");
    assert!(shown(cx, "activity-shown-8 of 60") && shown(cx, "activity-session-ses_case_done7-value-2d") && !shown(cx, "activity-session-ses_case_done8"));
    click_scrolled(cx, "activity-show-older");
    assert!(shown(cx, "activity-shown-28 of 60") && shown(cx, "activity-session-ses_case_done27"));
    click(cx, "activity-search");
    cx.simulate_input("cart");
    cx.run_until_parked();
    assert!(shown(cx, "activity-session-ses_case_0") && !shown(cx, "activity-session-ses_case_1"), "one at work");
    assert!(shown(cx, "activity-session-ses_case_done1") && !shown(cx, "activity-session-ses_case_done0"), "and those finished");
    cx.simulate_input(" nothing");
    cx.run_until_parked();
    assert!(shown(cx, "activity-sessions-none"));
}

/// Activity with thousands behind it, its sessions' list open.
fn thousands<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> &'a mut VisualTestContext {
    kuvo::stand_in::activity_cases::set(stand_in, "thousands", NOW);
    let (_, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(700.)));
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-count-2138") && shown(cx, "activity-subagents-count-1289"));
    assert!(older_reads(stand_in).is_empty(), "opening it reads nothing more");
    click(cx, "activity-sessions");
    cx
}

fn older_reads(stand_in: &StandIn) -> Vec<kuvo::stand_in::Seen> {
    stand_in.seen_at("GET", "kuvo/work/background/ses_mira/finished")
}

/// The number is of every session that ended, and scrolling to the end brings the older ones.
#[gpui::test]
fn older_sessions_come_as_the_list_is_scrolled_to_its_end(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let cx = thousands(cx, &stand_in);
    click_scrolled(cx, "activity-show-older");
    assert!(shown(cx, "activity-shown-8 of 2134"));
    assert!(older_reads(&stand_in).is_empty(), "those its box listed");
    for _ in 0..300 {
        wheel_moves(cx, "activity-search");
        if shown(cx, "activity-session-ses_case_done2133") {
            break;
        }
    }
    assert!(shown(cx, "activity-session-ses_case_done2133"), "the oldest is reached");
    assert_eq!(older_reads(&stand_in).len(), 35, "each page once");
    assert!(!shown(cx, "activity-show-older") && !shown(cx, "activity-session-ses_case_done0"), "rows far off screen aren't drawn");
}

/// A page that can't be had says so and waits to be asked again; what was read stays.
#[gpui::test]
fn older_sessions_that_cant_be_read_say_so_and_are_tried_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.older_rows_fail(true);
    let cx = thousands(cx, &stand_in);
    click_scrolled(cx, "activity-show-older");
    for _ in 0..6 {
        wheel_moves(cx, "activity-search");
    }
    assert!(shown(cx, "activity-shown-Couldn’t load older sessions") && shown(cx, "activity-session-ses_case_done59"));
    let failed = older_reads(&stand_in).len();
    wheel_moves(cx, "activity-search");
    assert_eq!((failed, older_reads(&stand_in).len()), (1, 1), "scrolling doesn't ask again by itself");
    stand_in.older_rows_fail(false);
    click_scrolled(cx, "activity-show-older");
    assert!(shown(cx, "activity-session-ses_case_done60"));
}

/// A search looks through them all, not only those read.
#[gpui::test]
fn searching_sessions_finds_those_not_read_yet(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut work: Vec<Value> = (0..200).map(|ix| json!({ "session": format!("ses_w{ix:03}"), "title": if ix == 190 { "Refunds: say when" } else { "Other work" }, "state": "finished", "acknowledged": true, "folder": "/Users/sam/Projects/shop", "startedBy": "bot_mira", "depth": 1, "tokens": 0,
        "started": NOW - 3_600_000. * (ix + 2) as f64, "ended": NOW - 3_600_000. * (ix + 1) as f64 })).collect();
    work.rotate_left(50);
    kuvo::stand_in::activity_cases::set(&stand_in, "at-rest", NOW);
    stand_in.set_bot_work("bot_mira", work);
    let (_, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    click(cx, "activity-sessions");
    click(cx, "activity-search");
    cx.simulate_input("refunds");
    cx.run_until_parked();
    assert!(shown(cx, "activity-session-ses_w190") && !shown(cx, "activity-show-older"));
    cx.simulate_input(" nothing");
    cx.run_until_parked();
    assert!(shown(cx, "activity-sessions-none"));
}

/// Coming back after a while: what needs you, what failed (however long ago), what ended since you
/// last looked and what's at work, each by itself; of many that ended the first few, then all.
#[gpui::test]
fn the_sessions_list_says_whats_new_since_you_last_looked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let work = (0..300).map(|ix| {
        let (state, group) = match ix { 250 => ("failed", "failed"), 0..200 => ("finished", "new"), _ => ("finished", "earlier") };
        json!({ "session": format!("ses_w{ix:03}"), "title": format!("Work {ix}"), "state": state, "acknowledged": state != "failed", "group": group,
            "folder": "/Users/sam/Projects/shop", "startedBy": "bot_mira", "depth": 1, "tokens": 0, "started": NOW - 60_000. * (ix + 400) as f64, "ended": NOW - 60_000. * (ix + 1) as f64 })
    }).collect();
    kuvo::stand_in::activity_cases::set(&stand_in, "waiting", NOW);
    stand_in.set_bot_work("bot_mira", work);
    let (_, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(1200.)));
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    click(cx, "activity-sessions");
    let tops: Vec<_> = ["asking", "failed", "since", "working"].iter().map(|group| bounds(cx, &format!("activity-group-{group}")).expect("its group").top()).collect();
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(shown(cx, "activity-session-ses_w250") && shown(cx, "activity-session-ses_w007") && !shown(cx, "activity-session-ses_w008"));
    assert!(shown(cx, "activity-shown-Earlier sessions") && !shown(cx, "activity-group-earlier") && older_reads(&stand_in).is_empty());

    // Read on until the first of them: those that ended since aren't shown for that.
    click(cx, "activity-show-older");
    assert!(shown(cx, "activity-group-earlier") && shown(cx, "activity-session-ses_w200") && shown(cx, "activity-shown-8 of 99"));
    assert!(shown(cx, "activity-since-more") && !shown(cx, "activity-session-ses_w008"));
    let read = older_reads(&stand_in).len();
    click(cx, "activity-since-more");
    assert!(!shown(cx, "activity-since-more") && shown(cx, "activity-session-ses_w008") && older_reads(&stand_in).len() == read);
}

/// A computer behind says of its latest alone: never a number as if they were all.
#[gpui::test]
fn a_computer_behind_says_its_number_is_at_least_that(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::background::PAGES]);
    kuvo::stand_in::activity_cases::set(&stand_in, "thousands", NOW);
    let (_, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-count-64+") && shown(cx, "activity-subagents-count-102+"));
    click(cx, "activity-sessions");
    click_scrolled(cx, "activity-show-older");
    for _ in 0..6 {
        wheel_moves(cx, "activity-search");
    }
    assert!(shown(cx, "activity-session-ses_case_done59") && !shown(cx, "activity-show-older") && older_reads(&stand_in).is_empty());
}

/// The pictures' list shows whole rows of three.
#[gpui::test]
fn the_pictures_list_shows_twelve_then_older(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_cases::set(&stand_in, "busy", NOW);
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    click(cx, "activity-pictures");
    assert!(shown(cx, "activity-shown-12 of 14"));
    click(cx, "activity-show-older");
    assert!(!shown(cx, "activity-show-older"));
}

/// The Sessions line is drawn as its box words it, never made of its rows: whole in a wide card, its
/// shorter words in a narrow one.
#[gpui::test]
fn the_sessions_line_is_drawn_as_the_box_words_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({ "activity": {
        "working": 1, "asking": 0, "sessions": [{ "session": "ses_cms", "title": "Move the blog", "state": "working" }],
        "line": { "words": [{ "text": "Two need a look", "short": "Two", "attention": true }, { "text": ", five busy" }], "count": 12, "mark": "waiting" },
    } }), &[]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-session-ses_cms"));
    assert!(shown(cx, "activity-sessions-words-Two need a look, five busy") && shown(cx, "activity-sessions-count-12"), "as sent");
    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    // (The column is beside it.)
    click(cx, "toggle-sidebar");
    assert!(shown(cx, "activity-sessions-words-Two, five busy"), "its shorter words in a narrow card");
}

/// A bot's card at the smallest window (720 px, #5314): the chat keeps its narrowest beside it, and
/// the Sessions line says what waits on you first and whole.
#[gpui::test]
fn a_narrow_activity_card_keeps_the_waiting_count_and_the_chat_readable(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::bot(&stand_in, "bot_mira", "ses_mira", NOW);
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-words-72 waiting on you, 22 failed, 144 at work"), "what waits on you first");

    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    // (The column is beside it.)
    click(cx, "toggle-sidebar");
    let content = bounds(cx, "workspace-content").expect("the chat");
    assert!(content.size.width >= px(359.), "the chat keeps its narrowest: {content:?}");
    let card = bounds(cx, "conversation-activity-popover").expect("the card");
    assert!(shown(cx, "activity-sessions-words-72 waiting, 22 failed, 144 at work"), "shorter in a narrow card");
    let (words, count) = (bounds(cx, "activity-sessions-words").unwrap(), bounds(cx, "activity-sessions-count-432").unwrap());
    assert!(words.right() <= count.left() && count.right() < card.right(), "the words give way, never the number: {words:?} {count:?}");

    let strip = bounds(cx, "activity-media-strip").expect("its pictures");
    assert!(strip.right() < card.right(), "its row within the card: {strip:?} {card:?}");
    let tiles: Vec<_> = (0..216).step_by(3).filter_map(|ix| bounds(cx, &format!("activity-output-art_many_{ix:018}"))).collect();
    assert_eq!(tiles.len(), 3);
    assert!(tiles.iter().all(|tile| tile.right() <= strip.right() + px(0.5)), "{tiles:?} {strip:?}");
}

#[gpui::test]
fn activity_acknowledged_failures_stay_in_history_without_a_red_count(cx: &mut TestAppContext) {
    for acknowledged in [false, true] {
        let stand = StandIn::at(Replies::Never, NOW);
        stand.set_bot_work("bot_mira", vec![]);
        stand.set_background("ses_mira", json!({"commands":[],"subagents":[], "finished":[
            {"session":"ses_dark", "title":"Dark mode", "state":"failed", "folder":WEBSITE, "depth":1, "startedBy":"bot_mira", "tokens":12, "started":NOW - 1000., "acknowledged":acknowledged}
        ]}), &[]);
        let (_, cx) = open(cx, stand);
        cx.dispatch_action(kuvo::area::ShowBots);
        click(cx, "bot-bot_mira");
        click(cx, "conversation-activity-button");
        assert_eq!(shown(cx, "activity-sessions-words-1 failed"), !acknowledged);
        assert!(shown(cx, "activity-sessions-count-1"));
        click(cx, "activity-sessions");
        assert!(shown(cx, "activity-session-ses_dark"));
    }
}

/// Wheels over the open Activity card and says how far the named row moved (0 when it can't scroll).
fn wheel_moves(cx: &mut VisualTestContext, row: &str) -> Pixels {
    let before = bounds(cx, row).unwrap().top();
    let at = bounds(cx, "conversation-activity-popover").unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_event(gpui::ScrollEvent { position: at, delta: gpui::ScrollDelta::Lines(gpui::point(0., -100.)), ..Default::default() });
    cx.run_until_parked();
    before - bounds(cx, row).unwrap().top()
}

#[gpui::test]
fn activity_whose_rows_fit_does_not_scroll(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (_workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    let card = bounds(cx, "conversation-activity-popover").unwrap();
    assert!(card.bottom() < px(1200.) - px(40.), "the card is shorter than its column");
    assert_eq!(wheel_moves(cx, "activity-subagents"), px(0.), "rows that fit leave nothing to scroll");
}

