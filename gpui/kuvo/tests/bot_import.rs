//! Bring Your Bots Over as someone switching from other bot apps uses it, against the stand-in box
//! (nothing real is reached; its bots are invented, worded as the box words them):
//! - Choose → Bringing over → Done (each step replacing the one before, no Still to do card or
//!   results list above).
//! - Updates ON by default; up-to-date bots folded into one expandable line; nothing-new state.
//! - Leaving the page during a run and reopening shows the run as it stands; Done returns to Choose.
//! - One bot failing leaves the others, shows a plain reason and per-bot Try Again.
//! - Inline Add Key modal saves to Vault and clears the shared key on every bot.
//! - Open goes to the bot's chat with one quiet 1-line bar above the composer, inline Add Key, and dismiss.
//! - One-bot centered card stays the same card across before, during, and after.
//! - First run stays inside the Welcome card (offer → choose → bringing over → done, no Open/Add/Connect).

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::bot_import::{BotImport, Step};
use kuvo::first_run::Step as FirstRunStep;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    // (A computer's tab is read whole on a thread of its own: let real threads in from the start.)
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(2000.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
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
    from_new_bot_on(cx, stand_in)
}

/// The same, on `stand_in` as it's been set up.
fn from_new_bot_on(cx: &mut TestAppContext, stand_in: StandIn) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-Bring Your Bots Over…");
    assert!(shown(cx, "bot-import"), "Bring Your Bots Over opens in Bots");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    (stand_in, workspace, cx)
}

fn scroll(cx: &mut VisualTestContext, by: f32) {
    let position = bounds(cx, "bot-import").unwrap().center();
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(by))), ..Default::default() });
    cx.run_until_parked();
}

#[gpui::test]
fn import_scrolls_the_last_bot_clear_of_the_fixed_bar_with_details_open(cx: &mut TestAppContext) {
    let (_, _, cx) = from_new_bot(cx);
    cx.simulate_resize(size(px(1280.), px(480.)));
    cx.run_until_parked();
    let body = bounds(cx, "bot-import-body").unwrap();
    let apply = bounds(cx, "import-apply").unwrap();
    assert!(apply.top() >= body.bottom() && apply.bottom() <= px(480.));
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|_, cx| Theme::set_appearance(appearance, cx));
        scroll(cx, -3000.);
        let last = bounds(cx, "import-bot-hermes-quill").unwrap();
        assert!(last.top() >= body.top() && last.bottom() <= body.bottom(), "{last:?} in {body:?}");
        click(cx, "import-hermes-quill-details");
        assert!(shown(cx, "import-hermes-quill-items"));
        scroll(cx, -3000.);
        assert!(bounds(cx, "import-zip").unwrap().bottom() <= body.bottom());
        // The ZIP link follows the card. Scroll back up to put the full card in view.
        scroll(cx, 24.);
        let expanded = bounds(cx, "import-bot-hermes-quill").unwrap();
        assert!(expanded.size.height > last.size.height && expanded.top() >= body.top() && expanded.bottom() <= body.bottom(), "{expanded:?} in {body:?}");
        assert_eq!(bounds(cx, "import-apply").unwrap(), apply);
        click(cx, "import-hermes-quill-details");
        scroll(cx, 3000.);
        assert!(bounds(cx, "import-title").unwrap().top() >= body.top());
    }
}

#[gpui::test]
fn import_can_scroll_a_single_expanded_bot_in_a_short_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    stand_in.bot_import_sources(kuvo::stand_in::bot_import::sample_sources().into_iter().take(1).collect());
    stand_in.bot_import_bots(kuvo::stand_in::bot_import::sample_bots().into_iter().take(1).collect());
    let (_, _, cx) = from_new_bot_on(cx, stand_in);
    click(cx, "import-open-claw-herald-details");
    cx.simulate_resize(size(px(1280.), px(330.)));
    cx.run_until_parked();
    let page = bounds(cx, "bot-import").unwrap();
    assert!(bounds(cx, "import-one-bot-before").unwrap().top() >= page.top());
    scroll(cx, -1000.);
    assert!(bounds(cx, "import-zip").unwrap().bottom() <= page.bottom());
}

