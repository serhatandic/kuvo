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
use serde_json::json;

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

#[gpui::test]
fn activity_shows_sections_and_opens_a_process_and_subagent(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    assert!(!shown(cx, "work-bars"));
    assert!(shown(cx, "conversation-activity-running"));
    click(cx, "conversation-activity-button");
    let trigger = bounds(cx, "conversation-activity-button").unwrap();
    let popover = bounds(cx, "conversation-activity-popover").unwrap();
    assert!(popover.top() >= trigger.bottom());
    // Codex Quiet omits empty sections instead of showing an "Outputs" heading over an empty body.
    assert!(!shown(cx, "activity-empty") && !shown(cx, "activity-outputs"));
    assert!(shown(cx, "activity-subagents") && shown(cx, "activity-processes"));
    // Its subagent is counted in the Subagents row, not listed as a session of its own.
    assert!(!shown(cx, "activity-wake-ups") && !shown(cx, "activity-sessions") && !shown(cx, "activity-session-ses_sub"));

    // A process opens what it prints in a tab of its own in the side panel, as the box reads it;
    // Activity stays open (only its button closes it).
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
    assert!(!shown(cx, "activity-processes") && shown(cx, "activity-subagents"));

    // The Subagents row opens the side panel's Subagents tab, the conversation staying.
    click(cx, "activity-subagents-row");
    let showing = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()));
    assert_eq!(showing, Some(kuvo::panel::Kind::Subagents));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".into()), "the conversation stays");
    assert!(shown(cx, "conversation-activity-popover") && shown(cx, "subagent-ses_sub"), "Activity stays open");
}

#[gpui::test]
fn grok_background_tasks_are_read_only(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background(
        "ses_signup",
        json!({ "commands": [{ "id": "task:ses_signup:bg1", "command": "make", "started": NOW - 200_000.0, "agents": true, "grokTask": "bg1" }], "subagents": [] }),
        &[],
    );
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-grok-hint"));
    let active = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()));
    let before = active(cx);
    click(cx, "activity-process-task:ses_signup:bg1");
    assert_eq!(active(cx), before);
    assert!(!shown(cx, "process-stop"));
}

/// A coding agent's command its turn waits on (a long script run in the foreground), as the box
/// lists it while it runs: under Processes, with what it printed on click, and Stop there.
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
    // Not "Background processes": it runs in the foreground.
    assert!(shown(cx, "activity-processes-title-Processes"), "the section is Processes");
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
    assert!(!shown(cx, "activity-empty") && !shown(cx, "activity-output-art_000000000000000000000002"));
    click(cx, "activity-output-art_000000000000000000000001");
    assert!(shown(cx, "activity-output-preview"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/artifacts/art_000000000000000000000001/versions/3").len(), 1);
    // Escape goes back to its sections; the column stays.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "conversation-activity-popover") && !shown(cx, "activity-output-preview"));
}

#[gpui::test]
fn a_subagent_waiting_on_you_is_discoverable_without_a_running_dot(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [{ "session": "ses_sub", "since": NOW, "title": "Check the other forms", "asking": true }] }), &[]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    assert!(!shown(cx, "conversation-activity-running"));
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-subagents") && !shown(cx, "activity-processes"));
    assert!(shown(cx, "activity-subagents-row"));
    let view = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    assert!(view.read_with(cx, |bars, _| bars.background().subagents[0].asking));

    stand_in.set_background("ses_signup", json!({ "commands": [{ "id": "sh_1", "command": "sleep 180", "started": NOW }], "subagents": [] }), &[]);
    view.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    // (Opened again: a column read once, as tests read, keeps the subagents it read then.)
    reopen_activity(cx);
    assert!(shown(cx, "activity-processes") && !shown(cx, "activity-subagents"));
    assert!(!shown(cx, "conversation-activity-running"), "no dot on the button while its column shows what runs");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "conversation-activity-running"), "closed, the dot says something runs");
    click(cx, "conversation-activity-button");

    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [] }), &[]);
    view.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "conversation-activity-running") && !shown(cx, "activity-processes"));
}

/// Its subagents in one row, as Codex's: each model's mark once, how many work and are done; no
/// row for each, and no disc behind the marks.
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
    assert!(shown(cx, "activity-subagents-row"));
    assert!(shown(cx, "activity-subagents-mark-codex") && shown(cx, "activity-subagents-mark-claude"));
    assert!(!shown(cx, "activity-session-ses_sub") && !shown(cx, "activity-session-ses_done0"));
    assert!(!shown(cx, "activity-subagents-mark-grok"));
    assert!(shown(cx, "activity-subagents-working") && shown(cx, "activity-subagents-done"));
}

