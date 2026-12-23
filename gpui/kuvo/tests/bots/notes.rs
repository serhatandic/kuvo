//! A bot's Memory tab: its notes to read, to open and to edit, and what happens to someone's words
//! when the bot writes the same note, its computer goes away or it's an older one.

use super::*;
use gpui::{ScrollDelta, ScrollEvent, point};

const HEAD: &str = "---\nname: shipping\ndescription: When we ship\nmetadata:\n  type: project\n---\n\n";
const SHIP: &str = "memory/shipping.md";
const NOTES: &str = "kuvo/bots/bot_mira/memory";

fn mira(stand_in: &StandIn) {
    stand_in.set_bot_memory("bot_mira", Some("Sam likes short answers.\n\nSee [how we ship](memory/shipping.md)."));
    stand_in.write_bot_note("bot_mira", SHIP, &format!("{HEAD}Monday\nTuesday\nWednesday\nThursday\nFriday\n"), 30.);
    stand_in.write_bot_note("bot_mira", "memory/quiet-hours.md", "Nothing after eight.", 5.);
}

fn memory<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, Entity<BotsView>, &'a mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-memory");
    (workspace, page, cx)
}

fn write(cx: &mut VisualTestContext, words: &str) {
    click(cx, "bot-memory-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input(words);
    cx.run_until_parked();
}

fn edit(cx: &mut VisualTestContext, file: &str, words: &str) {
    if !shown(cx, "bot-note-edit") {
        click(cx, &format!("bot-note-{file}"));
    }
    click(cx, "bot-note-edit");
    write(cx, words);
}

fn reads(stand_in: &StandIn) -> Vec<String> {
    stand_in.seen_at("GET", NOTES).into_iter().map(|seen| seen.path).collect()
}

fn text(file: &str) -> String {
    format!("bot-note-text-{file}")
}

#[gpui::test]
fn every_note_opens_at_once_and_only_what_changed_is_read_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_mira");
    // The list, as the page opens and not for its chat; the page itself leaves them out.
    assert_eq!(reads(&stand_in), [NOTES]);
    assert!(stand_in.seen_at("GET", "kuvo/bots/bot_mira/page").iter().all(|seen| seen.path.ends_with("?memory=apart")));

    // Their texts, all at once, as Memory opens.
    click(cx, "bot-tab-memory");
    let first = reads(&stand_in);
    assert!(first.len() == 2 && first[1].contains("texts=all") && first[1].contains("known="), "{first:?}");
    assert!(shown(cx, "bot-notes-always") && shown(cx, "bot-notes-looked-up"));
    let tops: Vec<Pixels> = ["bot-note-MEMORY.md", "bot-note-memory/quiet-hours.md", "bot-note-memory/shipping.md"].iter().map(|row| bounds(cx, row).unwrap_or_else(|| panic!("{row}")).top()).collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "the main notes, then the newest change first");
    let before = reads(&stand_in).len();
    for file in ["MEMORY.md", "memory/quiet-hours.md", SHIP] {
        assert!(!shown(cx, &text(file)));
        click(cx, &format!("bot-note-{file}"));
        assert!(shown(cx, &text(file)), "{file}");
    }
    // They stay open beside each other, and nothing more was asked.
    assert!(shown(cx, &text("MEMORY.md")) && reads(&stand_in).len() == before);
    // Its own summary stays over an open note; one made from its words doesn't.
    assert!(shown(cx, "bot-note-gist-memory/shipping.md") && !shown(cx, "bot-note-gist-MEMORY.md"));
    click(cx, "bot-note-MEMORY.md");
    assert!(!shown(cx, &text("MEMORY.md")) && shown(cx, &text(SHIP)));

    // One changed: the list again, and that one's text only.
    stand_in.write_bot_note("bot_mira", "memory/quiet-hours.md", "Nothing after nine.", 0.);
    click(cx, "bot-tab-work");
    let before = reads(&stand_in).len();
    click(cx, "bot-tab-memory");
    let since = reads(&stand_in)[before..].to_vec();
    assert_eq!(since.len(), 2, "{since:?}");
    assert!(!since[0].contains("&text") && since[1].contains("text=memory%2Fquiet-hours.md") && since[1].matches("text=").count() == 1, "{since:?}");
    // Nothing changed: asked once, with what's known.
    click(cx, "bot-tab-work");
    click(cx, "bot-tab-memory");
    assert_eq!(reads(&stand_in).len(), before + 3);
}