#[gpui::test]
fn import_close_returns_to_new_bot_with_its_draft_and_scroll(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-name-field");
    cx.simulate_input("Scribe");
    cx.simulate_resize(size(px(1280.), px(480.)));
    cx.run_until_parked();
    let position = bounds(cx, "new-name-field").unwrap().center();
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))), ..Default::default() });
    cx.run_until_parked();
    let link = bounds(cx, "new-import-link").unwrap();
    assert!(link.bottom() <= px(480.));
    click(cx, "new-import-link");
    click(cx, "import-close");
    assert_eq!(bounds(cx, "new-import-link").unwrap(), link);
    let page = workspace.read_with(cx, |ws, cx| ws.area_view(Area::Bots).unwrap().read(cx).page().unwrap().clone());
    assert_eq!(page.read_with(cx, |page, cx| page.new_fields().0.read(cx).text().to_owned()), "Scribe");
}

#[gpui::test]
fn choose_updates_on_by_default_bringing_over_replaces_it_and_done_returns_to_choose(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/preview"), vec![json!({ "sources": found() })], "the apps found, previewed together");
    assert!(shown(cx, "import-group-OpenClaw · 3 bots") && shown(cx, "import-group-Hermes Agent · 2 bots"));
    assert!(shown(cx, "import-history-Past chats stay in OpenClaw. Its memories keep what it learned."), "said once per app");
    // New bots and updates are BOTH on by default.
    assert!(shown(cx, "import-open-claw-herald-pick-on") && shown(cx, "import-hermes-quill-pick-on"));
    assert!(shown(cx, "import-open-claw-docs-pick-on"), "updates are on by default");
    assert!(shown(cx, "import-open-claw-herald-chips-Persona · 12 memories · 4 skills · 1 schedule"));
    assert!(shown(cx, "import-open-claw-herald-note-1 Vault key"));
    assert!(shown(cx, "import-open-claw-docs-chips-+2 memories · +1 skill"));
    let (herald, docs) = (bounds(cx, "import-bot-open-claw-herald").unwrap(), bounds(cx, "import-bot-open-claw-docs").unwrap());
    let sage = bounds(cx, "import-bot-open-claw-sage").unwrap();
    assert!(herald.origin.y < sage.origin.y && sage.origin.y < docs.origin.y, "new bots first");
    // Footer shows both new and update counts.
    assert!(shown(cx, "import-picked-said-4 new · 1 update") && shown(cx, "import-apply-said-Bring 5 Over"));
    // Toggling one off updates the footer.
    click(cx, "import-hermes-quill-pick-on");
    assert!(shown(cx, "import-picked-said-3 new · 1 update") && shown(cx, "import-apply-said-Bring 4 Over"));
    // Cards start collapsed: Details opens inline.
    assert!(!shown(cx, "import-open-claw-herald-items"));
    click(cx, "import-open-claw-herald-details");
    assert!(shown(cx, "import-open-claw-herald-items"));

    // Hold the run midway so we can verify Bringing over replaces Choose and survives leaving the page.
    stand_in.bot_import_hold(Some(3));
    click(cx, "import-apply");
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/bot-import/apply"),
        vec![json!({ "token": "tok_1", "bots": [
            { "key": "open-claw-herald", "decision": "import" },
            { "key": "open-claw-sage", "decision": "import" },
            { "key": "open-claw-docs", "decision": "update" },
            { "key": "hermes-scout", "decision": "import" },
        ] })],
        "only what's picked"
    );
    // Step 2 (Bringing over) replaces Choose completely — no Still to do card, no switches.
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.step()), Step::Run);
    assert!(!shown(cx, "import-still-to-do"));
    assert!(!shown(cx, "import-open-claw-herald-pick-on"));
    assert!(shown(cx, "import-run-open-claw-herald-imported"));
    assert!(shown(cx, "import-run-open-claw-docs-updated"));
    assert!(shown(cx, "import-run-hermes-scout-working"));

    // Leaving the page and reopening shows the exact same run in progress.
    click(cx, "column-queue");
    assert!(!shown(cx, "bot-import"));
    workspace.update_in(cx, |ws, _, cx| ws.import_bots(None, None, cx));
    cx.run_until_parked();
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.step()), Step::Run);
    assert!(shown(cx, "import-run-hermes-scout-working"));

    // Finish the run and refresh: now in Done state with Done button.
    stand_in.bot_import_finish_run();
    page(&workspace, cx).update(cx, |page, cx| page.refresh_run(cx));
    cx.run_until_parked();
    assert!(shown(cx, "import-run-hermes-scout-imported"));
    assert!(shown(cx, "import-done"));

    // Pressing Done clears the run and returns to Choose (only Quill left as new; the 4 others folded).
    click(cx, "import-done");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bot-import/run/done").len(), 1);
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.step()), Step::Choose);
    assert!(shown(cx, "import-hermes-quill-pick-on"));
    assert!(shown(cx, "import-folded-4 bots already in Kuvo"));
}

