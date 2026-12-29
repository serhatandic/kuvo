//! A bot's page while its computer can't simply be asked: on its way, silent, away, or asleep and
//! woken by a change. Every tab says so in its own place, and what's written is never lost.

use super::*;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use std::time::Duration;

const TABS: [&str; 4] = ["work", "job", "memory", "settings"];
const DEVBOX: &str = "key_devbox";
const CONNECT: &str = "kuvo/computers/key_devbox/connect";
const NOTES: &str = "kuvo/bots/bot_docs/memory";
const PAGE: &str = "kuvo/bots/bot_docs/page";

/// Docs, on devbox.
fn on_devbox(local: &StandIn) -> StandIn {
    let owner = local.peer_box("key_devbox").unwrap();
    local.move_bot("bot_docs", "devbox");
    owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
    owner.set_bot_memory("bot_docs", Some("Ship on Friday."));
    owner
}

/// devbox is a rented computer that sleeps, until a test says how its wake ends.
fn asleep(local: &StandIn) {
    let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some("key_devbox".into());
    sandbox.row = json!({"reach":"away", "title":"Available"});
    sandbox.said = json!({"standby":{"words":"Standby · wakes automatically"}, "botStatus":{"asleep":true, "words":"Asleep on devbox"}});
    local.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    local.bot_computer_away("bot_docs", Some(NOW - 60_000.));
    local.hold_wakes();
}

fn woken(local: &StandIn, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    local.finish_wake(DEVBOX);
    cx.run_until_parked();
    look_again(workspace, cx);
}

fn not_woken(local: &StandIn, cx: &mut VisualTestContext) {
    local.fail_wake(DEVBOX, "Couldn’t wake devbox.");
    cx.run_until_parked();
}

fn look_again(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let area = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).unwrap().clone());
    area.update(cx, |area, cx| area.shown(cx));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

fn docs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<BotsView> {
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_docs");
    if shown(cx, "bot-chat-settings") {
        click(cx, "bot-chat-settings");
    }
    page(workspace, cx)
}

fn write(cx: &mut VisualTestContext, words: &str) {
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input(words);
    cx.run_until_parked();
}

fn pass(cx: &mut VisualTestContext, seconds: u64) {
    cx.executor().advance_clock(Duration::from_secs(seconds));
    cx.run_until_parked();
}

/// The page read while devbox was there, which sleeps by now, with a note being edited.
fn editing_asleep<'a>(cx: &'a mut TestAppContext, local: &StandIn) -> (StandIn, Entity<Workspace>, Entity<BotsView>, &'a mut VisualTestContext) {
    let owner = on_devbox(local);
    let (workspace, cx) = open(cx, local.clone());
    let page = docs(&workspace, cx);
    click(cx, "bot-tab-memory");
    asleep(local);
    look_again(&workspace, cx);
    (owner, workspace, page, cx)
}

#[gpui::test]
fn saving_a_note_wakes_a_sleeping_computer_and_goes_there_once(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let (owner, workspace, page, cx) = editing_asleep(cx, &local);
    // Reading it wakes nothing.
    assert!(shown(cx, "bot-lives-devbox, asleep") && !shown(cx, "bot-standing-Saving a change wakes devbox"));
    for tab in TABS {
        click(cx, &format!("bot-tab-{tab}"));
        assert!(!shown(cx, "page-failed") && !shown(cx, "page-away") && !shown(cx, "page-loading"), "{tab}");
    }
    assert!(local.seen_at("POST", CONNECT).is_empty());

    click(cx, "bot-tab-memory");
    click(cx, "bot-note-edit");
    click(cx, "bot-memory-field");
    write(cx, "Ship on Monday.");
    let sent = owner.seen_at("PUT", NOTES).len();
    click(cx, "bot-memory-save");
    assert_eq!(local.seen_at("POST", CONNECT).len(), 1);
    assert!(shown(cx, "bot-standing-Waking devbox…") && shown(cx, "bot-memory-field"));
    assert_eq!(owner.seen_at("PUT", NOTES).len(), sent, "nothing goes to a computer that sleeps");
    pass(cx, 20);
    assert_eq!(owner.seen_at("PUT", NOTES).len(), sent);

    woken(&local, &workspace, cx);
    assert_eq!(bodies(&owner, "PUT", NOTES), [json!({"file":"MEMORY.md","revision":"revision-Ship on Friday.","text":"Ship on Monday.","base":{"text":"Ship on Friday."}})]);
    assert!(bodies(&local, "PUT", NOTES).is_empty());
    assert_eq!(owner.bot_note("bot_docs", "MEMORY.md").as_deref(), Some("Ship on Monday."));
    assert!(!shown(cx, "bot-memory-field") && shown(cx, "bot-lives-devbox"));
    assert!(page.read_with(cx, |page, cx| page.note_words(cx)).is_none());
    pass(cx, 200);
    assert_eq!(owner.seen_at("PUT", NOTES).len(), 1);
}

#[gpui::test]
fn a_computer_that_doesnt_wake_leaves_the_words_to_save_again(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let (owner, workspace, page, cx) = editing_asleep(cx, &local);
    click(cx, "bot-note-edit");
    click(cx, "bot-memory-field");
    write(cx, "Ship on Monday.");
    click(cx, "bot-memory-save");
    not_woken(&local, cx);
    pass(cx, 300);
    assert_eq!(local.seen_at("POST", CONNECT).len(), 1, "it isn't asked for again by itself");
    assert!(owner.seen_at("PUT", NOTES).is_empty());
    assert!(shown(cx, "bot-memory-lost") && !shown(cx, "bot-standing-Saving a change wakes devbox"));
    assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some("Ship on Monday."));

    // Again, and this time it does.
    click(cx, "bot-memory-save");
    assert_eq!(local.seen_at("POST", CONNECT).len(), 2);
    woken(&local, &workspace, cx);
    assert!(!shown(cx, "bot-memory-field"));
    assert_eq!(owner.bot_note("bot_docs", "MEMORY.md").as_deref(), Some("Ship on Monday."));
}