#[gpui::test]
fn a_saved_note_keeps_the_header_it_was_never_shown(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (_workspace, _page, cx) = memory(cx, &stand_in);
    let first = bounds(cx, "bot-note-MEMORY.md");
    click(cx, "bot-note-memory/shipping.md");
    let read = bounds(cx, &text(SHIP)).unwrap();
    click(cx, "bot-note-edit");
    // Its words stay where they were read, in a field around them; what it says in short is its own.
    assert!(shown(cx, "bot-memory-summary") && shown(cx, "bot-memory-field"));
    assert!((bounds(cx, "bot-memory-field").unwrap().left() + px(13.) - read.left()).abs() <= px(1.));
    write(cx, "On Mondays.");
    click(cx, "bot-memory-summary");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("The day we ship");
    click(cx, "bot-memory-save");
    assert!(!shown(cx, "bot-memory-field") && shown(cx, &text(SHIP)));
    assert_eq!(bounds(cx, "bot-note-MEMORY.md"), first);
    let saved = stand_in.bot_note("bot_mira", SHIP).unwrap();
    assert_eq!(saved, "---\nname: shipping\ndescription: \"The day we ship\"\nmetadata:\n  type: project\n---\n\nOn Mondays.");
    assert!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").is_empty());
    // It can be edited again from what was saved.
    edit(cx, SHIP, "On Tuesdays.");
    cx.simulate_keystrokes("cmd-enter");
    cx.run_until_parked();
    assert!(stand_in.bot_note("bot_mira", SHIP).unwrap().ends_with("---\n\nOn Tuesdays."));
}

#[gpui::test]
fn what_the_bot_wrote_elsewhere_in_the_note_is_kept_too(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (_workspace, _page, cx) = memory(cx, &stand_in);
    edit(cx, SHIP, "MONDAY\nTuesday\nWednesday\nThursday\nFriday\n");
    stand_in.write_bot_note("bot_mira", SHIP, &format!("{HEAD}Monday\nTuesday\nWednesday\nThursday\nFRIDAY\n"), 0.);
    click(cx, "bot-memory-save");
    assert!(!shown(cx, "bot-memory-conflict") && shown(cx, &text(SHIP)));
    assert_eq!(stand_in.bot_note("bot_mira", SHIP).unwrap(), format!("{HEAD}MONDAY\nTuesday\nWednesday\nThursday\nFRIDAY\n"));
}

#[gpui::test]
fn two_versions_of_the_same_lines_are_picked_between_and_neither_is_lost(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (_workspace, page, cx) = memory(cx, &stand_in);
    let words = |cx: &mut VisualTestContext| page.read_with(cx, |page, cx| page.note_words(cx));
    edit(cx, SHIP, "Mine");
    stand_in.write_bot_note("bot_mira", SHIP, "Theirs", 0.);
    click(cx, "bot-memory-save");
    assert!(shown(cx, "bot-memory-conflict") && shown(cx, "bot-memory-conflict-theirs") && shown(cx, "bot-memory-conflict-yours"));
    assert!(!shown(cx, "bot-memory-save"), "picked first");
    assert_eq!((stand_in.bot_note("bot_mira", SHIP).as_deref(), words(cx).as_deref()), (Some("Theirs"), Some("Mine")));

    // The bot's: mine goes, with a way back to it.
    click(cx, "bot-memory-theirs");
    assert!(!shown(cx, "bot-memory-field") && shown(cx, "bot-undo"));
    click(cx, "bot-undo");
    assert_eq!(words(cx).as_deref(), Some("Mine"));
    assert_eq!(stand_in.bot_note("bot_mira", SHIP).as_deref(), Some("Theirs"));

    // It's asked again rather than written over; mine is then saved over that version only.
    click(cx, "bot-memory-save");
    assert!(shown(cx, "bot-memory-conflict"));
    stand_in.write_bot_note("bot_mira", SHIP, "Theirs again", 0.);
    click(cx, "bot-memory-mine");
    assert!(shown(cx, "bot-memory-conflict"), "a newer change of the bot's is asked about too");
    click(cx, "bot-memory-mine");
    assert!(!shown(cx, "bot-memory-conflict") && !shown(cx, "bot-memory-field"));
    assert_eq!(stand_in.bot_note("bot_mira", SHIP).as_deref(), Some("Mine"));
}