#[gpui::test]
fn with_nothing_picked_bring_over_does_nothing(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = from_new_bot(cx);
    for key in ["open-claw-herald", "open-claw-sage", "open-claw-docs", "hermes-scout", "hermes-quill"] {
        click(cx, &format!("import-{key}-pick-on"));
    }
    assert!(shown(cx, "import-picked-said-None picked") && shown(cx, "import-apply-said-Bring Over"));
    click(cx, "import-apply");
    assert!(stand_in.seen_at("POST", "kuvo/bot-import/apply").is_empty());
}

#[gpui::test]
fn adding_a_shared_key_inline_clears_it_on_every_bot_and_returns_to_the_same_page(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    click(cx, "import-apply");
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.step()), Step::Run);
    // Both Herald and Sage need OPENAI_API_KEY (no channel Connect buttons).
    assert!(shown(cx, "import-need-open-claw-herald-key:OPENAI_API_KEY"));
    assert!(shown(cx, "import-need-open-claw-sage-key:OPENAI_API_KEY"));
    assert!(!shown(cx, "import-need-open-claw-herald-channel:Telegram"));

    // Clicking Add OPENAI_API_KEY opens the inline modal right over the page (never leaves Bots).
    click(cx, "import-need-open-claw-herald-key:OPENAI_API_KEY");
    assert!(shown(cx, "add-key-modal"));
    assert!(shown(cx, "add-key-read-note"));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);

    // Type a fake value and save: posts to Vault and clears OPENAI_API_KEY on BOTH Herald and Sage.
    let sheet = page(&workspace, cx).read_with(cx, |page, _| page.add_key_sheet().cloned()).expect("Add Key modal open");
    sheet.update(cx, |sheet, cx| {
        sheet.set_value("sk-fixture-test-key", cx);
        sheet.save(cx);
    });
    cx.run_until_parked();
    assert!(!shown(cx, "add-key-modal"));
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/vault/items"),
        vec![json!({
            "kind": "key", "name": "OPENAI_API_KEY", "values": { "value": "sk-fixture-test-key" },
            // (Exactly the bots the sheet says will be able to read it, Herald and Sage.)
            "who": [{ "bot": "bot_herald" }, { "bot": "bot_sage" }],
        })]
    );
    assert!(!shown(cx, "import-need-open-claw-herald-key:OPENAI_API_KEY"), "cleared on Herald");
    assert!(!shown(cx, "import-need-open-claw-sage-key:OPENAI_API_KEY"), "cleared on Sage too");
}

/// A key the Vault refuses (a 409: its files changed outside Kuvo, say) wasn't saved: the sheet
/// stays open with the box's own words, and both bots still need it (#5680).
#[gpui::test]
fn a_refused_key_keeps_the_sheet_open_with_the_boxs_words(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    click(cx, "import-apply");
    click(cx, "import-need-open-claw-herald-key:OPENAI_API_KEY");
    let why = "The vault's files were changed outside Kuvo, so it uses none of them. Add its items again.";
    stand_in.vault_refuses(Some(why));
    let sheet = page(&workspace, cx).read_with(cx, |page, _| page.add_key_sheet().cloned()).expect("Add Key modal open");
    sheet.update(cx, |sheet, cx| {
        sheet.set_value("sk-fixture-test-key", cx);
        sheet.save(cx);
    });
    cx.run_until_parked();
    assert!(shown(cx, "add-key-modal"), "it stays open");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.problem().map(str::to_owned)), Some(why.to_owned()), "with the box's words");
    assert!(shown(cx, "add-key-problem"), "drawn");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/vault/items").len(), 1, "never again without who: that would give it to more bots than were chosen");
    assert!(shown(cx, "import-need-open-claw-herald-key:OPENAI_API_KEY"), "Herald still needs it");
    assert!(shown(cx, "import-need-open-claw-sage-key:OPENAI_API_KEY"), "Sage too");
    // Changing the key takes the words away; taken once the Vault takes it.
    sheet.update(cx, |sheet, cx| sheet.set_value("sk-fixture-other-key", cx));
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.problem().map(str::to_owned)), None);
    stand_in.vault_refuses(None);
    sheet.update(cx, |sheet, cx| sheet.save(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "add-key-modal"));
    assert!(!shown(cx, "import-need-open-claw-herald-key:OPENAI_API_KEY"));
}