/// The card's Subagents row counts what the side panel's Subagents tab lists, from the one list its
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
    assert!(shown(cx, "activity-subagents-done"), "the one done, as the tab lists it");
    assert!(!shown(cx, "activity-subagents-working"), "none at work");
    click(cx, "activity-subagents-row");
    assert!(shown(cx, "subagent-ses_done") && !shown(cx, "subagent-ses_w1sub"), "the tab lists the same");
}

/// Activity lists what the conversation has besides its words (#5157): the pictures shown in it,
/// each opening the image viewer among them, and its own wake-ups and watches (when, what, and
/// Remove) though it isn't a bot's.
#[gpui::test]
fn activity_lists_the_pictures_shown_and_a_conversations_own_wake_ups_and_watches(cx: &mut TestAppContext) {
    let png = || {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(40, 30).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    let show = |n: usize, path: &str| json!({ "type": "tool", "id": format!("prt_{n}"), "name": "kuvo-browser_show_file", "state": { "status": "completed", "input": { "path": path, "caption": format!("Shot {n}") }, "content": [] } });
    stand_in.add_message("ses_signup", json!({ "type": "assistant", "id": "msg_pics", "time": { "created": NOW - 50_000.0, "completed": NOW - 40_000.0 }, "agent": "build", "finish": "stop", "content": [
        show(0, "/home/sam/before.png"), show(1, "/home/sam/after.png"),
    ] }));
    for name in ["before", "after"] {
        stand_in.put_file(&format!("/home/sam/{name}.png"), png());
    }
    stand_in.set_session_wakes("ses_signup",
        vec![json!({ "id": "deploy", "due": NOW / 1000. + 600., "summary": "Check the deploy", "cancelKey": "deploy" })],
        vec![json!({ "letters": "ci", "next": NOW / 1000. + 300., "every": "5m", "summary": "Watch the build" })]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-pictures") && shown(cx, "activity-picture-msg_pics:0-shown") && shown(cx, "activity-picture-msg_pics:1-shown"));
    assert!(shown(cx, "activity-wake-ups") && shown(cx, "wake-deploy") && shown(cx, "watch-ci"), "its own wake-ups and watches");

    click(cx, "activity-picture-msg_pics:1-shown");
    let viewing = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).viewing().map(str::to_owned));
    assert_eq!(viewing.as_deref(), Some("msg_pics:1-shown"), "it opens in the image viewer");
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
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions") && shown(cx, "activity-wake-ups") && shown(cx, "wake-build"));
    assert!(shown(cx, "wake-group-wakeups") && !shown(cx, "wake-group-watches"));
    // Bot-started sessions show their own agent/provider mark, not the bot's face.
    assert!(shown(cx, "activity-row-avatar-ses_signup-claude"));
    assert!(!shown(cx, "activity-row-avatar-ses_signup-bot-bot_mira"));
    assert!(shown(cx, "activity-finished-icon-check"));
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
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-bots");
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
fn bot_sessions_show_provider_icons_check_for_finished_and_fit_stop_all(cx: &mut TestAppContext) {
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
    click(cx, "rail-bots");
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

    assert!(shown(cx, "activity-finished-sessions"));
    assert!(shown(cx, "activity-finished-icon-check"));

    let popover = bounds(cx, "conversation-activity-popover").expect("activity popover");
    let header = bounds(cx, "activity-sessions-header").expect("sessions header");
    let stop_all = bounds(cx, "activity-stop-all").expect("Stop All button");
    assert!(
        stop_all.right() <= header.right() && stop_all.right() <= popover.right(),
        "Stop All must not clip past header or popover: stop_all={stop_all:?} header={header:?} popover={popover:?}"
    );
    assert!(
        stop_all.size.width >= px(52.),
        "Stop All should keep its full label width without collapsing: {stop_all:?}"
    );
}

#[gpui::test]
fn stop_all_keeps_recent_sessions_openable_after_the_last_one_ends(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    // Live sessions show inline; finished sessions collapse into one disclosure row.
    assert!(shown(cx, "activity-stop-all") && shown(cx, "activity-finished-sessions"));
    assert!(!shown(cx, "activity-session-ses_dark"));
    click(cx, "activity-stop-all");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bots/bot_mira/stop-all").len(), 1);
    assert!(!shown(cx, "conversation-activity-running") && !shown(cx, "activity-stop-all"));
    assert!(shown(cx, "activity-finished-sessions") && !shown(cx, "activity-session-ses_signup"));
    click(cx, "activity-finished-sessions");
    assert!(shown(cx, "activity-finished-view") && shown(cx, "activity-session-ses_signup") && shown(cx, "activity-session-ses_dark"));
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
    click(cx, "activity-output-art_000000000000000000000001");
    assert!(shown(cx, "activity-current-file"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/file/text").len(), 1);
}

#[gpui::test]
fn activity_outputs_media_strip_recent_files_and_see_all_stays_bounded(cx: &mut TestAppContext) {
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

    // Pictures: one row of the latest, as many as the card's width holds (3 at its narrowest, 4
    // at its widest), no tile saying how many more: View all has them (#5380: one showed).
    let strip = bounds(cx, "activity-media-strip").expect("a row of pictures");
    let in_row: Vec<usize> = (1..=5)
        .filter(|i| bounds(cx, &format!("activity-output-art_img_{i:024}")).is_some_and(|tile| tile.top() < strip.bottom() && tile.right() <= strip.right()))
        .collect();
    assert!(in_row == [1, 2, 3] || in_row == [1, 2, 3, 4], "the latest pictures, as many as fit: {in_row:?}");
    assert!(!shown(cx, &format!("activity-output-art_img_{:024}", 5)));
    assert!(!shown(cx, "activity-more-images"));

    // Recent files: first 3 non-image files, then "View all"; remaining files hidden in overview.
    for i in 1..=3 {
        assert!(shown(cx, &format!("activity-output-art_doc_{i:024}")));
    }
    assert!(!shown(cx, &format!("activity-output-art_doc_{:024}", 4)));
    assert!(shown(cx, "activity-see-all-outputs"), "View all, a row of its own");

    // Only the pictures a row can hold have their small copies read.
    assert_eq!(stand_in.seen_at("GET", &format!("kuvo/artifacts/art_img_{:024}/versions/1", 1)).len(), 1);
    assert_eq!(stand_in.seen_at("GET", &format!("kuvo/artifacts/art_img_{:024}/versions/1", 5)).len(), 0);

    // Clicking "See all" opens the scrollable all-outputs view showing every item, and Back returns.
    click(cx, "activity-see-all-outputs");
    assert!(shown(cx, "activity-all-outputs"));
    assert!(shown(cx, &format!("activity-output-art_img_{:024}", 5)));
    assert!(shown(cx, &format!("activity-output-art_doc_{:024}", 5)));
    click(cx, "activity-outputs-back");
    assert!(!shown(cx, "activity-all-outputs"));
    assert!(shown(cx, "activity-media-strip"));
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

/// A computer that didn't answer, or runs an older Kuvo, adds no words to the card or to View all:
/// what the others made shows as it is (#5380: "mini-local needs a newer Kuvo Code to show its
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
    assert!(shown(cx, &format!("activity-output-art_doc_{:024}", 1)) && shown(cx, "activity-see-all-outputs"));
    let (section, view_all) = (bounds(cx, "activity-outputs").unwrap(), bounds(cx, "activity-see-all-outputs").unwrap());
    assert_eq!(section.bottom(), view_all.bottom(), "View all ends the section");
    for said in [LOKUM_AWAY, STUDIO_SAID] {
        assert!(!shown(cx, &format!("activity-outputs-note-{said}")));
    }
    click(cx, "activity-see-all-outputs");
    assert!(shown(cx, "activity-all-outputs") && !shown(cx, &format!("activity-outputs-note-{LOKUM_AWAY}")));
}

#[gpui::test]
fn with_nothing_listed_and_a_computer_away_the_outputs_show_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    lokum_didnt_answer(&stand_in, "ses_signup");
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    // No heading over a computer's words: nothing was made that can be shown.
    assert!(!shown(cx, "activity-outputs-title-Outputs") && !shown(cx, &format!("activity-outputs-note-{LOKUM_AWAY}")));
}

#[gpui::test]
fn activity_images_keep_shared_prefix_captions_distinct_with_full_name_tooltip(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let png = {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([10, 122, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let names = [
        ("art_img_000000000000000000000001", "screens-insights-overview-light.png", "insights-light"),
        ("art_img_000000000000000000000002", "screens-insights-overview-dark.png", "insights-dark"),
        ("art_img_000000000000000000000003", "screens-computer-pairing-waiting-light.png", "computer-light"),
    ];
    for (id, name, _) in names {
        stand_in.add_output("ses_signup", json!({
            "id": id,
            "path": format!("/tmp/{name}"),
            "name": name,
            "kind": "image", "type": "image/png",
            "latest": { "n": 1 },
        }), &png);
    }

    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-media-strip"));

    // The card's tiles carry no captions (D1); the Images view under them does.
    workspace.update_in(cx, |workspace, window, cx| {
        let card = workspace.activity().cloned().expect("its column is open");
        card.update(cx, |card, cx| card.show_outputs(kuvo::work_bars::OutputKind::Images, window, cx));
    });
    cx.run_until_parked();
    for (_, _, expected_caption) in names {
        assert!(
            shown(cx, &format!("activity-output-caption-{expected_caption}")),
            "expected readable distinct caption {expected_caption}"
        );
    }

    // Hovering a thumbnail in the card shows the full filename in a tooltip.
    click(cx, "activity-outputs-back");
    let first_tile = bounds(cx, "activity-output-art_img_000000000000000000000001").unwrap();
    cx.simulate_mouse_move(first_tile.center(), None, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "tooltip-screens-insights-overview-light.png"));
}

#[gpui::test]
fn activity_more_images_and_docs_filter_to_their_kind_and_images_open_stage_viewer(cx: &mut TestAppContext) {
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

    // View all's Images opens the filtered Images grid (all 5 images, zero markdown or CSV files).
    click(cx, "activity-see-all-outputs");
    click(cx, "activity-outputs-tab-images");
    assert!(shown(cx, "activity-all-outputs") && shown(cx, "activity-images-grid"));
    assert!(shown(cx, "activity-output-art_img_000000000000000000000005"));
    assert!(!shown(cx, "activity-output-art_doc_000000000000000000000001"));
    assert!(!shown(cx, "activity-output-art_csv_000000000000000000000001"));

    // Clicking an image in the filtered grid opens the unified Stage viewer over the window.
    click(cx, "activity-output-art_img_000000000000000000000002");
    assert!(shown(cx, "picture-viewer") && shown(cx, "picture-next") && shown(cx, "picture-prev"));
    assert!(shown(cx, "picture-dimensions-1280x640"), "Stage shows the original instead of the resized thumbnail");
    click(cx, "picture-next");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "picture-viewer"));

    // Back in the column: View all, then Docs, shows docs ONLY (no images, no CSV).
    reopen_activity(cx);
    click(cx, "activity-see-all-outputs");
    click(cx, "activity-outputs-tab-docs");
    assert!(shown(cx, "activity-all-outputs") && !shown(cx, "activity-images-grid"));
    assert!(shown(cx, "activity-output-art_doc_000000000000000000000005"));
    assert!(!shown(cx, "activity-output-art_img_000000000000000000000001"));
    assert!(!shown(cx, "activity-output-art_csv_000000000000000000000001"));

    // Back to overview and clicking a thumbnail directly opens Stage too.
    click(cx, "activity-outputs-back");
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
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "activity-last-known"), "live");
    stand_in.set_down(true);
    let bars = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).bars().clone());
    bars.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-last-known"), "with its box away");
}