#[gpui::test]
fn a_note_the_bot_removed_meanwhile_can_be_saved_again_or_let_go(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (_workspace, page, cx) = memory(cx, &stand_in);
    edit(cx, SHIP, "Mine");
    stand_in.remove_bot_note("bot_mira", SHIP);
    // A read in between leaves what's being written where it is.
    page.update(cx, |page, cx| page.read(cx));
    cx.run_until_parked();
    assert!(shown(cx, "bot-memory-field"));
    click(cx, "bot-memory-save");
    assert!(shown(cx, "bot-memory-conflict") && !shown(cx, "bot-memory-conflict-theirs"));
    click(cx, "bot-memory-theirs");
    assert!(!shown(cx, "bot-note-memory/shipping.md"));
    click(cx, "bot-undo");
    assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some("Mine"));
    click(cx, "bot-memory-save");
    click(cx, "bot-memory-mine");
    assert_eq!(stand_in.bot_note("bot_mira", SHIP).as_deref(), Some("Mine"));
    assert!(shown(cx, "bot-note-memory/shipping.md") && !shown(cx, "bot-memory-field"));
}

#[gpui::test]
fn cancel_lets_the_words_go_and_undo_brings_them_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (_workspace, page, cx) = memory(cx, &stand_in);
    click(cx, "bot-note-memory/shipping.md");
    click(cx, "bot-note-edit");
    // Nothing written: Escape leaves, and there's nothing to undo.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "bot-memory-field") && !shown(cx, "bot-undo"));
    edit(cx, SHIP, "Mine");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "bot-memory-field"), "Escape never lets words go");
    click(cx, "bot-memory-cancel");
    assert!(!shown(cx, "bot-memory-field") && shown(cx, "bot-undo"));
    click(cx, "bot-undo");
    assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some("Mine"));
    // Another tab, and another note: its words wait in it, marked.
    click(cx, "bot-tab-work");
    click(cx, "bot-tab-memory");
    assert!(!shown(cx, "bot-memory-field") && shown(cx, "bot-note-when-memory/shipping.md"));
    click(cx, "bot-note-edit");
    assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some("Mine"));
    assert!(bodies(&stand_in, "PUT", NOTES).is_empty());
}

#[gpui::test]
fn what_is_open_belongs_to_its_bot(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    stand_in.set_bot_memory("bot_release", Some("Release notes"));
    let (workspace, page, cx) = memory(cx, &stand_in);
    click(cx, "bot-note-memory/shipping.md");
    let held = page.update(cx, |page, _| page.hold_read("read-notes"));
    click(cx, "bot-tab-memory");
    bot(&workspace, cx, "bot_release");
    click(cx, "bot-tab-memory");
    drop(held);
    cx.run_until_parked();
    // Its only note is open, to read at once.
    assert!(shown(cx, "bot-note-text-MEMORY.md") && !shown(cx, "bot-note-memory/shipping.md"));
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-memory");
    assert!(shown(cx, "bot-note-memory/shipping.md") && !shown(cx, &text(SHIP)));
}

#[gpui::test]
fn a_link_opens_the_note_it_names(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    let (_workspace, page, cx) = memory(cx, &stand_in);
    page.update(cx, |page, cx| page.follow_note("memory/shipping.md", cx));
    cx.run_until_parked();
    assert!(shown(cx, &text(SHIP)));
    page.update(cx, |page, cx| page.follow_note("memory/nowhere.md", cx));
}

