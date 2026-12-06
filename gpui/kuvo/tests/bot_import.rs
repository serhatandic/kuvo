//! Bring Your Bots Over as someone switching from other bot apps uses it, against the stand-in box
//! (nothing real is reached; its bots are invented, worded as the box words them): opened from New
//! Bot, Settings and the first run's offer; the apps found previewed together, grouped by app, new
//! bots first and picked, one brought over before showing only what's missing; the selection said
//! in the footer; Bring Over sending exactly what's picked; a preview that expired previewed again;
//! each bot's outcome on its own; Still to do on top, kept through a trip to the Vault and ticking
//! itself off; and an imported bot's page reminding it until dismissed. Clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::bot_import::{BotImport, Step};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(2000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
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

fn page(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<BotImport> {
    workspace.read_with(cx, |workspace, _| workspace.bot_import().cloned()).expect("Bring Your Bots Over is open")
}

/// The bodies sent to `route`, in order.
fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<Value> {
    stand_in.seen_at(method, route).into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect()
}

const FOUND: [(&str, &str); 2] = [("open-claw", "/Users/sam/.openclaw"), ("hermes", "/Users/sam/.hermes")];

fn found() -> Vec<Value> {
    FOUND.iter().map(|(source, path)| json!({ "source": source, "path": path })).collect()
}

/// A box that brings bots over: the page opened from New Bot's footer, the apps it found
/// previewed together.
fn from_new_bot(cx: &mut TestAppContext) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-bots");
    click(cx, "new-bot");
    click(cx, "new-import-link");
    assert!(shown(cx, "bot-import"), "Bring Your Bots Over opens in Bots");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    (stand_in, workspace, cx)
}

#[gpui::test]
fn the_page_groups_bots_by_app_new_first_and_brings_over_what_is_picked(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/preview"), vec![json!({ "sources": found() })], "the apps found, previewed together");
    assert!(shown(cx, "import-group-OpenClaw · 3 bots") && shown(cx, "import-group-Hermes Agent · 2 bots"));
    assert!(shown(cx, "import-history-Past chats stay in OpenClaw. Its memories keep what it learned."), "said once per app");
    // New bots: picked, with what comes over as chips and the quiet line where it's needed.
    assert!(shown(cx, "import-open-claw-herald-pick-on") && shown(cx, "import-hermes-quill-pick-on"));
    assert!(shown(cx, "import-open-claw-herald-chips-Persona · 12 memories · 4 skills · 1 schedule"));
    assert!(shown(cx, "import-open-claw-herald-note-1 Vault key · Telegram to reconnect"));
    // Brought over before: below the new ones, not picked, only what's missing.
    assert!(shown(cx, "import-open-claw-docs-pick-off"));
    assert!(shown(cx, "import-open-claw-docs-chips-+2 memories · +1 skill"));
    let (herald, docs) = (bounds(cx, "import-bot-open-claw-herald").unwrap(), bounds(cx, "import-bot-open-claw-docs").unwrap());
    let sage = bounds(cx, "import-bot-open-claw-sage").unwrap();
    assert!(herald.origin.y < sage.origin.y && sage.origin.y < docs.origin.y, "new bots first");
    // The footer says the selection.
    assert!(shown(cx, "import-picked-said-4 new") && shown(cx, "import-apply-said-Bring 4 Bots Over"));
    click(cx, "import-open-claw-docs-pick-off");
    assert!(shown(cx, "import-picked-said-4 new · 1 update") && shown(cx, "import-apply-said-Bring 5 Bots Over"));
    click(cx, "import-hermes-quill-pick-on");
    assert!(shown(cx, "import-picked-said-3 new · 1 update") && shown(cx, "import-apply-said-Bring 4 Bots Over"));
    // Cards start collapsed: Details opens one bot's items.
    assert!(!shown(cx, "import-open-claw-herald-items"));
    click(cx, "import-open-claw-herald-details");
    assert!(shown(cx, "import-open-claw-herald-items"));

    click(cx, "import-apply");
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/bot-import/apply"),
        vec![json!({ "token": "tok_1", "bots": [
            { "key": "open-claw-herald", "decision": "import" },
            { "key": "open-claw-sage", "decision": "import" },
            { "key": "open-claw-docs", "decision": "update" },
            { "key": "hermes-scout", "decision": "import" },
        ] })],
        "only what's picked; scripts and schedules come with their bots"
    );
    assert!(shown(cx, "import-done-said-open-claw-herald-Brought over") && shown(cx, "import-done-said-open-claw-docs-Updated"));
    // Previewed again: what came over is in Kuvo, up to date, with no toggle; Quill still new.
    assert_eq!(stand_in.seen_at("POST", "kuvo/bot-import/preview").len(), 2);
    assert!(shown(cx, "import-open-claw-herald-up-to-date") && shown(cx, "import-open-claw-docs-up-to-date"));
    assert!(!shown(cx, "import-open-claw-herald-pick-on") && !shown(cx, "import-open-claw-herald-pick-off"));
    assert!(shown(cx, "import-hermes-quill-pick-on") && shown(cx, "import-picked-said-1 new"));
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.step()), Step::Bots);
}