#[gpui::test]
fn activity_wakes_renders_distinct_wakeups_and_watches_subgroups(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_wakes(
        "bot_mira",
        vec![json!({
            "id": "wk_1", "due": NOW / 1000. + 600., "summary": "Send morning briefing", "cancelKey": "wk_1"
        })],
        vec![json!({
            "letters": "ci", "next": NOW / 1000. + 180., "every": "5m", "summary": "Check CI status"
        })],
    );
    let (_, cx) = open(cx, stand_in);
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-wake-ups"));
    assert!(shown(cx, "wake-group-wakeups") && shown(cx, "wake-wk_1"));
    assert!(shown(cx, "wake-group-watches") && shown(cx, "watch-ci"));
    // #5504: no icon before a group's title, so a group's title and its rows' words start at the
    // same left edge (the rows' own padding), not a column further in.
    let (title, words) = (cx.debug_bounds("wake-group-wakeups-title").unwrap(), cx.debug_bounds("wake-wk_1-words").unwrap());
    let (watches, watch_words) = (cx.debug_bounds("wake-group-watches-title").unwrap(), cx.debug_bounds("watch-ci-words").unwrap());
    assert_eq!(title.left(), words.left(), "wake-ups: header and row on one edge");
    assert_eq!(watches.left(), watch_words.left(), "watches: header and row on one edge");
    let row = cx.debug_bounds("wake-wk_1").unwrap();
    assert!(words.left() - row.left() <= px(12.), "the row's words start at its padding, no icon column: {row:?} / {words:?}");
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
    cx.simulate_keystrokes("cmd-alt-f");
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
    cx.simulate_keystrokes("cmd-alt-i");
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

/// The Outputs popover scrolls as one (the user's beta.37: its Wake-ups & Watches list scrolled
/// inside it, the two fighting): a long schedule shows a few rows of each, then Show All.
#[gpui::test]
fn the_outputs_popover_scrolls_as_one_with_a_long_schedule_folded(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let wakes = (0..6).map(|ix| json!({ "id": format!("wk_{ix}"), "due": NOW / 1000. + 600. * (ix as f64 + 1.), "summary": format!("Briefing {ix}"), "cancelKey": format!("wk_{ix}") })).collect();
    stand_in.set_bot_wakes("bot_mira", wakes, vec![json!({ "letters": "ci", "next": NOW / 1000. + 180., "every": "5m", "summary": "Check CI status" })]);
    let (_, cx) = open(cx, stand_in);
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "wake-wk_0") && shown(cx, "wake-wk_2") && !shown(cx, "wake-wk_3"), "the first few");
    assert!(shown(cx, "watch-ci"));
    let entries = bounds(cx, "wake-entries").expect("the schedule");
    let last = bounds(cx, "watch-ci").expect("its last row");
    assert!(last.origin.y + last.size.height <= entries.origin.y + entries.size.height + px(1.), "laid out whole, not clipped by a scroll of its own");
    click(cx, "wake-show-all");
    assert!(shown(cx, "wake-wk_5") && !shown(cx, "wake-show-all"));
}