/// A computer whose Kuvo is older than bots' use of Vault keys (no `vault.run`): its bots couldn't
/// use a key added there, so no row offers Add, on the page or in the bot's chat; each says why.
#[gpui::test]
fn where_bots_cant_use_a_key_nothing_offers_to_add_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    stand_in.set_lacks(&["vault.run"]);
    let (stand_in, workspace, cx) = from_new_bot_on(cx, stand_in);
    click(cx, "import-apply");
    assert!(shown(cx, "import-run-open-claw-herald-imported"));
    for bot in ["open-claw-herald", "open-claw-sage"] {
        assert!(!shown(cx, &format!("import-need-{bot}-key:OPENAI_API_KEY")), "no Add on {bot}");
        assert!(shown(cx, &format!("import-need-waiting-{bot}-OPENAI_API_KEY")), "said on {bot}");
    }
    click(cx, "import-open-open-claw-herald");
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().is_some()));
    assert!(shown(cx, "chat-needs-line") && shown(cx, "chat-need-waiting"));
    assert!(!shown(cx, "chat-need-0"), "no Add above the composer either");
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
}

/// A main computer older than `vault.run` refuses an Add that says who may use it, until it
/// updates: the key is added without, as before, rather than not at all.
#[gpui::test]
fn a_main_computer_that_hasnt_updated_still_takes_the_key(_cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.vault_main_older(true);
    let client = BoxClient::new(stand_in.clone());
    client.bot_import_save_key("OPENAI_API_KEY", "sk-fixture-test-key", &["bot_herald".to_owned()]).expect("saved");
    let plain = json!({ "kind": "key", "name": "OPENAI_API_KEY", "values": { "value": "sk-fixture-test-key" } });
    let mut chosen = plain.clone();
    chosen["who"] = json!([{ "bot": "bot_herald" }]);
    assert_eq!(bodies(&stand_in, "POST", "kuvo/vault/items"), vec![chosen, plain]);
}

/// Without `vault.run`, a key saved for bots is sent as it always was: no `who`, which such a
/// computer's Vault doesn't know.
#[gpui::test]
fn without_vault_run_a_saved_key_names_no_bots(_cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&["vault.run"]);
    let client = BoxClient::new(stand_in.clone());
    client.bot_import_save_key("OPENAI_API_KEY", "sk-fixture-test-key", &["bot_herald".to_owned()]).expect("saved");
    assert!(!client.bot_import_keys_usable());
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/vault/items"),
        vec![json!({ "kind": "key", "name": "OPENAI_API_KEY", "values": { "value": "sk-fixture-test-key" } })]
    );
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
    assert!(shown(cx, "import-run-open-claw-herald-imported"));
}

#[gpui::test]
fn an_expired_preview_that_changed_is_shown_again_said_once_with_the_picks_kept(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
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
    assert_eq!(keys, ["open-claw-herald", "open-claw-sage", "open-claw-docs", "hermes-scout", "hermes-wren"]);
}

#[gpui::test]
fn one_bots_failure_leaves_the_others_and_try_again_brings_only_that_bot(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx) = from_new_bot(cx);
    stand_in.bot_import_fails("hermes-quill", "Couldn’t read its files — its folder may have moved or is unreadable.");
    click(cx, "import-apply");
    assert!(shown(cx, "import-run-open-claw-herald-imported") && shown(cx, "import-open-open-claw-herald"));
    assert!(shown(cx, "import-run-hermes-quill-failed"));
    assert!(shown(cx, "import-fail-reason-hermes-quill-Couldn’t read its files — its folder may have moved or is unreadable."));
    assert!(shown(cx, "import-retry-hermes-quill"));

    // Fix the failure and press Try Again for Quill alone.
    stand_in.bot_import_unfail("hermes-quill");
    click(cx, "import-retry-hermes-quill");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/run/retry"), vec![json!({ "key": "hermes-quill" })]);
    assert!(shown(cx, "import-run-hermes-quill-imported"));
    assert!(!shown(cx, "import-retry-hermes-quill"));
}

