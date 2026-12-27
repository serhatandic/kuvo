//! A bot's Job tab: its job to read, and to change with Edit and Save. What's written stays until
//! it's saved or let go of, and only Save sends it.

use super::*;

const MIRA: &str = "kuvo/bots/bot_mira";

fn job<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, Entity<BotsView>, &'a mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-job");
    (workspace, page, cx)
}

fn write(cx: &mut VisualTestContext, words: &str) {
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input(words);
    cx.run_until_parked();
}

fn field(page: &Entity<BotsView>, cx: &mut VisualTestContext) -> String {
    page.read_with(cx, |page, cx| page.job_fields().1.read(cx).text().to_owned())
}

#[gpui::test]
fn a_job_is_read_until_edit_and_only_save_sends_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = job(cx, &stand_in);
    let before = name_and_job(&page, cx).2;
    assert!(shown(cx, "bot-job-text") && shown(cx, "bot-job-edit") && !shown(cx, "bot-job-details") && !shown(cx, "bot-standing-Unsaved changes"));

    // Its field takes the keyboard. Nothing's changed yet, so there's nothing to save.
    click(cx, "bot-job-edit");
    assert!(shown(cx, "bot-job-details") && !shown(cx, "bot-job-text"));
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-details"));
    click(cx, "bot-job-details");
    write(cx, "# Review **releases**");

    // Neither Tab, a press beside it, another tab nor another bot sends what's written.
    cx.simulate_keystrokes("tab");
    click(cx, "bot-head");
    click(cx, "bot-tab-settings");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "bot-job-text") && shown(cx, "bot-standing-Unsaved changes"), "the job as the bot has it, and that there's more");
    bot(&workspace, cx, "bot_docs");
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "bot-standing-Unsaved changes") && !shown(cx, "bot-edit-error"));
    assert_eq!(name_and_job(&page, cx).2, before);
    assert!(bodies(&stand_in, "PATCH", MIRA).is_empty());

    // On with it, and Save.
    click(cx, "bot-job-edit");
    assert_eq!(field(&page, cx), "# Review **releases**");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "PATCH", MIRA), vec![json!({ "jobDetails": "# Review **releases**", "jobBase": before })]);
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-job-details") && !shown(cx, "bot-standing-Unsaved changes"));
}

#[gpui::test]
fn cancel_lets_a_jobs_words_go_and_undo_brings_them_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = job(cx, &stand_in);
    let before = name_and_job(&page, cx).2;

    // Escape leaves an edit with nothing in it, and never one with words in it.
    click(cx, "bot-job-edit");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-undo"));
    click(cx, "bot-job-edit");
    write(cx, "Half a thought");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(field(&page, cx), "Half a thought");

    click(cx, "bot-job-cancel");
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-standing-Unsaved changes"));
    click(cx, "bot-undo");
    assert!(shown(cx, "bot-job-details") && !shown(cx, "bot-undo"));
    assert_eq!(field(&page, cx), "Half a thought");
    click(cx, "bot-job-cancel");
    assert_eq!(name_and_job(&page, cx).2, before);
    assert!(bodies(&stand_in, "PATCH", MIRA).is_empty());
}

#[gpui::test]
fn a_bot_without_a_job_offers_to_write_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_release");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "job-empty") && !shown(cx, "bot-job-edit"));
    click(cx, "bot-job-write");
    cx.simulate_input("Tag it and wait for the build.");
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-text") && !shown(cx, "job-empty"));

    // Emptied again: it has none, and says so.
    click(cx, "bot-job-edit");
    cx.simulate_keystrokes("secondary-a backspace");
    click(cx, "bot-job-save");
    assert_eq!(name_and_job(&page, cx).2, "");
    assert!(shown(cx, "job-empty"));
}