/// Each section folds from its heading, as Codex's do: its rows go, its heading and counts stay, and
/// it stays folded when the popover opens again, until unfolded.
#[gpui::test]
fn a_section_folds_from_its_heading_and_stays_folded(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-process-sh_dev") && shown(cx, "activity-subagents-row"));
    click(cx, "activity-fold-processes");
    assert!(shown(cx, "activity-processes-header") && !shown(cx, "activity-process-sh_dev"));
    assert!(shown(cx, "activity-subagents-row"), "the others stay open");
    reopen_activity(cx);
    assert!(shown(cx, "activity-processes-header") && !shown(cx, "activity-process-sh_dev"), "still folded");
    click(cx, "activity-fold-processes");
    assert!(shown(cx, "activity-process-sh_dev"));
}

#[gpui::test]
fn activity_dividers_follow_both_edges_of_the_context_bar(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    running(&stand_in);
    stand_in.set_context("ses_signup", json!({ "used": 382_000, "window": 1_000_000 }));
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    let bar = bounds(cx, "activity-context-bar").unwrap();
    for selector in ["activity-divider-1", "activity-customize-divider"] {
        let line = bounds(cx, selector).unwrap();
        assert_eq!((line.left(), line.size.width), (bar.left(), bar.size.width), "{selector}");
    }
    let frame = bounds(cx, "conversation-activity-popover").unwrap();
    assert_eq!(bar.left() - frame.left(), px(1.) + kuvo_ui::popover::content_side());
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
    assert!(shown(cx, "activity-context-words-382k of 1M"));
    let bar = bounds(cx, "activity-context-bar").unwrap();
    let tick = bounds(cx, "activity-context-bar-tick").unwrap();
    let at = (tick.left() - bar.left()) / bar.size.width;
    assert!((at - 0.4).abs() < 0.01, "the mark sits at 400k of 1M, not {at}");
    assert!(shown(cx, "activity-context-near"), "382k is near 400k: it says it summarizes there");

    // Read again as it's opened: far from the mark, it says no more than the numbers.
    click(cx, "conversation-activity-button");
    stand_in.set_context("ses_signup", json!({ "used": 12_000, "window": 1_000_000, "summarizeAt": 400_000 }));
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-context-words-12k of 1M") && !shown(cx, "activity-context-near"));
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
    assert!(!shown(cx, "activity-context-bar-tick"));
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
    assert!(shown(cx, "activity-context-words-196k of 258k"));
    assert!(shown(cx, "summary-400k exceeds model limit"));
    assert!(!shown(cx, "activity-context-bar-tick") && !shown(cx, "summary-reset"));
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
    let bar = bounds(cx, "activity-summary-slider").unwrap();
    let target = gpui::point(bar.left() + bar.size.width * 0.58, bar.center().y);
    cx.simulate_mouse_down(bar.center(), gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_move(target, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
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
    assert!(!shown(cx, "activity-context-bar-tick") && !shown(cx, "summary-reset"));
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

/// Activity is a column beside the conversation (#5120), not a card over it: its button opens it
/// on the right and the chat narrows to make room; reading, clicking and typing in the chat leave
/// it open, and it stays open as you go to another conversation; only its button closes it.
/// The card is D1's quiet list (#5283): "working" said once, in the Sessions title, each working
/// row only its agent's mark, no turning ring (#5380) and no "Working" on every row; no filled count chips,
/// "View all" a muted row like any other; the finished sessions' filter one size, picked or not.
#[gpui::test]
fn the_activity_card_is_a_quiet_list(cx: &mut TestAppContext) {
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
    for i in 1..=6 {
        stand_in.add_output("ses_lighthouse", json!({
            "id": format!("art_doc_{i:024}"), "path": format!("/tmp/notes-{i}.md"), "name": format!("notes-{i}.md"),
            "kind": "document", "type": "text/markdown", "latest": { "n": 1 },
        }), b"# Notes");
    }
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");

    // Said once, in the title; each working row its mark, nothing more: no ring turns (#5380).
    assert!(shown(cx, "activity-sessions-words-1 waiting for you · 3 working"), "the section's words, once, what waits on you first");
    for session in ["ses_signup", "ses_gem", "ses_grok"] {
        assert!(!shown(cx, &format!("activity-working-{session}")), "{session}'s mark doesn't turn");
    }
    assert!(!shown(cx, "activity-session-status-Working"), "no Working on any row");
    assert!(shown(cx, "activity-session-asking-ses_cms") && !shown(cx, "activity-working-ses_cms"), "what waits on you has its dot");
    assert!(!shown(cx, "activity-session-status-Waiting for you"), "said in the title, not on its row");

    // The finished sessions' filter: one size, picked or not.
    click(cx, "activity-finished-sessions");
    let sizes = |cx: &mut VisualTestContext| ["all", "failed", "stopped"].map(|filter| bounds(cx, &format!("activity-finished-filter-{filter}")).unwrap().size);
    let before = sizes(cx);
    assert!(before.iter().all(|size| size.height == before[0].height && (size.width - before[0].width).abs() <= px(1.)), "every choice one size: {before:?}");
    click(cx, "activity-finished-filter-failed");
    assert_eq!(sizes(cx), before, "picking one changes no size");
    assert!(shown(cx, "activity-session-status-Failed") && !shown(cx, "activity-session-ses_dark"));

    // No filled count chips: what else there is, said on a "View all" row like any other.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_lighthouse", window, cx));
    cx.run_until_parked();
    for chip in ["activity-more-docs", "activity-more-data", "activity-more-code", "activity-more-files"] {
        assert!(!shown(cx, chip), "no {chip} chip");
    }
    let file = (1..=6).find_map(|i| bounds(cx, &format!("activity-output-art_doc_{i:024}"))).expect("a file's row");
    let view_all = bounds(cx, "activity-see-all-outputs").expect("View all");
    assert_eq!((view_all.left(), view_all.size), (file.left(), file.size), "View all is a row as the files' are");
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
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-outputs-header") && shown(cx, "activity-processes-header"), "what's live and Outputs show at first");
    assert!(!shown(cx, "activity-side-chats-header"), "side chats wait until chosen");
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

    click(cx, "activity-customize-back");
    assert!(!shown(cx, "activity-outputs-header") && shown(cx, "activity-side-chats-header") && shown(cx, "activity-processes-header"));

    // Another conversation's Activity shows the same (the column stays open as you go).
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_dark", window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-outputs-header") && shown(cx, "conversation-activity-popover"));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "activity-outputs-header") && shown(cx, "activity-side-chats-header"));
}