#[gpui::test]
fn the_tabs_and_the_title_of_what_is_read_stay_in_view(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    stand_in.write_bot_note("bot_mira", SHIP, &"A line of it.\n\n".repeat(120), 0.);
    let (_workspace, _page, cx) = memory(cx, &stand_in);
    click(cx, "bot-note-memory/shipping.md");
    let page = bounds(cx, "bots-page").unwrap();
    let scroll = |cx: &mut VisualTestContext, by: f32| {
        cx.simulate_event(ScrollEvent { position: page.center(), delta: ScrollDelta::Pixels(point(px(0.), px(by))), ..Default::default() });
        cx.run_until_parked();
    };
    scroll(cx, -1500.);
    let tabs = bounds(cx, "bot-tab-line").unwrap();
    let head = bounds(cx, "bot-note-memory/shipping.md").unwrap();
    assert_eq!(tabs.top(), page.top());
    assert_eq!(head.top(), tabs.bottom());
    // It's the same row: closed from there.
    click(cx, "bot-note-memory/shipping.md");
    assert!(!shown(cx, &text(SHIP)) && shown(cx, "bot-note-memory/quiet-hours.md"));
}

#[gpui::test]
fn a_first_read_that_fails_says_so_and_a_later_one_keeps_the_notes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    mira(&stand_in);
    stand_in.bot_notes_readable(false);
    let (_workspace, page, cx) = memory(cx, &stand_in);
    assert!(shown(cx, "memory-failed") && !shown(cx, "memory-empty") && !shown(cx, "bot-note-MEMORY.md"));
    let held = page.update(cx, |page, _| page.hold_read("read-notes"));
    stand_in.bot_notes_readable(true);
    click(cx, "memory-failed-retry");
    assert!(shown(cx, "memory-failed"), "nothing jumps while it's tried");
    drop(held);
    cx.run_until_parked();
    assert!(!shown(cx, "memory-failed") && shown(cx, "bot-note-MEMORY.md"));
    stand_in.bot_notes_readable(false);
    click(cx, "bot-tab-work");
    click(cx, "bot-tab-memory");
    assert!(shown(cx, "memory-stale") && shown(cx, "bot-note-MEMORY.md"));
    click(cx, "bot-note-memory/shipping.md");
    assert!(shown(cx, &text(SHIP)));
}

#[gpui::test]
fn loading_empty_and_unreadable_notes_say_what_they_are(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_memory("bot_mira", None);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-bots");
    let page = page(&workspace, cx);
    let held = page.update(cx, |page, _| page.hold_read("read-notes"));
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-memory");
    assert!(shown(cx, "memory-loading") && !shown(cx, "memory-empty"));
    drop(held);
    cx.run_until_parked();
    assert!(shown(cx, "memory-empty") && !shown(cx, "memory-loading"));

    stand_in.break_bot_note("bot_mira", "memory/picture.md");
    stand_in.write_bot_note("bot_mira", "memory/a.md", "A", 0.);
    stand_in.bot_notes_partly(Some("Couldn’t check the memory folder."));
    click(cx, "bot-tab-work");
    click(cx, "bot-tab-memory");
    assert!(shown(cx, "memory-partial") && shown(cx, "bot-note-memory/a.md"));
    click(cx, "bot-note-memory/picture.md");
    assert!(!shown(cx, "bot-note-coming-memory/picture.md") && !shown(cx, "bot-note-edit"));
    // Telling it something starts in its chat.
    stand_in.set_bot_memory("bot_mira", None);
    stand_in.bot_notes_partly(None);
    click(cx, "bot-tab-memory");
    click(cx, "bot-memory-tell");
    assert!(shown(cx, "bot-chat-title"));
}

/// Docs, on another computer, and its page's Memory.
fn docs_elsewhere<'a>(cx: &'a mut TestAppContext, local: &StandIn, prepare: impl FnOnce(&StandIn)) -> (StandIn, Entity<BotsView>, &'a mut VisualTestContext) {
    let owner = local.peer_box("key_devbox").unwrap();
    local.move_bot("bot_docs", "devbox");
    owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
    prepare(&owner);
    let (workspace, cx) = open(cx, local.clone());
    click(cx, "rail-bots");
    click(cx, "elsewhere-bot_docs");
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-memory");
    let page = page(&workspace, cx);
    (owner, page, cx)
}

fn say_again(cx: &mut VisualTestContext, local: &StandIn, page: &Entity<BotsView>) {
    let said = BoxClient::new(local.clone()).bots_said().unwrap();
    page.update(cx, |page, cx| page.set_said(kuvo::areas::Reading::Ready(said), cx));
    cx.run_until_parked();
}