#[gpui::test]
fn a_job_that_wasnt_taken_stays_to_be_saved_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = job(cx, &stand_in);
    click(cx, "bot-job-edit");
    write(cx, "Check the shop each morning.");
    stand_in.bots_changeable(false);
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-details") && shown(cx, "bot-edit-error"));
    assert_eq!(field(&page, cx), "Check the shop each morning.");
    stand_in.bots_changeable(true);
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-edit-error"));
    assert_eq!(name_and_job(&page, cx).2, "Check the shop each morning.");
}

#[gpui::test]
fn a_jobs_unsaved_words_are_there_after_a_restart(app: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = job(app, &stand_in);
    click(cx, "bot-job-edit");
    write(cx, "Check the shop each morning.");
    cx.update(|window, cx| {
        kuvo::unsent::write_now(cx).unwrap();
        window.remove_window();
    });
    drop(page);

    app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let (_, page, cx) = job(app, &stand_in);
    assert!(shown(cx, "bot-job-text") && shown(cx, "bot-standing-Unsaved changes") && !shown(cx, "bot-edit-error"));
    click(cx, "bot-job-edit");
    assert_eq!(field(&page, cx), "Check the shop each morning.");
    assert!(bodies(&stand_in, "PATCH", MIRA).is_empty());
}

#[gpui::test]
fn a_job_changed_meanwhile_is_picked_between_and_neither_is_lost(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = job(cx, &stand_in);
    let kept = || BoxClient::new(stand_in.clone()).bots_said().unwrap().bots.into_iter().find(|bot| bot.id == "bot_mira").unwrap().job_details;
    click(cx, "bot-job-edit");
    write(cx, "Mine");
    stand_in.bot_changes_job(Some("Chief"), "bot_mira", "Theirs", NOW);
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-conflict") && shown(cx, "bot-job-conflict-theirs") && shown(cx, "bot-job-conflict-yours"));
    assert!(!shown(cx, "bot-job-save") && !shown(cx, "bot-job-cancel") && !shown(cx, "bot-edit-error"), "picked first");
    assert_eq!((kept(), field(&page, cx)), ("Theirs".to_owned(), "Mine".to_owned()));
    // Neither the keyboard nor another tab saves over it.
    cx.simulate_keystrokes("secondary-enter");
    click(cx, "bot-tab-settings");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "bot-job-text") && shown(cx, "bot-standing-Unsaved changes"));
    click(cx, "bot-job-edit");
    assert!(shown(cx, "bot-job-conflict"));
    assert_eq!(kept(), "Theirs");

    // Theirs: mine goes, with a way back to it.
    click(cx, "bot-job-theirs");
    assert!(shown(cx, "bot-job-text") && shown(cx, "bot-undo") && !shown(cx, "bot-job-conflict"));
    assert_eq!(name_and_job(&page, cx).2, "Theirs");
    click(cx, "bot-undo");
    assert_eq!((kept(), field(&page, cx)), ("Theirs".to_owned(), "Mine".to_owned()));

    // It's asked again rather than written over; mine is then saved over that version only.
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-conflict"));
    stand_in.bot_changes_job(None, "bot_mira", "Theirs again", NOW);
    click(cx, "bot-job-mine");
    assert!(shown(cx, "bot-job-conflict"), "a newer change is asked about too");
    assert_eq!(kept(), "Theirs again");
    click(cx, "bot-job-mine");
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-job-conflict"));
    assert_eq!(kept(), "Mine");
}

#[gpui::test]
fn a_job_the_list_says_changed_is_still_asked_about_also_after_a_restart(app: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = job(app, &stand_in);
    click(cx, "bot-job-edit");
    write(cx, "Mine");
    // (By Chief, and the page hears of it while it's written on.)
    stand_in.bot_changes_job(Some("Chief"), "bot_mira", "Theirs", NOW);
    let said = BoxClient::new(stand_in.clone()).bots_said().unwrap();
    page.update(cx, |page, cx| page.set_said(kuvo::areas::Reading::Ready(said), cx));
    cx.run_until_parked();
    assert_eq!((name_and_job(&page, cx).2, field(&page, cx)), ("Theirs".to_owned(), "Mine".to_owned()));
    cx.update(|window, cx| {
        kuvo::unsent::write_now(cx).unwrap();
        window.remove_window();
    });
    drop(page);

    app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let (_, page, cx) = job(app, &stand_in);
    click(cx, "bot-job-edit");
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-conflict"));
    assert_eq!((name_and_job(&page, cx).2, field(&page, cx)), ("Theirs".to_owned(), "Mine".to_owned()));
}