/// A folded section stays as the user left it while sessions start and end and the card is closed
/// and opened again (#5068): only a click changes it.
#[gpui::test]
fn folds_stay_as_left_while_sessions_start_and_end(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    made(&stand_in);
    let sessions = |n: usize| (0..n).map(|ix| json!({ "session": format!("ses_w{ix}"), "title": format!("Task {ix}"), "state": "working" })).collect::<Vec<_>>();
    let at_work = |n: usize| json!({ "commands": [], "subagents": [], "activity": { "working": n, "asking": 0, "sessions": sessions(n) } });
    stand_in.set_background("ses_signup", at_work(6), &[]);
    let (workspace, cx) = conversation(cx, &stand_in, "ses_signup");
    let bars = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    click(cx, "conversation-activity-button");
    assert!(!shown(cx, "activity-session-ses_w5"), "the first few at first");
    click(cx, "activity-fold-outputs");
    assert!(!shown(cx, "activity-output-art_doc_000000000000000000000001"));

    // One ends, then two start: nothing the user left changes.
    for n in [3, 7] {
        stand_in.set_background("ses_signup", at_work(n), &[]);
        bars.update(cx, |bars, cx| bars.read_at_once(cx));
        cx.run_until_parked();
    }
    assert!(shown(cx, "activity-outputs-header") && !shown(cx, "activity-output-art_doc_000000000000000000000001"), "Outputs still folded");

    // Closed and opened again, the same.
    reopen_activity(cx);
    assert!(!shown(cx, "activity-output-art_doc_000000000000000000000001"));
    click(cx, "activity-fold-outputs");
    assert!(shown(cx, "activity-output-art_doc_000000000000000000000001"), "the user's click opens it");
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
    let line = bounds(cx, "activity-session-ses_w0-hover").unwrap();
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
    click(cx, "activity-see-all-outputs");
    click(cx, "activity-outputs-tab-images");
    assert!(shown(cx, "activity-output-pic_4"));
}