#[gpui::test]
fn with_nothing_picked_bring_over_does_nothing(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = from_new_bot(cx);
    for key in ["open-claw-herald", "open-claw-sage", "hermes-scout", "hermes-quill"] {
        click(cx, &format!("import-{key}-pick-on"));
    }
    assert!(shown(cx, "import-picked-said-None picked") && shown(cx, "import-apply-said-Bring Bots Over"));
    click(cx, "import-apply");
    assert!(stand_in.seen_at("POST", "kuvo/bot-import/apply").is_empty());
}

#[gpui::test]
fn still_to_do_stays_on_top_through_the_vault_and_ticks_each_row_off_as_its_done(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    assert!(!shown(cx, "import-still-to-do"), "nothing to do before anything came over");
    click(cx, "import-apply");
    // Each key and channel once, naming every bot that needs it.
    assert!(shown(cx, "import-still-to-do"));
    assert!(shown(cx, "import-todo-key:OPENAI_API_KEY-said-Add OPENAI_API_KEY to Vault · Herald, Sage"));
    assert!(shown(cx, "import-todo-key:BRAVE_API_KEY-todo") && shown(cx, "import-todo-channel:Telegram-said-Reconnect Telegram · Herald"));
    assert!(shown(cx, "import-todo-channel:Slack-todo"));
    // Add: the Vault opens; the page is kept, its row on its way.
    click(cx, "import-todo-key:OPENAI_API_KEY-go");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    let page = page(&workspace, cx);
    // The key goes in the Vault: read again (as the page does every moment while a row is left).
    stand_in.bot_import_done("key:OPENAI_API_KEY");
    page.update(cx, |page, cx| page.read_todo(cx));
    click(cx, "rail-bots");
    assert!(shown(cx, "bot-import"), "back in Bots, the page is as it was");
    assert!(shown(cx, "import-todo-key:OPENAI_API_KEY-done") && shown(cx, "import-todo-key:BRAVE_API_KEY-todo"));
    assert!(!shown(cx, "import-todo-key:OPENAI_API_KEY-go"), "a done row has no button");
    // The rest done: every row ticked once, then the card clears.
    for id in ["key:BRAVE_API_KEY", "channel:Telegram", "channel:Slack"] {
        stand_in.bot_import_done(id);
    }
    page.update(cx, |page, cx| page.read_todo(cx));
    cx.run_until_parked();
    assert!(shown(cx, "import-todo-channel:Slack-done") && shown(cx, "import-still-to-do"));
    page.update(cx, |page, cx| page.read_todo(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "import-still-to-do"));
}

#[gpui::test]
fn an_expired_preview_is_previewed_again_and_brings_over_at_once_when_nothing_changed(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    stand_in.bot_import_expires(None);
    click(cx, "import-apply");
    let applies = bodies(&stand_in, "POST", "kuvo/bot-import/apply");
    assert_eq!(applies.len(), 2);
    assert_eq!(applies[1]["token"], "tok_2", "with the new preview's token");
    assert_eq!(applies[1]["bots"], applies[0]["bots"], "the same choices");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/preview")[1], json!({ "sources": found() }), "the same sources asked again");
    assert!(!page(&workspace, cx).read_with(cx, |page, _| page.refreshed()));
    assert!(shown(cx, "import-done-said-open-claw-herald-Brought over"));
}