#[gpui::test]
fn another_computers_notes_are_saved_there_and_only_read_while_its_away(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let (owner, page, cx) = docs_elsewhere(cx, &local, |_| {});
    edit(cx, "memory/releases.md", "Ship on Monday.");
    click(cx, "bot-memory-save");
    let route = "kuvo/bots/bot_docs/memory";
    assert!(bodies(&local, "PUT", route).is_empty());
    assert_eq!(bodies(&owner, "PUT", route), vec![
        json!({"file":"memory/releases.md","revision":"revision-Ship on Friday.","text":"Ship on Monday.","base":{"text":"Ship on Friday."}})
    ]);

    // Its computer goes away mid-sentence: the words stay, and nothing offers to save them.
    edit(cx, "memory/releases.md", "Ship on Tuesday.");
    local.bot_computer_away("bot_docs", Some(NOW - 60_000.));
    say_again(cx, &local, &page);
    assert!(shown(cx, "bot-standing-Read only until devbox is back") && shown(cx, "bot-memory-field"));
    click(cx, "bot-memory-save");
    assert_eq!(bodies(&owner, "PUT", route).len(), 1);
    // The other note is there to read, and can't be edited now.
    click(cx, "bot-note-MEMORY.md");
    assert!(shown(cx, "bot-note-text-MEMORY.md") && !shown(cx, "bot-note-edit"));
    assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some("Ship on Tuesday."));
}

#[gpui::test]
fn a_save_that_never_arrived_keeps_the_words_to_save_again(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let (owner, page, cx) = docs_elsewhere(cx, &local, |_| {});
    edit(cx, "memory/releases.md", "Ship on Monday.");
    owner.bot_notes_cut(true);
    click(cx, "bot-memory-save");
    assert!(shown(cx, "bot-memory-lost") && shown(cx, "bot-memory-field"));
    assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some("Ship on Monday."));
    owner.bot_notes_cut(false);
    click(cx, "bot-memory-save");
    assert!(!shown(cx, "bot-memory-lost") && !shown(cx, "bot-memory-field"));
    assert_eq!(owner.bot_note("bot_docs", "memory/releases.md").as_deref(), Some("Ship on Monday."));
}

// COMPAT(2027-06-22): goes with the app's reading of an older computer's page.
#[gpui::test]
fn an_older_computers_notes_stay_on_screen_while_one_is_read_and_are_saved_as_it_takes_them(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let (owner, page, cx) = docs_elsewhere(cx, &local, StandIn::bot_notes_on_page);
    let first = bounds(cx, "bot-note-MEMORY.md");
    assert!(first.is_some() && !shown(cx, "memory-stale") && !shown(cx, "memory-failed"));
    let held = page.update(cx, |page, _| page.hold_page_read());
    click(cx, "bot-note-memory/releases.md");
    assert!(shown(cx, "bot-note-coming-memory/releases.md"));
    assert_eq!(bounds(cx, "bot-note-MEMORY.md"), first);
    drop(held);
    cx.run_until_parked();
    assert!(shown(cx, "bot-note-text-memory/releases.md") && !shown(cx, "bot-note-coming-memory/releases.md"));
    edit(cx, "memory/releases.md", "Ship on Monday.");
    click(cx, "bot-memory-save");
    let route = "kuvo/bots/bot_docs";
    let sent = |file: &str, revision: &str, text: &str| json!({"memory":{"file":file,"revision":revision,"text":text}});
    assert_eq!(bodies(&owner, "PATCH", route), vec![sent("memory/releases.md", "revision-Ship on Friday.", "Ship on Monday.")]);
    assert!(!shown(cx, "bot-memory-field") && shown(cx, "bot-note-text-memory/releases.md"));
    // From its new revision, and turned down where the bot changed it: the words stay.
    edit(cx, "memory/releases.md", "Ship on Tuesday.");
    owner.write_bot_note("bot_docs", "memory/releases.md", "Never ship.", 0.);
    click(cx, "bot-memory-save");
    assert_eq!(bodies(&owner, "PATCH", route).last(), Some(&sent("memory/releases.md", "revision-Ship on Monday.", "Ship on Tuesday.")));
    assert!(shown(cx, "bot-memory-error") && shown(cx, "bot-memory-field"));
    assert_eq!(owner.bot_note("bot_docs", "memory/releases.md").as_deref(), Some("Never ship."));
}