#[gpui::test]
fn open_goes_to_bot_chat_with_quiet_needs_line_inline_add_key_and_dismiss(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    click(cx, "import-apply");
    click(cx, "import-open-open-claw-herald");
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_import().is_none()));
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().is_some()), "Open goes to the bot's chat");
    assert!(shown(cx, "chat-needs-line"), "one quiet line above the composer");
    assert!(shown(cx, "chat-need-0") && !shown(cx, "chat-need-1"), "only the API key button, no channel Connect button");

    // Dismissing the quiet line removes it and notifies the box.
    click(cx, "chat-reminder-dismiss");
    assert!(!shown(cx, "chat-needs-line"));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/reminders/dismiss"), vec![json!({ "bot": "bot_herald" })]);
    click(cx, "back");
    assert!(!shown(cx, "bot-import"), "Back skips the import page that closed when the bot opened");
    assert!(workspace.read_with(cx, |workspace, _| workspace.area() == Area::Bots && workspace.bot_chat().is_none()), "to Bots, where the + was pressed");
}

#[gpui::test]
fn adding_a_key_from_bot_chat_clears_its_quiet_line_and_returns_to_chat(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = from_new_bot(cx);
    click(cx, "import-apply");
    click(cx, "import-open-open-claw-herald");
    assert!(shown(cx, "chat-needs-line"));
    click(cx, "chat-need-0");
    assert!(shown(cx, "add-key-modal"));
    let sheet = workspace.read_with(cx, |ws, _| ws.add_key_sheet().cloned()).expect("Add Key modal over chat");
    sheet.update(cx, |sheet, cx| {
        sheet.set_value("sk-chat-key", cx);
        sheet.save(cx);
    });
    cx.run_until_parked();
    assert!(!shown(cx, "add-key-modal"));
    assert!(!shown(cx, "chat-needs-line"), "all keys added: quiet bar disappears");
    // (Given to the bots its line names, as from the page.)
    let who = &bodies(&stand_in, "POST", "kuvo/vault/items")[0]["who"];
    let mut given: Vec<&str> = who.as_array().expect("who").iter().map(|bot| bot["bot"].as_str().unwrap()).collect();
    given.sort();
    assert_eq!(given, ["bot_herald", "bot_sage"]);
}

#[gpui::test]
fn one_bot_only_transitions_in_place_in_the_same_card(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    stand_in.bot_import_sources(kuvo::stand_in::bot_import::sample_sources().into_iter().take(1).collect());
    stand_in.bot_import_bots(kuvo::stand_in::bot_import::sample_bots().into_iter().take(1).collect());
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-Bring Your Bots Over…");
    assert!(shown(cx, "import-one-bot-before"));

    stand_in.bot_import_hold(Some(0));
    click(cx, "import-apply");
    assert!(shown(cx, "import-one-bot-during"));

    stand_in.bot_import_finish_run();
    page(&workspace, cx).update(cx, |page, cx| page.refresh_run(cx));
    cx.run_until_parked();
    assert!(shown(cx, "import-one-bot-after"));
    assert!(shown(cx, "import-one-bot-open"));
    click(cx, "import-one-bot-open");
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().is_some()));
}

#[gpui::test]
fn month_later_folds_up_to_date_bots_and_shows_nothing_new_when_all_are_current(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    stand_in.bot_import_bots(kuvo::stand_in::bot_import::month_later_bots(false));
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-Bring Your Bots Over…");
    assert!(shown(cx, "import-open-claw-herald-pick-on"), "1 update is on by default");
    assert!(shown(cx, "import-folded-4 bots already in Kuvo"));
    assert!(!shown(cx, "import-folded-list"));
    click(cx, "import-folded-4 bots already in Kuvo");
    assert!(shown(cx, "import-folded-list"));
    assert!(shown(cx, "import-picked-said-1 update") && shown(cx, "import-apply-said-Update 1 Bot"));

    // Apply the update and click Done -> now all 5 are up to date -> Nothing new state (08b).
    click(cx, "import-apply");
    click(cx, "import-done");
    assert!(shown(cx, "import-nothing-new"));
    assert!(shown(cx, "import-folded-5 bots already in Kuvo"));
}