/// #5505: Outputs says how many there are in all, as its box counts them (not the page it read, which
/// stops at 200), and the last of its pictures says how many more there are; View all follows its
/// pages. An older box that gives no count gets no number, never the page's length.
#[gpui::test]
fn outputs_say_how_many_there_are_in_all_and_how_many_more_pictures(cx: &mut TestAppContext) {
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
    assert!(shown(cx, "activity-outputs-count-309"), "the true total, not the 200 of a page");
    let strip = bounds(cx, "activity-media-strip").expect("its pictures");
    let tiles = (0..9).filter(|i| bounds(cx, &format!("activity-output-pic_{i}")).is_some_and(|tile| tile.right() <= strip.right() + px(0.5))).count();
    assert!(tiles >= 3, "{tiles}");
    assert!(shown(cx, &format!("activity-pictures-more-{}", 9 - tiles)), "the rest of the nine, on the last of the {tiles}");
    // It opens all of them, and the next page is followed from there.
    click(cx, &format!("activity-output-pic_{}", tiles - 1));
    assert!(shown(cx, "activity-all-outputs") && shown(cx, "activity-outputs-tab-images"), "the last tile opens View all");
}

#[gpui::test]
fn an_older_box_with_no_count_says_no_number_and_no_more(cx: &mut TestAppContext) {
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
    assert!(shown(cx, "activity-media-strip"));
    assert!(!(0..400).any(|n| shown(cx, &format!("activity-outputs-count-{n}"))), "no number the box didn't say");
    assert!(!(0..20).any(|n| shown(cx, &format!("activity-pictures-more-{n}"))), "no more it didn't count");
}