#[gpui::test]
fn an_expired_preview_that_changed_is_shown_again_said_once_with_the_picks_kept(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    // Meanwhile a sixth bot appeared in Hermes Agent.
    let mut changed = kuvo::stand_in::bot_import::sample_bots();
    let mut wren = changed[3].clone();
    wren.bot["key"] = json!("hermes-wren");
    wren.bot["name"] = json!("Wren");
    changed.push(wren);
    stand_in.bot_import_expires(Some(changed));
    click(cx, "import-hermes-quill-pick-on");
    click(cx, "import-apply");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bot-import/apply").len(), 1, "nothing brought over from a preview that changed");
    assert!(page(&workspace, cx).read_with(cx, |page, _| page.refreshed()));
    assert!(shown(cx, "import-refreshed") && shown(cx, "import-hermes-wren-pick-on"));
    assert!(shown(cx, "import-hermes-quill-pick-off"), "Quill stays left out");
    click(cx, "import-apply");
    let applies = bodies(&stand_in, "POST", "kuvo/bot-import/apply");
    assert_eq!(applies[1]["token"], "tok_2");
    let keys: Vec<&str> = applies[1]["bots"].as_array().unwrap().iter().map(|bot| bot["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["open-claw-herald", "open-claw-sage", "hermes-scout", "hermes-wren"]);
}

#[gpui::test]
fn one_bots_failure_shows_its_reason_and_the_others_still_came_over(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    stand_in.bot_import_fails("open-claw-sage", "The bot could not be made. Its import was rolled back.");
    click(cx, "import-apply");
    assert!(shown(cx, "import-done-said-open-claw-sage-Didn’t come over: The bot could not be made. Its import was rolled back."));
    assert!(shown(cx, "import-done-said-open-claw-herald-Brought over") && shown(cx, "import-open-open-claw-herald"));
    assert!(shown(cx, "import-open-claw-sage-pick-on"), "Sage is still new, to try again");
    click(cx, "import-open-open-claw-herald");
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_import().is_none()));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    assert!(shown(cx, "bot-reminder"), "Herald's page says what it still needs");
}

#[gpui::test]
fn an_imported_bots_page_ticks_off_what_it_needs_and_is_dismissed(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    click(cx, "import-apply");
    click(cx, "import-open-open-claw-herald");
    assert!(shown(cx, "bot-reminder-0-said-Add OPENAI_API_KEY to Vault") && shown(cx, "bot-reminder-0-todo"));
    assert!(shown(cx, "bot-reminder-1-said-Reconnect Telegram"));
    stand_in.bot_import_done("key:OPENAI_API_KEY");
    if let Some(bots) = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()) {
        bots.update(cx, |view, cx| view.shown(cx));
    }
    cx.run_until_parked();
    assert!(shown(cx, "bot-reminder-0-done") && shown(cx, "bot-reminder-1-todo"));
    click(cx, "bot-reminder-dismiss");
    assert!(!shown(cx, "bot-reminder"));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/reminders/dismiss"), vec![json!({ "bot": "bot_herald" })]);
}

#[gpui::test]
fn settings_offers_import_bots_on_a_computer_that_brings_bots_over(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("box//agents", window, cx));
    cx.run_until_parked();
    click(cx, "row-import-bots-import-bots");
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.step()), Step::Bots);
    assert!(shown(cx, "bot-import") && shown(cx, "import-group-OpenClaw · 3 bots"));
}

#[gpui::test]
fn settings_offers_no_import_on_a_computer_that_cant_bring_bots_over(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("box//agents", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "row-marketplace-apps"), "the Agents tab is open");
    assert!(!shown(cx, "row-import-bots"));
}

