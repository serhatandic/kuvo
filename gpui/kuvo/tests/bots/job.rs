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
    cx.simulate_keystrokes("cmd-a");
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
    cx.simulate_keystrokes("cmd-enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "PATCH", MIRA), vec![json!({ "jobDetails": "# Review **releases**" })]);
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
    cx.simulate_keystrokes("cmd-a backspace");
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
fn a_job_says_when_it_changed_and_who_wrote_it(cx: &mut TestAppContext) {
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

    // Chief's own is Kuvo's until it's changed.
    bot(&workspace, cx, "bot_chief");
    click(cx, "bot-tab-job");
    assert!(shown(cx, "bot-standing-Written by Kuvo"));
}