#[gpui::test]
fn a_job_saved_to_a_sleeping_computer_waits_for_it_though_another_bot_is_shown(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let (owner, workspace, _page, cx) = editing_asleep(cx, &local);
    click(cx, "bot-tab-job");
    let edit = if shown(cx, "bot-job-write") { "bot-job-write" } else { "bot-job-edit" };
    click(cx, edit);
    write(cx, "Keep the guide up to date.");
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-standing-Waking devbox…") && shown(cx, "bot-job-details"));
    assert!(owner.seen_at("PATCH", "kuvo/bots/bot_docs").is_empty());
    let page = bot(&workspace, cx, "bot_mira");
    woken(&local, &workspace, cx);
    assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), [json!({"jobDetails":"Keep the guide up to date.","jobBase":""})]);
    assert!(local.seen_at("PATCH", "kuvo/bots/bot_docs").is_empty() && local.seen_at("PATCH", "kuvo/bots/bot_mira").is_empty());
    assert_eq!(page.read_with(cx, |page, _| page.bot().map(|bot| bot.id.clone())).as_deref(), Some("bot_mira"));
}

#[gpui::test]
fn a_page_never_read_wakes_its_sleeping_computer_once(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = on_devbox(&local);
    asleep(&local);
    let (workspace, cx) = open(cx, local.clone());
    let page = docs(&workspace, cx);
    assert!(shown(cx, "elsewhere-head-bot_docs") && shown(cx, "bot-standing-Waking devbox…") && shown(cx, "page-loading"));
    let asked = local.seen_at("POST", CONNECT).len();
    look_again(&workspace, cx);
    assert_eq!((asked, local.seen_at("POST", CONNECT).len()), (1, 1));
    assert!(owner.seen_at("GET", PAGE).is_empty());

    not_woken(&local, cx);
    for tab in TABS {
        click(cx, &format!("bot-tab-{tab}"));
        assert!(shown(cx, "page-failed"), "{tab}");
    }
    pass(cx, 300);
    assert_eq!(local.seen_at("POST", CONNECT).len(), 1, "it's asked for once");
    click(cx, "page-failed-retry");
    assert_eq!(local.seen_at("POST", CONNECT).len(), 2);
    assert!(!shown(cx, "page-failed"));
    woken(&local, &workspace, cx);
    assert!(page.read_with(cx, |page, _| page.bot().is_some()));
    click(cx, "bot-tab-work");
    assert!(shown(cx, "bot-section-sessions"));
}

/// What isn't there while its computer is away was only so when that was last online.
#[gpui::test]
fn an_empty_page_never_says_theres_nothing_while_its_computer_is_away(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = on_devbox(&local);
    owner.set_bot_memory("bot_docs", None);
    owner.set_bot_work("bot_docs", vec![json!({ "session": "ses_guide", "title": "Update the guide", "folder": "/home/sam/guide", "state": "finished", "started": NOW - 3_600_000. })]);
    let (workspace, cx) = open(cx, local.clone());
    let page = docs(&workspace, cx);
    let none = |page: &Entity<BotsView>, cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.lines_said());
    click(cx, "bot-tab-work");
    assert!(none(&page, cx).iter().all(|words| !words.contains("last online")), "{:?}", none(&page, cx));
    assert!(!none(&page, cx).is_empty());

    local.bot_computer_away("bot_docs", Some(NOW - 60_000.));
    look_again(&workspace, cx);
    assert_eq!(none(&page, cx), ["There were none when devbox was last online."]);
    // None of the empty pages invites to anything, either.
    for (tab, empty, action) in [("job", "job-empty", "bot-job-write"), ("memory", "memory-empty", "bot-memory-tell")] {
        click(cx, &format!("bot-tab-{tab}"));
        assert!(shown(cx, empty) && !shown(cx, action), "{tab}");
    }
}

#[gpui::test]
fn a_page_never_read_says_on_every_tab_that_its_computer_is_away(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = on_devbox(&local);
    owner.set_down(true);
    local.bot_computer_away("bot_docs", Some(NOW - 60_000.));
    let (workspace, cx) = open(cx, local.clone());
    docs(&workspace, cx);
    assert!(shown(cx, "elsewhere-head-bot_docs"));
    for tab in TABS {
        click(cx, &format!("bot-tab-{tab}"));
        assert!(shown(cx, "page-away") && !shown(cx, "page-failed") && !shown(cx, "page-loading") && !shown(cx, "memory-empty") && !shown(cx, "job-empty"), "{tab}");
    }
    assert!(!shown(cx, "bot-delete-button") && !shown(cx, "bot-name-field"));
    pass(cx, 120);
    assert!(local.seen_at("POST", CONNECT).is_empty());
    assert!(owner.seen_at("GET", PAGE).is_empty() && owner.seen_at("GET", NOTES).is_empty());

    owner.set_down(false);
    local.bot_computer_away("bot_docs", None);
    look_again(&workspace, cx);
    assert!(!shown(cx, "page-away") && shown(cx, "bot-name-field"));
}