#[gpui::test]
fn what_else_changed_in_a_job_is_kept_too(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_job("bot_mira", "Ship on Friday.\n\nAsk first.\n\nTell Sam.", NOW);
    let (_, page, cx) = job(cx, &stand_in);
    click(cx, "bot-job-edit");
    write(cx, "Ship on Monday.\n\nAsk first.\n\nTell Sam.");
    stand_in.bot_changes_job(Some("Chief"), "bot_mira", "Ship on Friday.\n\nAsk first.\n\nTell Lena.", NOW);
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-job-conflict"));
    assert_eq!(name_and_job(&page, cx).2, "Ship on Monday.\n\nAsk first.\n\nTell Lena.");
}

#[gpui::test]
fn an_older_computers_job_is_compared_before_its_saved(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::bots::JOB_BASE]);
    let (_, page, cx) = job(cx, &stand_in);
    click(cx, "bot-job-edit");
    write(cx, "Mine");
    stand_in.set_bot_job("bot_mira", "Theirs", NOW);
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-job-conflict") && bodies(&stand_in, "PATCH", MIRA).is_empty());
    click(cx, "bot-job-mine");
    assert_eq!(bodies(&stand_in, "PATCH", MIRA), vec![json!({ "jobDetails": "Mine" })]);
    assert_eq!(name_and_job(&page, cx).2, "Mine");
}

#[gpui::test]
fn a_job_says_when_it_changed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_chief(true);
    let (workspace, page, cx) = job(cx, &stand_in);
    // (By Chief, with the page open.)
    let changed = |job: &str, hours: f64, cx: &mut VisualTestContext| {
        stand_in.set_bot_job("bot_mira", job, NOW - hours * 3_600_000.0);
        let said = BoxClient::new(stand_in.clone()).bots_said().unwrap();
        page.update(cx, |page, cx| page.set_said(kuvo::areas::Reading::Ready(said), cx));
        cx.run_until_parked();
        assert_eq!(name_and_job(&page, cx).2, job);
    };

    // Its computer doesn't know when, so nothing is said of it.
    let said = page.read_with(cx, |page, _| page.job_since());
    assert!(shown(cx, "bot-job-edit") && said.is_none(), "{said:?}");
    changed("Watch the shop.", 8.0 * 24.0, cx);
    assert!(shown(cx, "bot-standing-Changed 1 week ago"));

    // Saved here, it changed just now, and Chief can change it again.
    click(cx, "bot-job-edit");
    write(cx, "Watch the shop and the stock.");
    click(cx, "bot-job-save");
    assert!(shown(cx, "bot-standing-Changed just now"));
    changed("Watch the stock.", 3.0, cx);
    assert!(shown(cx, "bot-standing-Changed 3 hours ago"));
}

#[gpui::test]
fn chiefs_role_stays_above_what_the_person_adds_to_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_chief(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_chief");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "bot-job-role") && shown(cx, "job-empty") && !shown(cx, "bot-job-edit"));

    // Only what's added is written on, and only that is sent.
    click(cx, "bot-job-write");
    assert!(shown(cx, "bot-job-role") && field(&page, cx).is_empty());
    cx.simulate_input("Never more than two sessions at once.");
    click(cx, "bot-job-save");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_chief"), vec![json!({ "jobDetails": "Never more than two sessions at once.", "jobBase": "" })]);
    assert!(shown(cx, "bot-job-role") && shown(cx, "bot-job-text") && shown(cx, "bot-standing-Changed just now"));

    // Another bot has no role but its job.
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "bot-job-text") && !shown(cx, "bot-job-role"));
}