#[gpui::test]
fn new_bot_offers_no_import_where_the_computer_cant_bring_bots_over(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "rail-bots");
    click(cx, "new-bot");
    assert!(shown(cx, "new-bot-page") && !shown(cx, "new-import"));
}

#[gpui::test]
fn import_on_another_computer_asks_that_computer_and_only_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.bot_import();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("box/key_devbox/agents", window, cx));
    cx.run_until_parked();
    click(cx, "row-import-bots-import-bots");
    assert_eq!(bodies(&devbox, "POST", "kuvo/bot-import/preview"), vec![json!({ "sources": found() })]);
    assert!(stand_in.seen_at("POST", "kuvo/bot-import/preview").is_empty(), "this Mac is never asked about devbox's bots");
    // A ZIP is this computer's: not offered for devbox.
    assert!(shown(cx, "import-group-OpenClaw · 3 bots") && !shown(cx, "import-zip"));
}

#[gpui::test]
fn grok_bots_export_skill_is_copied_and_its_zip_is_previewed_with_the_apps_found(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    click(cx, "import-zip");
    let page = page(&workspace, cx);
    assert_eq!(page.read_with(cx, |page, _| page.step()), Step::Zip);
    click(cx, "import-copy-skill");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).expect("copied");
    assert!(copied.contains("kuvo-import.json"), "the bundled export skill: {copied}");
    // (A drop and Choose File… hand the path on alike.)
    page.update(cx, |page, cx| page.preview_file("/Users/sam/Downloads/grok-export.zip".into(), cx));
    cx.run_until_parked();
    let mut asked = found();
    asked.push(json!({ "source": "file", "path": "/Users/sam/Downloads/grok-export.zip" }));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/preview")[1], json!({ "sources": asked }));
    assert_eq!(page.read_with(cx, |page, _| page.step()), Step::Bots);
    assert!(shown(cx, "import-group-Grok Bot · 1 bot") && shown(cx, "import-grok-bot-garden-pick-on"));
}

#[gpui::test]
fn an_openbot_transfers_chats_come_over_as_conversations(cx: &mut TestAppContext) {
    let (_stand_in, workspace, cx) = from_new_bot(cx);
    page(&workspace, cx).update(cx, |page, cx| page.preview_file("/Users/sam/Downloads/openbot-transfer.zip".into(), cx));
    cx.run_until_parked();
    assert!(shown(cx, "import-group-OpenBot · 1 bot"));
    assert!(shown(cx, "import-history-Past chats come over as conversations."));
    assert!(shown(cx, "import-open-bot-patch-chips-Persona · 3 memories · 8 chats"));
}

#[gpui::test]
fn the_first_runs_offer_opens_the_page_over_it_with_skip_for_now(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, kuvo::stand_in::first_run::Scenario::Running);
    stand_in.bot_import();
    stand_in.bot_import_sources(kuvo::stand_in::bot_import::sample_sources().into_iter().take(1).collect());
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "first-run-import"));
    click(cx, "first-run-import-go");
    assert!(shown(cx, "bot-import") && shown(cx, "import-skip"));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/preview"), vec![json!({ "source": "open-claw", "path": "/Users/sam/.openclaw" })]);
    click(cx, "import-apply");
    // In the first run, Still to do has no buttons (each bot's page has them) and nothing opens.
    assert!(shown(cx, "import-todo-key:OPENAI_API_KEY-todo") && !shown(cx, "import-todo-key:OPENAI_API_KEY-go"));
    assert!(!shown(cx, "import-open-open-claw-herald"));
    click(cx, "import-skip");
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_import().is_none() && workspace.first_run().is_some()));
    assert!(!shown(cx, "first-run-import"), "the offer was taken");
}

#[gpui::test]
fn the_first_run_offers_nothing_where_no_other_bot_app_was_found(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, kuvo::stand_in::first_run::Scenario::Running);
    stand_in.bot_import();
    stand_in.bot_import_sources(Vec::new());
    let (_workspace, cx) = open(cx, stand_in);
    assert!(shown(cx, "first-run-card") && !shown(cx, "first-run-import"));
}