/// With over two hundred of everything (#5314), each section shows a few rows and "Show all", which
/// opens all of them in a list of their own drawn as it scrolls (never inline); Processes says how
/// many in its heading; finished subagents are counted; Customize stays near the top.
#[gpui::test]
fn activity_caps_every_section_and_lists_all_of_one_apart(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::conversation(&stand_in, "ses_signup", NOW);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");

    for (first, sixth, all) in [
        ("activity-session-ses_many_004", "activity-session-ses_many_005", "activity-show-all-sessions"),
        ("activity-side-chat-ses_many_side004", "activity-side-chat-ses_many_side005", "activity-show-all-side-chats"),
        ("activity-process-sh_many_004", "activity-process-sh_many_005", "activity-show-all-processes"),
    ] {
        assert!(shown(cx, first) && !shown(cx, sixth), "{all}: the first five");
        assert!(shown(cx, all), "{all}");
    }
    assert!(shown(cx, "activity-processes-count-216"), "how many run, in its heading");
    assert!(shown(cx, "activity-subagents-done"), "finished subagents counted");
    let customize = bounds(cx, "activity-customize").expect("Customize");
    assert!(customize.origin.y < px(1200.), "Customize within the window, not after hundreds of rows: {customize:?}");

    // All of them in a list of their own, only those in view drawn.
    click(cx, "activity-show-all-processes");
    assert!(shown(cx, "activity-all-processes") && shown(cx, "activity-all-count-216"));
    assert!(shown(cx, "activity-process-sh_many_005"), "past the card's five");
    assert!(!shown(cx, "activity-process-sh_many_215"), "the last isn't drawn until it's scrolled to");
    assert!(!shown(cx, "activity-sessions-header"), "not inline: the list in the card's place");
    // (Its middle gives way, its end shows: the text keeps the whole command, drawn cut.)
    assert!(shown(cx, "activity-process-sh_many_005-text"));
    let list = bounds(cx, "activity-all-list").expect("the list");
    let card = bounds(cx, "conversation-activity-popover").expect("the card");
    assert!(list.bottom() <= card.bottom() + px(1.), "the list scrolls within the card: {list:?} {card:?}");
    click(cx, "activity-all-back");
    assert!(shown(cx, "activity-sessions-header") && !shown(cx, "activity-all-processes"));

    click(cx, "activity-show-all-sessions");
    assert!(shown(cx, "activity-all-sessions") && shown(cx, "activity-session-ses_many_005"));
    click(cx, "activity-all-back");
    click(cx, "activity-show-all-side-chats");
    assert!(shown(cx, "activity-all-side-chats") && shown(cx, "activity-side-chat-ses_many_side005"));
}