/// Agents in Settings has no Bring Your Bots Over (New Bot and the first run do),
/// nor a pointer to Marketplace.
#[gpui::test]
fn settings_agents_offers_no_import_nor_marketplace(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/agents", window, cx));
    cx.run_until_parked();
    let place = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().map(|settings| settings.read(cx).place())));
    assert_eq!(place.as_deref(), Some("yours/agents"), "Agents is open");
    assert!(!shown(cx, "row-import-bots") && !shown(cx, "row-marketplace-apps"));
}

#[gpui::test]
fn new_bot_offers_no_import_where_the_computer_cant_bring_bots_over(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    assert!(shown(cx, "menu-item-New Bot") && !shown(cx, "menu-item-Bring Your Bots Over…"), "not offered with the +");
    click(cx, "menu-item-New Bot");
    assert!(shown(cx, "new-bot-page") && !shown(cx, "new-import"), "nor on its page");
}

#[gpui::test]
fn import_on_another_computer_asks_that_computer_and_only_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.bot_import();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update(cx, |workspace, cx| workspace.import_bots(Some("key_devbox".into()), None, cx));
    cx.run_until_parked();
    assert_eq!(bodies(&devbox, "POST", "kuvo/bot-import/preview"), vec![json!({ "sources": found() })]);
    assert!(stand_in.seen_at("POST", "kuvo/bot-import/preview").is_empty(), "this Mac is never asked about devbox's bots");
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
    page.update(cx, |page, cx| page.preview_file("/Users/sam/Downloads/grok-export.zip".into(), cx));
    cx.run_until_parked();
    let mut asked = found();
    asked.push(json!({ "source": "file", "path": "/Users/sam/Downloads/grok-export.zip" }));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bot-import/preview")[1], json!({ "sources": asked }));
    assert_eq!(page.read_with(cx, |page, _| page.step()), Step::Choose);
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
fn first_run_choose_bringing_over_and_done_stay_inside_the_welcome_card(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, kuvo::stand_in::first_run::Scenario::Running);
    stand_in.bot_import();
    stand_in.bot_import_bots(kuvo::stand_in::bot_import::first_run_bots());
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "first-run-import"));

    // 09a → 09b: stays inside Welcome card (never opens separate BotImport page).
    click(cx, "first-run-import-go");
    assert!(workspace.read_with(cx, |ws, _| ws.bot_import().is_none()), "stays in Welcome card");
    let first_run = workspace.read_with(cx, |ws, _| ws.first_run().cloned()).expect("still in first run");
    assert_eq!(first_run.read_with(cx, |fr, _| fr.step()), FirstRunStep::Import);
    assert!(shown(cx, "first-run-import-pick-open-claw-herald"));
    assert!(shown(cx, "first-run-import-go-now"));

    // 09b → 09c: Bringing over inside Welcome card, no footer bar, no Open/Add/Connect.
    stand_in.bot_import_hold(Some(3));
    click(cx, "first-run-import-go-now");
    assert!(shown(cx, "first-run-import-run-open-claw-herald"));
    assert!(!shown(cx, "first-run-import-continue"), "no footer bar while working");
    assert!(!shown(cx, "import-open-open-claw-herald"));

    // 09c → 09d: Done inside Welcome card: checks only, quiet note, Continue.
    stand_in.bot_import_finish_run();
    first_run.update(cx, |fr, cx| fr.refresh_import_run(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-import-note"));
    assert!(shown(cx, "first-run-import-continue"));
    assert!(!shown(cx, "import-open-open-claw-herald"));

    // Continue clears the run and returns to Welcome.
    click(cx, "first-run-import-continue");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bot-import/run/done").len(), 1);
    assert_eq!(first_run.read_with(cx, |fr, _| fr.step()), FirstRunStep::Welcome);
}

#[gpui::test]
fn the_first_run_offers_nothing_where_no_other_bot_app_was_found(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, kuvo::stand_in::first_run::Scenario::Running);
    stand_in.bot_import();
    stand_in.bot_import_sources(Vec::new());
    let (_workspace, cx) = open(cx, stand_in);
    assert!(shown(cx, "first-run-card") && !shown(cx, "first-run-import"));
}