#[gpui::test]
fn activity_scrolls_with_the_wheel_and_a_click_on_its_edge_keeps_our_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::conversation(&stand_in, "ses_signup", NOW);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    cx.simulate_resize(size(px(1240.), px(820.)));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    let card = bounds(cx, "conversation-activity-popover").unwrap();
    let heading = bounds(cx, "activity-sessions-header").unwrap();
    cx.simulate_click(gpui::point(card.right() - px(2.), card.bottom() - px(16.)), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(bounds(cx, "activity-sessions-header"), Some(heading));

    cx.simulate_mouse_move(card.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_event(gpui::ScrollEvent { position: card.center(), delta: gpui::ScrollDelta::Lines(gpui::point(0., -100.)), ..Default::default() });
    cx.run_until_parked();
    assert!(bounds(cx, "activity-sessions-header").unwrap().top() < heading.top());
    assert!(bounds(cx, "activity-customize").unwrap().bottom() <= card.bottom());
}

/// The Sessions heading is drawn as its box words it, never made of its rows: whole in a wide card,
/// its shorter words in a narrow one.
#[gpui::test]
fn the_sessions_heading_is_drawn_as_the_box_words_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({ "activity": {
        "working": 1, "asking": 0, "sessions": [{ "session": "ses_cms", "title": "Move the blog", "state": "working" }],
        "words": [{ "text": "Two need a look", "short": "Two", "attention": true }, { "text": ", five busy" }],
    } }), &[]);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-session-ses_cms"));
    assert!(shown(cx, "activity-sessions-words-Two need a look, five busy"), "as sent");
    assert!(shown(cx, "activity-sessions-words-waiting") && shown(cx, "activity-sessions-words-working"));
    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    assert!(shown(cx, "activity-sessions-words-Two, five busy"), "its shorter words in a narrow card");
}

/// A bot's card at the smallest window (720 px, #5314): the chat keeps its narrowest beside it; the
/// Sessions heading says what waits on you first and whole, the working count giving way before
/// Stop All; and the pictures' "+N" tile stays within the card.
#[gpui::test]
fn a_narrow_activity_card_keeps_the_waiting_count_and_the_chat_readable(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::bot(&stand_in, "bot_mira", "ses_mira", NOW);
    let (_, cx) = open(cx, stand_in);
    click(cx, "rail-bots");
    click(cx, "bot-bot_mira");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-sessions-words-72 waiting for you · 144 working"), "what waits on you first");
    let (waiting, working) = (bounds(cx, "activity-sessions-words-waiting").unwrap(), bounds(cx, "activity-sessions-words-working").unwrap());
    assert!(waiting.right() <= working.left() + px(1.));

    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    let content = bounds(cx, "workspace-content").expect("the chat");
    assert!(content.size.width >= px(359.), "the chat keeps its narrowest: {content:?}");
    let card = bounds(cx, "conversation-activity-popover").expect("the card");
    assert!(shown(cx, "activity-sessions-words-72 waiting · 144 working"), "shorter in a narrow card");
    // (Whole: ending before its heading's chevron, which ends before Stop All.)
    let waiting = bounds(cx, "activity-sessions-words-waiting").unwrap();
    let heading = bounds(cx, "activity-fold-sessions").unwrap();
    assert!(waiting.right() <= heading.right() - px(16.), "whole, before Stop All: {waiting:?} {heading:?}");
    assert!(waiting.left() > card.left() && waiting.right() < card.right());

    let strip = bounds(cx, "activity-media-strip").expect("its pictures");
    assert!(strip.right() < card.right(), "its row within the card: {strip:?} {card:?}");
    let tiles: Vec<_> = (0..216).step_by(3).filter_map(|ix| bounds(cx, &format!("activity-output-art_many_{ix:018}"))).collect();
    assert!(!tiles.is_empty());
    for tile in tiles.iter().chain((0..216).find_map(|n| bounds(cx, &format!("activity-pictures-more-{n}"))).iter()) {
        assert!(tile.right() <= strip.right() + px(0.5), "each tile and +N within its row: {tile:?} {strip:?}");
    }
}

#[gpui::test]
fn activity_acknowledged_failures_stay_in_history_without_a_red_count(cx: &mut TestAppContext) {
    for acknowledged in [false, true] {
        let stand = StandIn::at(Replies::Never, NOW);
        stand.set_background("ses_mira", json!({"commands":[],"subagents":[], "finished":[
            {"session":"ses_dark", "title":"Dark mode", "state":"failed", "folder":WEBSITE, "depth":1, "startedBy":"bot_mira", "tokens":12, "started":NOW - 1000., "acknowledged":acknowledged}
        ]}), &[]);
        let (_, cx) = open(cx, stand);
        click(cx, "rail-bots");
        click(cx, "bot-bot_mira");
        click(cx, "conversation-activity-button");
        assert_eq!(shown(cx, "activity-unread-failures"), !acknowledged);
        click(cx, "activity-finished-sessions");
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

#[gpui::test]
fn activity_with_more_rows_than_fit_still_scrolls(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    kuvo::stand_in::activity_many::conversation(&stand_in, "ses_signup", NOW);
    let (_, cx) = conversation(cx, &stand_in, "ses_signup");
    cx.simulate_resize(size(px(1240.), px(820.)));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    assert!(wheel_moves(cx, "activity-sessions-header") > px(0.), "more than fits scrolls");
}
