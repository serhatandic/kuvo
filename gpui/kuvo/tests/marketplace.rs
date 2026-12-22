//! The Marketplace as someone uses it, against the stand-in box (nothing real is reached; it
//! serves the catalog the box ships, logos and all): opened from the rail, an app's own logo, an
//! app connected with its token, an agent added as a bot with its routines off, a skill from a
//! GitHub link previewed and then installed; and where it took over, Settings and New Bot. Clicks
//! and keys go through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::marketplace::{CatalogCheck, Layout, Sample};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, sample: Sample) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    open_computers(cx, sample, None)
}

/// A box that keeps each computer's sign-in (#5457), over these computers.
fn open_fleet(cx: &mut TestAppContext, layout: Layout) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    open_computers(cx, Sample::InUse, Some(layout))
}

fn open_computers(cx: &mut TestAppContext, sample: Sample, layout: Option<Layout>) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_import();
    stand_in.marketplace_sample(sample);
    if let Some(layout) = layout {
        stand_in.marketplace_fleet(layout);
    }
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1320.), px(1600.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (stand_in, workspace, cx)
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

fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<serde_json::Value> {
    stand_in.seen_at(method, route).into_iter().filter_map(|seen| seen.body).collect()
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Option<String>, Option<String>) {
    workspace.read_with(cx, |workspace, cx| {
        let (title, beside) = workspace.title(cx);
        (title.map(|title| title.to_string()), beside.map(|beside| beside.to_string()))
    })
}

#[gpui::test]
fn try_again_on_a_failed_integration_reopens_its_details(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-marketplace");
    stand_in.set_down(true);
    click(cx, "market-button-github");
    assert!(shown(cx, "market-sheet-failed"));
    stand_in.set_down(false);
    click(cx, "market-sheet-failed-retry");
    assert!(shown(cx, "market-field-token"));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/apps/github/add").is_empty());
}

#[gpui::test]
fn apps_show_each_apps_own_logo_as_the_box_serves_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    assert_eq!(title(&workspace, cx), (Some("Integrations".into()), Some("Marketplace".into())));
    // Each catalog app's own mark, read from the box's logo route, drawn as a picture.
    for app in ["github", "linear", "notion", "sentry"] {
        assert!(shown(cx, &format!("market-item-{app}")), "{app} is listed");
        assert!(shown(cx, &format!("market-logo-{app}")), "{app} shows its own logo");
    }
    assert!(!stand_in.seen_at("GET", "kuvo/marketplace/apps/github/logo").is_empty());
    // An app whose sign-in needs Kuvo's own key isn't offered: no dead ends.
    assert!(!shown(cx, "market-item-slack"));
    // What's connected says so in place of a button; what isn't offers the box's words.
    assert!(shown(cx, "market-status-notion") && !shown(cx, "market-button-notion"));
    assert!(shown(cx, "market-button-github") && !shown(cx, "market-status-github"));
}

#[gpui::test]
fn connecting_an_app_sends_its_token_and_the_app_shows_connected(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-marketplace");
    click(cx, "market-button-github");
    assert!(shown(cx, "market-app-sheet"));
    click(cx, "market-field-token");
    cx.simulate_input("ghp_marketplace_token");
    click(cx, "market-app-add");
    assert_eq!(stand_in.seen_at("POST", "kuvo/marketplace/apps/github/add").len(), 1, "added for the setup first");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/github/connect"), vec![json!({ "token": "ghp_marketplace_token" })]);
    // Done: the sheet goes, and the row says it's connected.
    assert!(!shown(cx, "market-app-sheet"));
    assert!(shown(cx, "market-status-github") && !shown(cx, "market-button-github"));
}

#[gpui::test]
fn removing_an_app_from_every_computer_asks_first_in_the_boxs_words(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-item-notion");
    click(cx, "market-app-remove");
    // Asked first: nothing is removed until it's answered.
    assert!(shown(cx, "market-confirm"));
    assert!(stand_in.seen_at("DELETE", "kuvo/marketplace/apps/notion").is_empty());
    click(cx, "market-confirm-cancel");
    assert!(!shown(cx, "market-confirm") && shown(cx, "market-app-sheet"));
    assert!(stand_in.seen_at("DELETE", "kuvo/marketplace/apps/notion").is_empty());
    click(cx, "market-app-remove");
    click(cx, "market-confirm-go");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/marketplace/apps/notion").len(), 1);
    // Back in the catalog, to add again.
    assert!(!shown(cx, "market-app-sheet"));
    assert!(shown(cx, "market-button-notion") && !shown(cx, "market-status-notion"));
}

#[gpui::test]
fn adding_an_agent_makes_its_bot_with_the_routines_off(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::Fresh);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    click(cx, "rail-marketplace");
    click(cx, "market-section-agents");
    click(cx, "market-button-garden-log");
    assert!(shown(cx, "market-agent-sheet"));
    // Where it runs, the account and model, and its routine, off.
    assert!(shown(cx, "market-computer") && shown(cx, "market-model") && shown(cx, "market-routine-weekly"));
    click(cx, "market-add-agent");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/agents/garden-log/add");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["routines"], json!([]), "no routine turned on");
    assert_eq!(sent[0]["computer"], json!("here-key"));
    assert_eq!(sent[0]["name"], json!("Garden Log"));
    assert!(sent[0]["model"]["id"].is_string());
    // The bot is made, and its conversation opens, as New Bot's does.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    let bot = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned())).expect("its conversation");
    assert!(shown(cx, &format!("bot-{bot}")), "listed in Bots");
    assert_eq!(title(&workspace, cx).0.as_deref(), Some("Garden Log"));
}

#[gpui::test]
fn a_skill_from_a_github_link_shows_its_files_then_installs(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    let link = "https://github.com/acme/agent-skills/tree/main/pr-checklist";
    click(cx, "market-search");
    cx.simulate_input(link);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/skills/preview"), vec![json!({ "from": link })]);
    // Its files, as the box read them, before anything is installed.
    assert!(shown(cx, "market-preview-sheet") && shown(cx, "market-skill-files") && shown(cx, "market-file-text"));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/skills/install").is_empty());
    // #5475: a press on the dimmed backdrop closes it like Cancel (nothing installed), as in
    // every sheet; opened again, it's the same.
    let card = bounds(cx, "market-preview-sheet").unwrap();
    cx.simulate_click(gpui::point(card.left() / 2., card.center().y), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(!shown(cx, "market-preview-sheet"), "closed by a press on the dimmed backdrop");
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/skills/install").is_empty());
    click(cx, "market-search");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "market-preview-sheet"));
    click(cx, "market-install-skill");
    let installed = bodies(&stand_in, "POST", "kuvo/marketplace/skills/install");
    assert_eq!(installed.len(), 1);
    assert!(installed[0]["preview"].is_string(), "the bytes previewed, by their preview");
    assert!(!shown(cx, "market-preview-sheet"));
    // It's one of your skills now, on, with its switch.
    assert!(shown(cx, "market-item-pr-checklist") && shown(cx, "market-switch-pr-checklist"));
}

#[gpui::test]
fn settings_no_longer_has_integrations_or_skills(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    // Integrations and skills are the Marketplace's.
    for gone in ["integrations", "skills"] {
        assert!(!shown(cx, &format!("settings-tab-{gone}")) && !shown(cx, &format!("setting-{gone}")), "{gone}");
    }
}

#[gpui::test]
fn new_bot_and_marketplace_show_the_same_catalog_bot(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::Fresh);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    click(cx, "rail-bots");
    click(cx, "new-bot");
    assert!(shown(cx, "new-suggestion-garden-log"));
    click(cx, "new-marketplace");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
    assert_eq!(title(&workspace, cx), (Some("Bots".into()), Some("Marketplace".into())));
    assert!(shown(cx, "market-item-garden-log"));
}

/// The looks Marketplace draws for `bot`: its row's, and its Add Bot sheet's.
fn market_looks(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, bot: &str) -> (Look, Look) {
    let row = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).bot_look(bot)).expect("its row");
    click(cx, &format!("market-button-{bot}"));
    assert!(shown(cx, "market-agent-sheet"));
    let sheet = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_bot_look()).expect("its sheet");
    (row, sheet)
}

#[gpui::test]
fn a_catalog_bot_keeps_its_own_face_in_new_bot_its_row_and_its_sheet(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::Fresh);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    click(cx, "rail-bots");
    click(cx, "new-bot");
    click(cx, "new-suggestion-garden-log");
    let offered = workspace.read_with(cx, |workspace, cx| {
        let bots = workspace.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots");
        bots.read(cx).form_look()
    }).expect("New Bot's look");
    assert_eq!(offered, Look { color: "mint".into(), shape: "squircle".into(), face: "happy".into() });
    click(cx, "new-marketplace");
    assert_eq!(market_looks(&workspace, cx, "garden-log"), (offered.clone(), offered));
}

/// The face it had before Marketplace was given looks, the same in both places.
fn face_for_garden_log() -> Look {
    Look { color: "violet".into(), shape: "bloom".into(), face: "calm".into() }
}

#[gpui::test]
fn a_catalog_bot_without_a_look_keeps_the_face_made_from_its_id(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::Fresh);
    let mut bot = StandIn::catalog_bot();
    bot.as_object_mut().unwrap().remove("look");
    stand_in.catalog_bots(vec![bot]);
    click(cx, "rail-marketplace");
    click(cx, "market-section-agents");
    assert_eq!(market_looks(&workspace, cx, "garden-log"), (face_for_garden_log(), face_for_garden_log()));
}

/// Each computer's Agents tab in Settings has no servers of its own: they're in Marketplace (#5210).
#[gpui::test]
fn settings_agents_tab_lists_no_servers(cx: &mut TestAppContext) {
    let (_, _workspace, cx) = open(cx, Sample::InUse);
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-agents");
    assert!(!shown(cx, "row-servers") && !shown(cx, "row-server-files") && !shown(cx, "row-timeout-startup"));
}

// MARK: Integrations (#5311): one list of the catalog's, your links and every computer's commands,
// narrowed by filter chips over it, and added from one field.

/// The Marketplace as it reads now: the category picked, and whether only what's added shows.
fn filters(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Option<String>, bool) {
    workspace.read_with(cx, |workspace, cx| {
        let market = workspace.marketplace().read(cx);
        (market.category().map(str::to_owned), market.added_only())
    })
}

/// The last list asked for, with what narrowed it.
fn last_read(stand_in: &StandIn) -> String {
    stand_in.seen_at("GET", "kuvo/marketplace").last().map(|seen| seen.path.clone()).unwrap_or_default()
}

#[gpui::test]
fn the_sidebar_has_only_the_three_areas_and_categories_are_chips_over_the_list(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    // Areas in the sidebar; no categories there, and no Your Servers.
    for area in ["apps", "agents", "skills"] {
        assert!(shown(cx, &format!("market-section-{area}")), "{area}");
    }
    assert!(!shown(cx, "market-categories") && !shown(cx, "market-servers") && !shown(cx, "market-category-all"));
    // All, Added, then the categories, as chips under Search.
    let search = bounds(cx, "market-search").expect("Search");
    let chips = bounds(cx, "market-chips").expect("the chips");
    assert!(chips.top() >= search.bottom(), "the chips sit under Search");
    for chip in ["all", "added", "code", "work", "data"] {
        assert!(shown(cx, &format!("market-chip-{chip}")), "{chip}");
    }
    assert!(!shown(cx, "market-filtered"), "nothing narrowed yet");
    // A category: only its integrations, with how many and the way back.
    click(cx, "market-chip-code");
    assert_eq!(filters(&workspace, cx), (Some("Code".into()), false));
    assert_eq!(last_read(&stand_in), "kuvo/marketplace?category=Code");
    assert!(shown(cx, "market-item-github") && shown(cx, "market-item-sentry") && !shown(cx, "market-item-notion"));
    assert!(shown(cx, "market-filtered") && shown(cx, "market-clear-filter"));
    // One category at a time: another takes its place.
    click(cx, "market-chip-work");
    assert_eq!(filters(&workspace, cx), (Some("Work".into()), false));
    assert!(shown(cx, "market-item-notion") && !shown(cx, "market-item-github"));
    // Added, on as well as the category.
    click(cx, "market-chip-added");
    assert_eq!(filters(&workspace, cx), (Some("Work".into()), true));
    assert_eq!(last_read(&stand_in), "kuvo/marketplace?category=Work&added=true");
    assert!(shown(cx, "market-item-notion") && !shown(cx, "market-item-atlassian"), "only what's added");
    // Clear Filter: all of them again.
    click(cx, "market-clear-filter");
    assert_eq!(filters(&workspace, cx), (None, false));
    assert_eq!(last_read(&stand_in), "kuvo/marketplace");
    assert!(shown(cx, "market-item-github") && shown(cx, "market-item-notion") && !shown(cx, "market-filtered"));
}

#[gpui::test]
fn integrations_you_added_are_in_the_one_list_with_their_computer(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    // Your link and each computer's command among the catalog's, in no group of their own.
    for item in ["github", "notion", "internal-deploy", "local:here-key:filesystem", "local:mini-key:postgres"] {
        assert!(shown(cx, &format!("market-item-{item}")), "{item}");
    }
    assert!(!shown(cx, "market-group-yours") && !shown(cx, "market-group-code"), "one list, not groups");
    assert!(shown(cx, "market-status-local:mini-key:postgres"), "its live status");
    // Added: the catalog's added, and yours, nothing else.
    click(cx, "market-chip-added");
    assert_eq!(last_read(&stand_in), "kuvo/marketplace?added=true");
    for item in ["notion", "internal-deploy", "local:here-key:filesystem", "local:mini-key:postgres"] {
        assert!(shown(cx, &format!("market-item-{item}")), "{item} is added");
    }
    assert!(!shown(cx, "market-item-atlassian") && !shown(cx, "market-item-stripe"));
    // Searched: the box narrows it.
    click(cx, "market-chip-all");
    click(cx, "market-search");
    cx.simulate_input("post");
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(last_read(&stand_in), "kuvo/marketplace?q=post");
    assert!(shown(cx, "market-item-local:mini-key:postgres") && !shown(cx, "market-item-github"));
}

#[gpui::test]
fn a_link_is_read_as_one_for_every_computer_named_and_added(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    assert!(shown(cx, "market-add-sheet"));
    assert!(!shown(cx, "market-add-web") && !shown(cx, "market-add-local"), "nothing typed, nothing said");
    click(cx, "market-add-input");
    cx.simulate_input("https://mcp.example.com/mcp");
    // The box reads it, adding nothing: a link, on the web for every computer, its name suggested.
    let checks = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert!(checks.iter().all(|body| body["check"] == json!(true)), "only checked so far");
    assert_eq!(checks.last().map(|body| body["input"].clone()), Some(json!("https://mcp.example.com/mcp")));
    assert!(shown(cx, "market-add-web") && !shown(cx, "market-add-local") && !shown(cx, "market-add-computer"));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!((added["input"].clone(), added["title"].clone(), added["check"].clone()), (json!("https://mcp.example.com/mcp"), json!("mcp.example.com"), json!(false)));
    // Done: in the list, with the others.
    assert!(!shown(cx, "market-add-sheet"));
    assert!(shown(cx, "market-item-mcp-example-com") && shown(cx, "market-item-github"));
}

#[gpui::test]
fn a_link_that_asks_for_a_sign_in_opens_it_as_its_added(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://mcp.signin.example.com/mcp");
    click(cx, "market-add-submit");
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://auth.example.com/")));
    assert!(shown(cx, "market-app-sheet") && shown(cx, "market-signing-in"));
}

#[gpui::test]
fn a_command_runs_on_the_computer_picked(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("uvx mcp-server-git --repository .");
    // A command: it asks where it runs, this computer first; its name from the command.
    assert!(shown(cx, "market-add-local") && shown(cx, "market-add-computer") && !shown(cx, "market-add-web"));
    let checks = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert_eq!(checks.last().map(|body| body["computer"].clone()), Some(json!("here-key")), "this computer, unless another is picked");
    // On the other computer: asked again there.
    click(cx, "market-add-computer");
    click(cx, "menu-item-Studio Mini");
    let checks = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert_eq!(checks.last().map(|body| (body["computer"].clone(), body["check"].clone())), Some((json!("mini-key"), json!(true))));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!((added["input"].clone(), added["title"].clone(), added["computer"].clone(), added["check"].clone()), (json!("uvx mcp-server-git --repository ."), json!("mcp-server-git"), json!("mini-key"), json!(false)));
    assert!(!shown(cx, "market-add-sheet"));
    assert!(shown(cx, "market-item-local:mini-key:mcp-server-git"));
}

#[gpui::test]
fn a_name_typed_over_the_suggestion_stays_as_typed(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-name");
    cx.simulate_input("Files");
    click(cx, "market-add-input");
    cx.simulate_input("npx -y @scope/files-server ~/Docs");
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert_eq!(sent.last().map(|body| body["title"].clone()), Some(json!("Files")));
    assert!(shown(cx, "market-item-local:here-key:Files"));
}

#[gpui::test]
fn removing_a_command_removes_it_from_its_computer(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-item-local:mini-key:postgres");
    assert!(shown(cx, "market-app-sheet"));
    click(cx, "market-app-remove");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/marketplace/apps/local%3Amini-key%3Apostgres").len(), 1, "by its computer and name, as one part");
    assert!(!shown(cx, "market-app-sheet") && !shown(cx, "market-item-local:mini-key:postgres"));
}

/// #5474: the Skills page has no "Other Places" (Add Place): its buttons at the top add skills.
#[gpui::test]
fn the_skills_page_has_no_other_places(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    assert!(shown(cx, "market-chip-your-skills"), "the skills page itself");
    assert!(!shown(cx, "market-place-add"), "no Add Place, though the box still says its places");
}

/// A skill two computers have differently: its page says which has which, in the box's words;
/// one without, says nothing of it.
#[gpui::test]
fn a_skill_page_says_which_computer_has_which_version(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-item-frontend-design");
    assert_eq!(stand_in.seen_at("GET", "kuvo/marketplace/skills/frontend-design").len(), 1);
    assert!(shown(cx, "market-skill-sheet") && shown(cx, "market-skill-status-frontend-design"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "market-item-release");
    assert!(shown(cx, "market-skill-sheet") && !shown(cx, "market-skill-status-release"));
}

#[gpui::test]
fn a_skill_with_a_newer_version_shows_update_on_its_row_only(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_skill_update("review-changes");
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    let update = bounds(cx, "market-update-review-changes").expect("Update on the row with a newer version");
    let row = bounds(cx, "market-item-review-changes").expect("its row");
    assert!(update.top() >= row.top() && update.bottom() <= row.bottom(), "Update is on its row");
    for id in ["pr-checklist", "release", "frontend-design"] {
        assert!(!shown(cx, &format!("market-update-{id}")), "{id} has no newer version known");
    }
}

#[gpui::test]
fn tapping_update_shows_the_changed_files_and_diff_then_updates_a_catalog_skill(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_skill_update("review-changes");
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-update-review-changes");
    assert_eq!(stand_in.seen_at("GET", "kuvo/marketplace/skills/review-changes").len(), 1);
    assert!(shown(cx, "market-update-sheet") && !shown(cx, "market-skill-sheet"));
    assert!(shown(cx, "market-update-files"));
    assert!(shown(cx, "market-update-file-SKILL.md") && shown(cx, "market-update-file-examples/new-step.md"));
    assert!(shown(cx, "market-update-diff") && shown(cx, "market-update-diff-lines"));
    assert!(bodies(&stand_in, "POST", "kuvo/marketplace/skills/review-changes/add").is_empty());

    click(cx, "market-update-confirm");
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/marketplace/skills/review-changes/add"),
        vec![json!({ "version": "2.0.0", "revision": "rev-update-review-changes", "was": "rev-review-changes" })]
    );
    assert!(!shown(cx, "market-update-sheet"));
    assert!(!shown(cx, "market-update-review-changes"), "nothing newer to offer once updated");
}

#[gpui::test]
fn updating_a_github_skill_from_its_row_installs_the_checked_preview(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_skill_update("pr-checklist");
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-update-pr-checklist");
    assert!(shown(cx, "market-update-sheet"));
    assert!(shown(cx, "market-update-file-SKILL.md") && shown(cx, "market-update-diff-lines"));
    assert!(bodies(&stand_in, "POST", "kuvo/marketplace/skills/install").is_empty());

    click(cx, "market-update-confirm");
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/marketplace/skills/install"),
        vec![json!({ "preview": "preview-update-pr-checklist", "was": "rev-pr-checklist" })]
    );
    assert!(!shown(cx, "market-update-sheet"));
    assert!(!shown(cx, "market-update-pr-checklist"));
}

#[gpui::test]
fn agents_and_skills_have_chips_too(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    assert!(!shown(cx, "market-categories"));
    assert!(shown(cx, "market-chip-all") && shown(cx, "market-chip-your-skills") && !shown(cx, "market-chip-added"));
    assert!(!shown(cx, "market-filter-kuvo") && !shown(cx, "market-filter-yours"), "no Kuvo or Yours of its own");
    click(cx, "market-chip-your-skills");
    assert_eq!(filters(&workspace, cx), (Some("Your skills".into()), false));
    assert!(shown(cx, "market-item-pr-checklist") && shown(cx, "market-filtered"));
    click(cx, "market-section-agents");
    assert!(shown(cx, "market-chip-all") && shown(cx, "market-chip-personal"));
    assert_eq!(title(&workspace, cx), (Some("Bots".into()), Some("Marketplace".into())));
}

#[gpui::test]
fn a_command_whose_name_is_taken_can_be_named_and_put_on_another_computer(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("npx -y @modelcontextprotocol/server-filesystem ~/Projects");
    assert!(shown(cx, "market-add-name-taken"), "filesystem is on this computer already");
    click(cx, "market-add-name");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("projects");
    let checks = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert_eq!(checks.last().map(|body| (body["title"].clone(), body["check"].clone())), Some((json!("projects"), json!(true))));
    assert!(!shown(cx, "market-add-check-problem") && shown(cx, "market-add-computer"));
    click(cx, "market-add-computer");
    click(cx, "menu-item-Studio Mini");
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!((added["title"].clone(), added["computer"].clone(), added["check"].clone()), (json!("projects"), json!("mini-key"), json!(false)));
    assert!(shown(cx, "market-item-local:mini-key:projects"));
}

/// Advanced: a header the box turns down stays to be fixed, and goes with the link once it's right.
#[gpui::test]
fn headers_stay_through_a_refused_check_and_go_with_the_link(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://mcp.example.com/mcp");
    click(cx, "market-add-advanced");
    click(cx, "market-add-pair-add");
    cx.simulate_input("Authorization");
    click(cx, "market-add-pair-value-0");
    cx.simulate_input("Bearer abc");
    // Ask for a check by editing the name, keeping the same destination.
    click(cx, "market-add-name");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("mcp-example-com");
    assert!(shown(cx, "market-add-check-problem") && shown(cx, "market-add-pair-value-0") && shown(cx, "market-add-web"));
    click(cx, "market-add-pair-value-0");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("Bearer {env:MCP_KEY}");
    click(cx, "market-add-codemode");
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!((added["headers"].clone(), added["codemode"].clone(), added["check"].clone()), (json!({ "Authorization": "Bearer {env:MCP_KEY}" }), json!(true), json!(false)));
    assert!(shown(cx, "market-item-mcp-example-com"));
}

/// Added, but its sign-in couldn't start: added all the same, and the box's words say why.
#[gpui::test]
fn a_sign_in_that_cant_start_says_why_and_the_link_stays_added(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://mcp.signin-broken.example.com/mcp");
    click(cx, "market-add-submit");
    assert!(!shown(cx, "market-add-sheet") && cx.opened_url().is_none());
    assert!(shown(cx, "market-problem") && shown(cx, "market-item-mcp-signin-broken-example-com"));
}

// MARK: What the box says since #5372 (#5375): its own Add Integration, a taken name beside where a
// command runs, the filtered line, and where a link of your own is.

#[gpui::test]
fn add_integration_is_the_boxs_one_button(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    assert!(shown(cx, "market-add-integration"));
    assert!(!shown(cx, "market-action-custom"), "no second button");
    click(cx, "market-add-integration");
    assert!(shown(cx, "market-add-sheet") && shown(cx, "market-add-input") && !shown(cx, "market-form-sheet"));
}

/// The box's Add Integration in the box's words (as a box in another language says them).
#[gpui::test]
fn add_integration_says_the_boxs_words(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_add_words(["Integration hinzufügen", "Neue Integration", "Link oder Befehl", "Hinzufügen"]);
    click(cx, "rail-marketplace");
    let button = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).add_button_title().map(str::to_owned));
    assert_eq!(button.as_deref(), Some("Integration hinzufügen"));
    click(cx, "market-add-integration");
    let words = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).add_sheet_words());
    assert_eq!(words, Some(("Neue Integration".into(), "Link oder Befehl".into(), "Hinzufügen".into())));
    assert!(!shown(cx, "market-action-custom"));
}

/// The box says the command is one, and that its name is taken on this computer: where it runs
/// shows all the same, the name's conflict quietly under it, and Add waits for another name or
/// another computer.
#[gpui::test]
fn a_taken_name_still_says_where_a_command_runs(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("npx -y @modelcontextprotocol/server-filesystem ~/Projects");
    assert!(shown(cx, "market-add-local") && shown(cx, "market-add-computer"), "Runs on, though the name is taken");
    assert!(shown(cx, "market-add-name-taken") && !shown(cx, "market-add-check-problem"));
    click(cx, "market-add-submit");
    click(cx, "market-add-name");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom").iter().all(|body| body["check"] == json!(true)), "nothing added under a taken name, by click or Enter");
    // A free name of your own, then back to the one suggested: taken again, as the box said.
    cx.simulate_input("-2");
    assert!(!shown(cx, "market-add-name-taken"));
    cx.simulate_keystrokes("backspace backspace");
    cx.run_until_parked();
    assert!(shown(cx, "market-add-name-taken"));
    // On the other computer the name is free.
    click(cx, "market-add-computer");
    click(cx, "menu-item-Studio Mini");
    assert!(!shown(cx, "market-add-name-taken"));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!((added["title"].clone(), added["computer"].clone(), added["check"].clone()), (json!("filesystem"), json!("mini-key"), json!(false)));
    assert!(shown(cx, "market-item-local:mini-key:filesystem"));
}

#[gpui::test]
fn the_filtered_line_is_the_boxs(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    let words = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).filtered_line_words());
    click(cx, "rail-marketplace");
    assert_eq!(words(&workspace, cx), None);
    click(cx, "market-chip-work");
    click(cx, "market-chip-added");
    assert_eq!(words(&workspace, cx).as_deref(), Some("2 added integrations in Work"));
    stand_in.marketplace_filtered_words("Eine hinzugefügte Integration in Work");
    click(cx, "market-chip-added");
    click(cx, "market-chip-added");
    assert_eq!(words(&workspace, cx).as_deref(), Some("Eine hinzugefügte Integration in Work"), "as the box says it");
    assert!(shown(cx, "market-filtered"));
}

/// A link of your own says where it is (its address's origin), in place of "Custom MCP server.".
#[gpui::test]
fn a_link_of_your_own_says_its_address(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open(cx, Sample::InUse);
    let lines = |id: &str, workspace: &Entity<Workspace>, cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).item_lines(id));
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://mcp.example.com/v1/mcp?team=fixture");
    click(cx, "market-add-submit");
    assert_eq!(lines("mcp-example-com", &workspace, cx), Some(("https://mcp.example.com".into(), None)));
    assert_eq!(lines("internal-deploy", &workspace, cx), Some(("https://deploy.example.com".into(), None)));
    assert!(shown(cx, "market-address-mcp-example-com") && shown(cx, "market-address-internal-deploy"));
    assert!(!shown(cx, "market-address-github"), "the catalog's keep their words");
}

// MARK: Signing in on every computer (#5457): the integration's sheet is its computers, each with
// the box's words and actions; Sign In on All goes through the computers ticked in turn (#5571).

type Cx = VisualTestContext;

fn words(workspace: &Entity<Workspace>, cx: &mut Cx) -> kuvo::marketplace::SheetWords {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_words()).expect("an integration's sheet of computers")
}

fn row(words: &kuvo::marketplace::SheetWords, computer: &str) -> kuvo::marketplace::RowWords {
    words.rows.iter().find(|row| row.computer == computer).cloned().unwrap_or_else(|| panic!("a row for {computer}"))
}

/// All the words an integration's sheet shows (its head, introduction, summary and rows).
fn sheet_text(workspace: &Entity<Workspace>, cx: &mut Cx) -> String {
    let said = words(workspace, cx);
    let intro = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_intro()).unwrap_or_default();
    let mut all = format!("{} {} {} {}", intro, said.name, said.line, said.signed_in.clone().unwrap_or_default());
    for row in &said.rows {
        all.push_str(&format!(" {} {} {}", row.name, row.words, row.line.clone().unwrap_or_default()));
        for action in &row.actions {
            all.push_str(action);
        }
    }
    if let Some(all_button) = &said.sign_in_all {
        all.push_str(all_button);
    }
    all
}

fn open_integration(cx: &mut Cx, id: &str) {
    click(cx, "rail-marketplace");
    click(cx, &format!("market-item-{id}"));
    assert!(shown(cx, "market-app-sheet"));
}

/// Time passes while a sign-in is followed (its status is asked every second and a half).
fn follow(cx: &mut Cx) {
    cx.executor().advance_clock(std::time::Duration::from_millis(1600));
    cx.run_until_parked();
}

#[gpui::test]
fn one_computer_signs_in_from_its_row_and_the_sheet_says_the_integration_once(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::One);
    open_integration(cx, "linear");
    let said = words(&workspace, cx);
    assert_eq!((said.name.as_str(), said.rows.len()), ("Linear", 1));
    assert_eq!(said.signed_in.as_deref(), Some("Not signed in"));
    let here = row(&said, "here-key");
    assert_eq!((here.words.as_str(), here.actions.as_slice()), ("Not signed in", ["Sign In".to_owned()].as_slice()));
    // The name is the sheet's head, once: no title bar over a repeat of it.
    assert!(shown(cx, "market-app-name") && shown(cx, "market-signins-row-here-key") && shown(cx, "market-sheet-close"));
    assert!(!shown(cx, "market-rename"), "a catalog integration keeps its name");
    assert!(!shown(cx, "market-signin-all") && shown(cx, "market-signin-done"), "one computer: its row's Sign In is the only one");
    click(cx, "market-signin-here-key");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in"), vec![json!({ "computer": "here-key" })]);
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://auth.example.com/linear/")));
    assert_eq!(row(&words(&workspace, cx), "here-key").words, "Waiting for you in the browser");
    assert!(shown(cx, "market-signin-page") && shown(cx, "market-signin-cancel-here-key"));
    // Allowed in the browser: the row says so, and the sheet stays.
    stand_in.marketplace_sign_in_done("linear", "here-key");
    follow(cx);
    let said = words(&workspace, cx);
    assert_eq!((row(&said, "here-key").words.as_str(), said.signed_in.as_deref()), ("Signed in", Some("Signed in")));
    assert!(shown(cx, "market-app-sheet") && !shown(cx, "market-signin-page") && shown(cx, "market-signin-more-here-key"));
}

#[gpui::test]
fn a_computer_that_is_signed_in_offers_signing_in_again_or_out(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Two);
    open_integration(cx, "notion");
    let said = words(&workspace, cx);
    assert_eq!(row(&said, "here-key").actions, ["Sign Out", "Sign In Again"]);
    assert_eq!(said.signed_in.as_deref(), Some("Signed in on 1 of 2 computers"));
    // Sign Out sends only that computer.
    click(cx, "market-signin-more-here-key");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/notion/sign-out"), vec![json!({ "computer": "here-key" })]);
    assert_eq!(row(&words(&workspace, cx), "here-key").words, "Not signed in");
}

/// A failed call on devbox, with its sign-in checked from here. Even identical errors
/// only offer Sign In for the integration and computer whose row confirms it.
#[gpui::test]
fn a_failed_call_offers_sign_in_only_for_its_computers_missing_sign_in(cx: &mut TestAppContext) {
    let (here, workspace, cx) = open_fleet(cx, Layout::Setup);
    here.share_setup_lists();
    let peer = here.peer_box("key_devbox").unwrap();
    let failed = |id: &str| json!({
        "type":"assistant", "id":id, "time":{"created":NOW, "completed":NOW}, "agent":"build", "finish":"stop",
        "content":[{"type":"tool", "id":"call", "name":"kuvo_integration_call", "integration":"linear",
            "state":{"status":"error", "error":"Call failed", "input":{}}}]
    });
    peer.add_message("ses_invoices", failed("remote"));
    here.add_message("ses_dark", failed("local"));
    here.marketplace_sign_in_done("linear", "key_stand_in");
    workspace.update_in(cx, |w, _, cx| w.read_at_once(cx));
    let open = |cx: &mut Cx, session: &str| {
        workspace.update_in(cx, |w, window, cx| w.open_read_at_once(session, window, cx));
        cx.run_until_parked();
    };
    open(cx, "ses_dark");
    assert!(shown(cx, "tool-local:0") && !shown(cx, "integration-sign-in-local:0"));
    open(cx, "ses_invoices");
    let button = "integration-sign-in-remote:0";
    assert!(bounds(cx, button).unwrap().top() >= bounds(cx, "tool-remote:0").unwrap().bottom());
    click(cx, button);
    assert_eq!(focused(&words(&workspace, cx)), ["key_devbox"]);
    assert!(sheet_ticks(&workspace, cx).is_empty());
    assert!(cx.opened_url().is_none());
    click(cx, "market-signin-key_devbox-sign-in");
    assert_eq!(bodies(&here, "POST", "kuvo/marketplace/apps/linear/sign-in"), [json!({"computer":"key_devbox"})]);
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://auth.example.com/linear/")));
    here.marketplace_sign_in_done("linear", "key_devbox");
    follow(cx);
    open(cx, "ses_invoices");
    assert!(shown(cx, "tool-remote:0") && !shown(cx, button));
    here.marketplace_sign_in_refused("linear", "key_devbox");
    open(cx, "ses_dark");
    open(cx, "ses_invoices");
    assert!(shown(cx, button));
    here.marketplace_computer_away("key_devbox", true);
    open(cx, "ses_dark");
    open(cx, "ses_invoices");
    assert!(shown(cx, "tool-remote:0") && !shown(cx, button));
    here.marketplace_sign_in_refused("linear", "key_stand_in");
    open(cx, "ses_dark");
    click(cx, "integration-sign-in-local:0");
    assert_eq!(focused(&words(&workspace, cx)), ["key_stand_in"]);
    assert!(shown(cx, "market-signin-key_stand_in-try-again"));
}

/// The agent said something after the failed call, so the call is only counted: its computer's
/// missing sign-in is still offered in the chat, with the count closed. So it is while the agent
/// may still go on.
#[gpui::test]
fn a_failed_call_the_agent_carried_on_from_still_offers_its_sign_in(cx: &mut TestAppContext) {
    let (here, workspace, cx) = open_fleet(cx, Layout::Setup);
    here.share_setup_lists();
    let peer = here.peer_box("key_devbox").unwrap();
    let step = |id: &str, finish: &str, content: Value| json!({
        "type":"assistant", "id":id, "time":{"created":NOW, "completed":NOW}, "agent":"build", "finish":finish, "content":[content]
    });
    let failed = json!({"type":"tool", "id":"call", "name":"kuvo_integration_call", "integration":"linear",
        "state":{"status":"error", "error":"Call failed", "input":{}}});
    let said = json!({"type":"text", "text":"I went on without Linear."});
    peer.add_message("ses_invoices", step("remote", "tool-calls", failed.clone()));
    peer.add_message("ses_invoices", step("remote-said", "stop", said.clone()));
    peer.add_message("ses_releases", step("running", "tool-calls", failed.clone()));
    here.add_message("ses_dark", step("local", "tool-calls", failed));
    here.add_message("ses_dark", step("local-said", "stop", said));
    here.marketplace_sign_in_done("linear", "key_stand_in");
    workspace.update_in(cx, |w, _, cx| w.read_at_once(cx));
    let open = |cx: &mut Cx, session: &str| {
        workspace.update_in(cx, |w, window, cx| w.open_read_at_once(session, window, cx));
        cx.run_until_parked();
    };
    open(cx, "ses_dark");
    assert!(!shown(cx, "tool-local:0") && !shown(cx, "integration-sign-in-local:0"), "signed in: nothing to ask");
    open(cx, "ses_releases");
    assert!(!shown(cx, "tool-running:0") && shown(cx, "integration-sign-in-running:0"), "under way");
    open(cx, "ses_invoices");
    let button = "integration-sign-in-remote:0";
    assert!(!shown(cx, "tool-remote:0") && shown(cx, button), "the button without its step");
    click(cx, button);
    assert_eq!(focused(&words(&workspace, cx)), ["key_devbox"]);
    here.marketplace_sign_in_done("linear", "key_devbox");
    open(cx, "ses_dark");
    open(cx, "ses_invoices");
    assert!(!shown(cx, button), "signed in since");
}

/// An integration's sheet opened for one computer's sign-in, as a row elsewhere in the app opens it.
fn open_for(workspace: &Entity<Workspace>, cx: &mut Cx, asked: &[(&str, &str)]) {
    let marketplace = workspace.read_with(cx, |workspace, _| workspace.marketplace().clone());
    marketplace.update_in(cx, |view, window, cx| {
        for (id, computer) in asked {
            view.open_integration(id, Some(computer), window, cx);
        }
    });
}

fn focused(words: &kuvo::marketplace::SheetWords) -> Vec<&str> {
    words.rows.iter().filter(|row| row.focus).map(|row| row.computer.as_str()).collect()
}

/// The sheet opened for one computer, then for another before the first was read: whichever answer
/// comes last, it stays the integration and the computer asked for last. (Each run has the answers
/// come in another order.)
#[gpui::test(iterations = 20)]
fn a_late_answer_never_changes_the_integration_or_computer_a_sheet_is_for(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open_fleet(cx, Layout::Three);
    click(cx, "rail-marketplace");
    for (earlier, last) in [(("notion", "mini-key"), ("linear", "hetzner-key")), (("linear", "mini-key"), ("linear", "hetzner-key"))] {
        open_for(&workspace, cx, &[earlier, last]);
        cx.run_until_parked();
        let said = words(&workspace, cx);
        assert_eq!((said.name.as_str(), focused(&said)), ("Linear", vec!["hetzner-key"]), "after {earlier:?}");
    }
}

/// A sign-in under way for one computer: asked for again it goes on, and the sheet opened for
/// another computer ends it, so its answer never lands there.
#[gpui::test]
fn a_sign_in_goes_on_for_its_own_computer_and_ends_as_the_sheet_opens_for_another(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    click(cx, "rail-marketplace");
    open_for(&workspace, cx, &[("linear", "mini-key")]);
    cx.run_until_parked();
    click(cx, "market-signin-mini-key-sign-in");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in"), vec![json!({ "computer": "mini-key" })]);
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://auth.example.com/linear/")));
    open_for(&workspace, cx, &[("linear", "mini-key")]);
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/apps/linear/cancel").is_empty(), "its page is still open in the browser");
    assert!(shown(cx, "market-signin-cancel-mini-key"));
    open_for(&workspace, cx, &[("linear", "hetzner-key")]);
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/marketplace/apps/linear/cancel").len(), 1);
    follow(cx);
    assert_eq!(focused(&words(&workspace, cx)), ["hetzner-key"]);
    assert!(shown(cx, "market-signin-hetzner-key-sign-in") && !shown(cx, "market-signin-page"));
}

#[gpui::test]
fn sign_in_on_all_goes_through_the_computers_in_turn_with_the_boxs_progress(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    open_integration(cx, "linear");
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Sign In on 3 Computers"));
    click(cx, "market-signin-all");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in-all"), vec![json!({ "action": "start", "computers": ["here-key", "mini-key", "hetzner-key"] })]);
    // The first computer's page opens here; its row says it's waited on, and the others wait.
    let first = cx.opened_url().expect("its page");
    assert!(first.starts_with("https://auth.example.com/linear/"), "{first}");
    let said = words(&workspace, cx);
    assert_eq!(row(&said, "here-key").words, "Waiting for you in the browser");
    assert_eq!(row(&said, "mini-key").words, "Not signed in");
    assert!(shown(cx, "market-signin-skip-here-key") && shown(cx, "market-signin-all-stop"));
    // Each computer's turn opens its own page, once, as the one before is done.
    let mut pages = vec![first];
    for (done, next) in [("here-key", Some("mini-key")), ("mini-key", Some("hetzner-key")), ("hetzner-key", None)] {
        stand_in.marketplace_sign_in_done("linear", done);
        follow(cx);
        if next.is_some() {
            let page = cx.opened_url().expect("the next page");
            assert!(!pages.contains(&page), "a new page for the next computer");
            pages.push(page);
        }
    }
    let said = words(&workspace, cx);
    assert_eq!(said.signed_in.as_deref(), Some("Signed in"));
    assert!(said.rows.iter().all(|row| row.words == "Signed in") && said.sign_in_all.is_none());
    assert!(!shown(cx, "market-signin-all") && shown(cx, "market-signin-done"), "nothing left to sign in");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in-all");
    assert!(sent.iter().any(|body| body["action"] == json!("next") && body["computer"] == json!("mini-key")), "{sent:?}");
}

#[gpui::test]
fn a_computer_can_be_skipped_and_the_rest_go_on(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    open_integration(cx, "linear");
    click(cx, "market-signin-all");
    click(cx, "market-signin-skip-here-key");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in-all");
    assert!(sent.iter().any(|body| body["action"] == json!("skip") && body["computer"] == json!("here-key")), "{sent:?}");
    // Its turn is over; the next computer's page is open.
    let said = words(&workspace, cx);
    assert_eq!(row(&said, "here-key").words, "Not signed in");
    assert_eq!(row(&said, "mini-key").words, "Waiting for you in the browser");
    assert!(shown(cx, "market-signin-skip-mini-key") && !shown(cx, "market-signin-skip-here-key"));
    // Finish Later stops the run and sends it, keeping what's done.
    stand_in.marketplace_sign_in_done("linear", "mini-key");
    follow(cx);
    assert_eq!(row(&words(&workspace, cx), "hetzner-key").words, "Waiting for you in the browser");
    click(cx, "market-signin-all-stop");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in-all");
    assert!(sent.iter().any(|body| body["action"] == json!("cancel")), "{sent:?}");
    assert!(!shown(cx, "market-signin-all-stop") && shown(cx, "market-signin-all"));
    assert_eq!(row(&words(&workspace, cx), "mini-key").words, "Signed in");
}

#[gpui::test]
fn an_away_computer_and_one_that_cant_keep_sign_ins_say_so_and_are_not_asked(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::ThreeOneAway);
    open_integration(cx, "linear");
    let said = words(&workspace, cx);
    let away = row(&said, "hetzner-key");
    assert_eq!((away.words.as_str(), away.actions.len()), ("Away", 0));
    assert_eq!(away.line, None, "what waits for it is said once, under the computers");
    assert!(!shown(cx, "market-signin-hetzner-key") && shown(cx, "market-signins-row-hetzner-key"));
    assert_eq!(said.sign_in_all.as_deref(), Some("Sign In on 2 Computers"), "only the two that can");
    assert_eq!(sheet_ticks(&workspace, cx), [("here-key".to_owned(), true, true), ("mini-key".to_owned(), true, true), ("hetzner-key".to_owned(), false, false)], "away: greyed and unticked");
    assert!(shown(cx, "market-pick-later"), "it says what waits for hetzner");
    click(cx, "market-signin-all");
    stand_in.marketplace_sign_in_done("linear", "here-key");
    follow(cx);
    stand_in.marketplace_sign_in_done("linear", "mini-key");
    follow(cx);
    let said = words(&workspace, cx);
    assert_eq!(row(&said, "hetzner-key").words, "Away", "never asked");
    assert_eq!(said.signed_in.as_deref(), Some("Signed in on 2 of 3 computers"));
    assert!(!shown(cx, "market-signin-all") && shown(cx, "market-signin-done"));
}

#[gpui::test]
fn a_computer_from_before_says_it_cant_keep_sign_ins_yet(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open_fleet(cx, Layout::ThreeOneOld);
    open_integration(cx, "linear");
    let old = row(&words(&workspace, cx), "hetzner-key");
    assert_eq!((old.words.as_str(), old.line.as_deref(), old.actions.len()), ("Can’t keep sign-ins yet", Some("It can keep sign-ins once Kuvo updates."), 0));
    assert!(!shown(cx, "market-signin-hetzner-key"));
}

#[gpui::test]
fn a_refused_sign_in_says_reconnect_and_is_tried_again_with_the_computers_ticked(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Two);
    stand_in.marketplace_sign_in_done("linear", "here-key");
    stand_in.marketplace_sign_in_refused("linear", "mini-key");
    click(cx, "rail-marketplace");
    assert_eq!(row_missing(&workspace, cx, "linear").1.as_deref(), Some("Reconnect on Studio Mini"));
    assert!(shown(cx, "market-dot-linear-mini-key-refused"));
    click(cx, "market-missing-linear");
    let refused = row(&words(&workspace, cx), "mini-key");
    assert_eq!((refused.words.as_str(), refused.actions.as_slice()), ("Sign-in refused", ["Try Again".to_owned()].as_slice()));
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Reconnect on Studio Mini"), "the sheet says it as the row does");
    click(cx, "market-signin-all");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in-all"), vec![json!({ "action": "start", "computers": ["mini-key"] })]);
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://auth.example.com/linear/")));
}

/// One computer alone: its token is typed in its own row's form, as before.
#[gpui::test]
fn one_computers_token_is_typed_in_its_row(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::One);
    open_integration(cx, "github");
    click(cx, "market-signin-here-key");
    assert!(shown(cx, "market-signin-token-field"));
    click(cx, "market-signin-token-field");
    cx.simulate_input("ghp_fleet_token");
    click(cx, "market-signin-token-go");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/github/sign-in"), vec![json!({ "computer": "here-key", "token": "ghp_fleet_token" })]);
    assert_eq!(row(&words(&workspace, cx), "here-key").words, "Signed in");
    assert!(!shown(cx, "market-signin-token-field"));
}

#[gpui::test]
fn a_link_that_names_itself_is_added_under_that_name_with_a_sheet_of_its_computers(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://mcp.cloudflare.com/mcp");
    click(cx, "market-add-submit");
    // Added under the name the server gave, signing in on every computer asked for.
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!((added["title"].clone(), added["signInAll"].clone(), added["check"].clone()), (json!("Cloudflare"), json!(true), json!(false)));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/apps/cloudflare/sign-in").is_empty(), "no sign-in began on this computer alone");
    // Its sheet: the name once, its host, its icon, and what the computers are for.
    assert!(shown(cx, "market-app-sheet") && shown(cx, "market-signins-intro") && shown(cx, "market-app-name"));
    let said = words(&workspace, cx);
    assert_eq!((said.name.as_str(), said.line.as_str()), ("Cloudflare", "mcp.cloudflare.com"));
    assert_eq!(said.rows.len(), 3);
    assert!(shown(cx, "market-logo-cloudflare"), "its own icon");
    assert!(shown(cx, "market-rename"), "a name of yours can be changed");
    assert_eq!(said.sign_in_all.as_deref(), Some("Sign In on 3 Computers"));
}

/// An integration that uses an API key from the Vault: its sheet says the key goes to each
/// computer's Vault rather than talking about browser sign-ins, and a computer still receiving
/// it turns connected on its own when it has the integration and key.
#[gpui::test]
fn a_key_integrations_sheet_says_the_key_reaches_each_computer_and_a_late_computer_turns_connected(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Four);
    stand_in.marketplace_waiting_for_integration("stats-example-com", "mini-key", true);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    assert!(shown(cx, "market-key-use"));
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-key-needed"));
    cx.simulate_input("fake-secret");
    assert!(shown(cx, "market-key-name"));
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-app-sheet") && shown(cx, "market-signins-intro"));
    assert!(cx.opened_url().is_none(), "nothing opens in a browser for a key");
    let said = words(&workspace, cx);
    assert_eq!((said.name.as_str(), said.signed_in.as_deref()), ("stats.example.com", Some("Connected on 3 of 4 computers")));
    assert_eq!(row(&said, "mini-key").words, "Waiting for integration");
    assert_eq!(row(&said, "here-key").words, "Connected");
    assert!(said.rows.iter().all(|row| row.actions.is_empty()));
    assert!(said.sign_in_all.is_none());
    let intro = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_intro()).expect("the sheet's introduction");
    assert!(intro.to_lowercase().contains("vault") && intro.to_lowercase().contains("key"), "{intro}");
    let shown_text = sheet_text(&workspace, cx).to_lowercase();
    assert!(!shown_text.contains("sign") && !shown_text.contains("browser"), "{shown_text}");
    // The computer receives the integration and its key: the row turns connected without reopening.
    stand_in.marketplace_waiting_for_integration("stats-example-com", "mini-key", false);
    later(cx, 1100);
    let said = words(&workspace, cx);
    assert_eq!(said.signed_in.as_deref(), Some("Connected"));
    assert_eq!(row(&said, "mini-key").words, "Connected");
    assert!(said.rows.iter().all(|row| row.words == "Connected"), "{said:?}");
    let shown_text = sheet_text(&workspace, cx).to_lowercase();
    assert!(!shown_text.contains("sign") && !shown_text.contains("browser"), "{shown_text}");
}

/// A computer still waiting for its key is read again with backoff, not every second while the
/// sheet stays open.
#[gpui::test]
fn a_computer_stuck_waiting_for_the_key_is_not_asked_every_second(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Four);
    stand_in.marketplace_waiting_for_key("stats-example-com", "mini-key", true);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    assert!(shown(cx, "market-key-use"));
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-key-needed"));
    cx.simulate_input("fake-secret");
    assert!(shown(cx, "market-key-name"));
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-app-sheet") && shown(cx, "market-signins-intro"));
    let said = words(&workspace, cx);
    assert_eq!(row(&said, "mini-key").words, "Waiting for the key");
    let reads = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/marketplace/apps/stats-example-com").len();
    let opened = reads(&stand_in);
    assert_eq!(opened, 1, "one read when the sheet opens");
    later(cx, 1100);
    assert_eq!(reads(&stand_in), opened + 1, "reads again after one second");
    later(cx, 1100);
    assert_eq!(reads(&stand_in), opened + 1, "doesn't ask again the next second");
    later(cx, 900);
    assert_eq!(reads(&stand_in), opened + 2, "the next read waits two seconds");
    assert_eq!(row(&words(&workspace, cx), "mini-key").words, "Waiting for the key");
}

#[gpui::test]
fn a_name_of_your_own_is_changed_in_the_sheet_and_sent(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Two);
    open_integration(cx, "internal-deploy");
    click(cx, "market-rename");
    assert!(shown(cx, "market-rename-field"));
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Deploys");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/internal-deploy/rename"), vec![json!({ "name": "Deploys" })]);
    assert_eq!(words(&workspace, cx).name, "Deploys");
    assert!(!shown(cx, "market-rename-field") && shown(cx, "market-app-name"));
}

#[gpui::test]
fn remove_asks_where_in_the_boxs_scopes_and_sends_the_one_picked(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Two);
    open_integration(cx, "notion");
    click(cx, "market-remove-open");
    assert!(shown(cx, "market-confirm") && shown(cx, "market-remove-scope-here") && shown(cx, "market-remove-scope-all"));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/apps/notion/remove").is_empty(), "nothing is removed until it's answered");
    // The box's first choice is offered first: this computer only.
    click(cx, "market-confirm-go");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/notion/remove"), vec![json!({ "scope": "here" })]);
    assert!(shown(cx, "market-app-sheet"), "the others keep it");
    assert_eq!(row(&words(&workspace, cx), "here-key").words, "Not signed in");
    click(cx, "market-remove-open");
    click(cx, "market-remove-scope-all");
    click(cx, "market-confirm-go");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/notion/remove").last(), Some(&json!({ "scope": "all" })));
    assert!(!shown(cx, "market-app-sheet"));
    assert!(shown(cx, "market-button-notion") && !shown(cx, "market-status-notion"), "gone from every computer: to add again");
}

fn row_missing(workspace: &Entity<Workspace>, cx: &mut Cx, id: &str) -> (Vec<(String, String, String)>, Option<String>, Option<String>) {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).row_missing(id)).unwrap_or_else(|| panic!("{id}'s row"))
}

fn sheet_ticks(workspace: &Entity<Workspace>, cx: &mut Cx) -> Vec<(String, bool, bool)> {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_ticks())
}

fn walk_words(workspace: &Entity<Workspace>, cx: &mut Cx) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_walk_words())
}

/// What's missing is on the integration's own row (#5571): a dot per computer in the box's order
/// with its words on hover, and a button naming what's missing. No banner over the list, even as a
/// computer comes back.
#[gpui::test]
fn each_row_shows_a_dot_per_computer_and_names_whats_missing_without_a_banner(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Four);
    stand_in.marketplace_many_integrations(true);
    stand_in.marketplace_computer_away("lokum-key", true);
    click(cx, "rail-marketplace");
    let (dots, button, _) = row_missing(&workspace, cx, "mcp-cloudflare-com");
    let dots: Vec<(&str, &str)> = dots.iter().map(|(_, state, label)| (state.as_str(), label.as_str())).collect();
    assert_eq!(dots, [("signed-in", "This Mac · Signed in"), ("not-yet", "mini-local · Not signed in yet"), ("away", "lokum-tailscale · Away"), ("not-yet", "hetzner · Not signed in yet")]);
    assert_eq!(button.as_deref(), Some("Sign In on 2 More"));
    assert_eq!(row_missing(&workspace, cx, "notion").1.as_deref(), Some("Reconnect on hetzner"), "a refusal stands out");
    assert_eq!(row_missing(&workspace, cx, "mcp-zapier-com").1.as_deref(), Some("Sign In on mini-local"), "one missing: named (lokum is away)");
    // Signed in everywhere: a plain "Signed in", no dots and no button.
    let (_, button, _) = row_missing(&workspace, cx, "sentry");
    assert!(button.is_none(), "signed in wherever it can be");
    // The page says what integrations are, and no banner sits over the list.
    stand_in.marketplace_computer_away("lokum-key", false);
    workspace.update_in(cx, |workspace, _, cx| workspace.marketplace().update(cx, |view, cx| view.read_again(cx)));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).item_status("sentry")).as_deref(), Some("Signed in"));
    assert!(!shown(cx, "market-reminder-lokum-key"));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/reminders/later").is_empty());
    assert_eq!(row_missing(&workspace, cx, "mcp-cloudflare-com").1.as_deref(), Some("Sign In on 3 More"));
}

/// The row's button opens the integration's sheet (not a second one) with the missing computers
/// ticked; Sign In walks only those ticked, one at a time, with the box's step, what's next, each
/// row turning signed in where it is, and how it ended.
#[gpui::test]
fn the_rows_button_ticks_whats_missing_and_walks_only_the_computers_ticked(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Four);
    stand_in.marketplace_many_integrations(false);
    click(cx, "rail-marketplace");
    click(cx, "market-dots-mcp-cloudflare-com");
    assert!(shown(cx, "market-app-sheet"), "the dots open the same sheet as the button");
    click(cx, "market-sheet-close");
    click(cx, "market-missing-mcp-cloudflare-com");
    assert!(shown(cx, "market-app-sheet") && shown(cx, "market-pick-line"));
    assert_eq!(sheet_ticks(&workspace, cx), [("here-key".to_owned(), true, false), ("mini-key".to_owned(), true, true), ("lokum-key".to_owned(), true, true), ("hetzner-key".to_owned(), true, true)]);
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Sign In on 3 Computers"));
    // lokum-tailscale left for later: the button follows the ticks.
    click(cx, "market-pick-lokum-key");
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Sign In on 2 Computers"));
    click(cx, "market-signin-all");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/mcp-cloudflare-com/sign-in-all"), vec![json!({ "action": "start", "computers": ["mini-key", "hetzner-key"] })]);
    let (_, step, next, _) = walk_words(&workspace, cx);
    assert_eq!((step.as_deref(), next.as_deref()), (Some("Signing in for mini-local · 1 of 2"), Some("Next: hetzner")));
    assert!(shown(cx, "market-signin-open-again") && shown(cx, "market-signin-skip-mini-key") && shown(cx, "market-signin-all-stop"));
    stand_in.marketplace_sign_in_done("mcp-cloudflare-com", "mini-key");
    follow(cx);
    assert!(shown(cx, "market-signin-done-mini-key"), "signed in, in place");
    let (_, step, next, _) = walk_words(&workspace, cx);
    assert_eq!((step.as_deref(), next), (Some("Signing in for hetzner · 2 of 2"), None));
    stand_in.marketplace_sign_in_done("mcp-cloudflare-com", "hetzner-key");
    follow(cx);
    assert_eq!(walk_words(&workspace, cx).3.as_deref(), Some("All signed in"));
    assert!(shown(cx, "market-signin-finished"));
    assert_eq!(row(&words(&workspace, cx), "lokum-key").words, "Not signed in", "never asked");
}

/// A sign-in refused during the walk is what's left, in the box's words.
#[gpui::test]
fn a_walk_that_ends_with_a_refusal_says_whats_left(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Four);
    stand_in.marketplace_many_integrations(false);
    stand_in.marketplace_walk_script(kuvo::stand_in::marketplace::Script::Refuse("hetzner-key".into()));
    click(cx, "rail-marketplace");
    click(cx, "market-missing-mcp-cloudflare-com");
    click(cx, "market-signin-all");
    cx.run_until_parked();
    assert_eq!(walk_words(&workspace, cx).3.as_deref(), Some("1 left: refused on hetzner"));
}

/// Not Signed In beside Added lists only what's still to sign in somewhere, counted by the box.
#[gpui::test]
fn the_not_signed_in_chip_lists_only_whats_missing(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Four);
    stand_in.marketplace_many_integrations(true);
    click(cx, "rail-marketplace");
    assert!(shown(cx, "market-chip-not-signed-in"));
    click(cx, "market-chip-not-signed-in");
    assert!(stand_in.seen().iter().any(|seen| seen.method == "GET" && seen.path.contains("missing=true")));
    assert!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).missing_only()));
    let line = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).filtered_line_words()).expect("a filtered line");
    assert!(line.ends_with("not signed in everywhere"), "{line}");
    assert!(shown(cx, "market-item-notion") && !shown(cx, "market-item-sentry"));
    // Added and Not Signed In are one or the other.
    click(cx, "market-chip-added");
    assert!(!workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).missing_only()));
}

/// One computer: no dots; the row's button starts its sign-in at once.
#[gpui::test]
fn one_computer_has_no_dots_and_its_button_signs_in_there(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::One);
    click(cx, "rail-marketplace");
    let (dots, button, short) = row_missing(&workspace, cx, "linear");
    assert!(dots.is_empty() && short.is_none());
    assert_eq!(button.as_deref(), Some("Sign In"));
    click(cx, "market-missing-linear");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/linear/sign-in"), vec![json!({ "computer": "here-key" })]);
}

/// Past five computers the box's words take over from the dots.
#[gpui::test]
fn past_five_computers_the_row_says_its_count_in_words(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open_fleet(cx, Layout::Eight);
    click(cx, "rail-marketplace");
    let (dots, button, short) = row_missing(&workspace, cx, "linear");
    assert!(dots.is_empty());
    assert_eq!(short.as_deref(), Some("0 of 8 computers"));
    assert_eq!(button.as_deref(), Some("Sign In on 8 Computers"));
    assert!(shown(cx, "market-short-linear"));
}

/// A token works like a sign-in across computers (#5571): the row offers it as an OAuth row does,
/// the sheet ticks every computer still missing it, the token is pasted once in a masked field and
/// saved on each one ticked, and each row then says how it went in the box's words. The field is
/// emptied as it's sent. Nothing tells you to do something on another computer.
#[gpui::test]
fn a_token_pasted_once_is_saved_on_each_computer_ticked(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    click(cx, "rail-marketplace");
    assert_eq!(row_missing(&workspace, cx, "github").1.as_deref(), Some("Sign In on 3 Computers"));
    click(cx, "market-missing-github");
    assert!(shown(cx, "market-pick-line") && shown(cx, "market-token-field"));
    assert_eq!(sheet_ticks(&workspace, cx), [("here-key".to_owned(), true, true), ("mini-key".to_owned(), true, true), ("hetzner-key".to_owned(), true, true)]);
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Save on 3 Computers"));
    click(cx, "market-pick-here-key");
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Save on 2 Computers"));
    click(cx, "market-token-field");
    cx.simulate_input("ghp_fleet_token");
    click(cx, "market-token-save");
    // (Checked with the service first, then saved.)
    assert_eq!(
        bodies(&stand_in, "POST", "kuvo/marketplace/apps/github/save-token"),
        vec![json!({ "token": "ghp_fleet_token", "computers": ["mini-key", "hetzner-key"], "check": true }), json!({ "token": "ghp_fleet_token", "computers": ["mini-key", "hetzner-key"] })]
    );
    let said = words(&workspace, cx);
    assert_eq!((row(&said, "mini-key").words.as_str(), row(&said, "hetzner-key").words.as_str()), ("Signed in", "Signed in"));
    assert_eq!(row(&said, "here-key").words, "Not signed in", "not ticked, not sent");
    assert!(shown(cx, "market-signin-done-mini-key"), "each signed in, in place");
    let field = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_token_text(cx));
    assert_eq!(field.as_deref(), Some(""), "the token isn't kept here once sent");
    let page = format!("{said:?}");
    assert!(!page.contains("Kuvo there") && !page.contains("on that computer"), "{page}");
}

/// A computer that doesn't keep the token says why on its row. The token stays in the masked field
/// until every computer ticked has it, so Try Again sends that same token again, to that computer
/// alone; once all have it, the field is emptied.
#[gpui::test]
fn a_computer_that_doesnt_keep_the_token_says_why_and_try_again_resends_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    stand_in.marketplace_token_fails("hetzner-key", "hetzner didn’t answer.");
    click(cx, "rail-marketplace");
    click(cx, "market-missing-github");
    click(cx, "market-token-field");
    cx.simulate_input("ghp_fleet_token");
    click(cx, "market-token-save");
    assert!(shown(cx, "market-saved-failed-hetzner-key") && shown(cx, "market-saved-retry-hetzner-key"));
    assert_eq!(row(&words(&workspace, cx), "mini-key").words, "Signed in");
    let field = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_token_text(cx));
    assert_eq!(field(cx).as_deref(), Some("ghp_fleet_token"), "kept in the field while a computer is still missing it");
    assert_eq!(words(&workspace, cx).sign_in_all.as_deref(), Some("Save on hetzner"));
    // hetzner answers now: Try Again sends it the same token, and nothing else.
    stand_in.marketplace_token_kept("hetzner-key");
    click(cx, "market-saved-retry-hetzner-key");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/github/save-token");
    assert_eq!(sent.last(), Some(&json!({ "token": "ghp_fleet_token", "computers": ["hetzner-key"] })));
    assert_eq!(stand_in.marketplace_tokens_sent(), ["here-key", "mini-key", "hetzner-key", "hetzner-key"].map(|key| (key.to_owned(), "ghp_fleet_token".to_owned())));
    assert_eq!(row(&words(&workspace, cx), "hetzner-key").words, "Signed in");
    assert!(!shown(cx, "market-saved-retry-hetzner-key"));
    assert_eq!(field(cx).as_deref(), Some(""), "every computer has it: not kept, even in the field");
}

/// With the field emptied, or the sheet opened again, there's no token to send: the row that
/// wasn't saved asks for it again in the box's words, and Save sends nothing until it's pasted.
#[gpui::test]
fn with_the_token_gone_from_the_field_the_row_asks_for_it_again(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    stand_in.marketplace_token_fails("hetzner-key", "hetzner didn’t answer.");
    click(cx, "rail-marketplace");
    click(cx, "market-missing-github");
    click(cx, "market-token-field");
    cx.simulate_input("ghp_fleet_token");
    click(cx, "market-token-save");
    let saves = || bodies(&stand_in, "POST", "kuvo/marketplace/apps/github/save-token").len();
    assert_eq!(saves(), 2, "checked, then saved");
    click(cx, "market-token-field");
    cx.simulate_keystrokes("cmd-a backspace");
    assert!(shown(cx, "market-saved-failed-hetzner-key") && !shown(cx, "market-saved-retry-hetzner-key"));
    assert!(shown(cx, "market-saved-paste-again"));
    click(cx, "market-token-save");
    assert_eq!(saves(), 2, "nothing to send");
    // Pasted again: Try Again is back, and sends it.
    click(cx, "market-token-field");
    cx.simulate_input("ghp_fleet_token_2");
    assert!(shown(cx, "market-saved-retry-hetzner-key") && !shown(cx, "market-saved-paste-again"));
    // Closed and opened again: the field is empty, and Save waits for a paste.
    click(cx, "market-signin-done");
    click(cx, "market-missing-github");
    let field = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_token_text(cx));
    assert_eq!(field.as_deref(), Some(""));
    click(cx, "market-token-save");
    assert_eq!(saves(), 2, "nothing to send");
}

/// The service refuses the token, or can't be reached to check it: the box's words say so under
/// the field, it's saved on no computer, and it stays in the field to fix.
#[gpui::test]
fn a_token_the_service_refuses_or_that_cant_be_checked_is_saved_nowhere(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_fleet(cx, Layout::Three);
    click(cx, "rail-marketplace");
    click(cx, "market-missing-github");
    click(cx, "market-token-field");
    cx.simulate_input("ghp_wrong_token");
    let field = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_token_text(cx));
    for (status, why) in [(422, "GitHub refused this token."), (502, "Couldn’t reach GitHub to check the token. Try again.")] {
        stand_in.marketplace_token_check(Some((status, why)));
        click(cx, "market-token-save");
        assert!(shown(cx, "market-token-problem"), "{why}");
        assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_token_problem()), Some(why.to_owned()));
        assert!(stand_in.marketplace_tokens_sent().is_empty(), "saved on no computer");
        assert_eq!(field(cx).as_deref(), Some("ghp_wrong_token"), "kept in the field to fix");
        let said = words(&workspace, cx);
        assert_eq!((row(&said, "mini-key").words.as_str(), row(&said, "hetzner-key").words.as_str()), ("Not signed in", "Not signed in"));
    }
    // The service takes it: the words under the field go, and it's saved.
    stand_in.marketplace_token_check(None);
    click(cx, "market-token-save");
    assert!(!shown(cx, "market-token-problem"));
    assert_eq!(stand_in.marketplace_tokens_sent().len(), 3);
}

/// The sheet draws only what the box says; a box from before keeps the sheet it had.
#[gpui::test]
fn a_box_from_before_per_computer_sign_ins_keeps_its_connect_sheet(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open(cx, Sample::InUse);
    open_integration(cx, "linear");
    assert!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_words()).is_none());
    assert!(shown(cx, "market-app-connect") && !shown(cx, "market-signins"));
}

/// An integration that asks for no sign-in has no computers to show: on a box that keeps sign-ins
/// per computer, adding it still closes its sheet as it did.
#[gpui::test]
fn an_integration_that_asks_for_no_sign_in_closes_its_sheet_when_added(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open_fleet(cx, Layout::Two);
    click(cx, "rail-marketplace");
    click(cx, "market-button-huggingface");
    assert!(shown(cx, "market-app-sheet") && !shown(cx, "market-signins"));
    click(cx, "market-app-add");
    assert_eq!(stand_in.seen_at("POST", "kuvo/marketplace/apps/huggingface/add").len(), 1);
    assert!(!shown(cx, "market-app-sheet"));
}

/// While one computer's page is open, another sign-in waits: it would leave that attempt behind.
#[gpui::test]
fn while_a_page_is_open_another_sign_in_waits(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open_fleet(cx, Layout::Three);
    open_integration(cx, "notion");
    // (This computer signed in again, from its row's menu.)
    click(cx, "market-signin-more-here-key");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/notion/sign-in-again"), vec![json!({ "computer": "here-key" })]);
    assert!(shown(cx, "market-signin-cancel-here-key"));
    // (Sign In on the computers ticked is off; nothing more is sent.)
    click(cx, "market-signin-all");
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/apps/notion/sign-in-all").is_empty());
    click(cx, "market-signin-cancel-here-key");
    assert_eq!(stand_in.seen_at("POST", "kuvo/marketplace/apps/notion/cancel").len(), 1);
    assert!(!shown(cx, "market-signin-page"));
}

// Whether the box's list is confirmed with the main computer (#5737): what's added shows as added
// at once; nothing is offered to add from a list that isn't, and the page follows by itself.

/// Integrations' usual line, in the stand-in's sample.
const USUAL_LINE: &str = "Connect services once for all your computers.";

fn line(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).area_line())
}

fn sheet_status(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_status())
}

fn later(cx: &mut VisualTestContext, ms: u64) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

fn open_listed<'a>(cx: &'a mut TestAppContext, state: Option<&'static str>) -> (StandIn, Entity<Workspace>, &'a mut VisualTestContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_list_state(state);
    click(cx, "rail-marketplace");
    (stand_in, workspace, cx)
}

#[gpui::test]
fn a_confirmed_list_offers_to_add_what_isnt_added(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open_listed(cx, Some("confirmed"));
    assert!(shown(cx, "market-status-notion") && shown(cx, "market-button-atlassian"));
    assert!(!shown(cx, "market-stale-retry"));
    assert_eq!(line(&workspace, cx).as_deref(), Some(USUAL_LINE));
}

#[gpui::test]
fn a_list_being_checked_shows_whats_added_offers_nothing_to_add_and_follows_by_itself(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_listed(cx, Some("checking"));
    assert!(shown(cx, "market-status-notion"), "what's added shows as added");
    assert!(shown(cx, "market-item-atlassian") && !shown(cx, "market-button-atlassian"), "nothing offered to add");
    assert!(!shown(cx, "market-stale-retry"));
    assert_eq!(line(&workspace, cx).as_deref(), Some("Checking with Studio Mini for integrations added on your other computers…"));
    // Confirmed meanwhile: the page reads itself again, as the box said.
    stand_in.marketplace_list_state(Some("confirmed"));
    later(cx, 1100);
    assert!(shown(cx, "market-button-atlassian"));
    assert_eq!(line(&workspace, cx).as_deref(), Some(USUAL_LINE));
}

#[gpui::test]
fn a_main_that_doesnt_answer_is_said_with_try_again_and_adding_waits(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_listed(cx, Some("unanswered"));
    assert!(shown(cx, "market-status-notion") && !shown(cx, "market-button-atlassian"));
    assert!(shown(cx, "market-stale-retry"));
    assert_eq!(line(&workspace, cx).as_deref(), Some("Studio Mini isn’t answering, so integrations added on your other computers may be missing here. You can add one once it answers."));
    // Add Integration is off: pressing it opens nothing.
    click(cx, "market-add-integration");
    assert!(!shown(cx, "market-add-sheet"));
    // Try Again: the box answers now, and the line goes.
    stand_in.marketplace_list_state(Some("confirmed"));
    click(cx, "market-stale-retry");
    assert!(!shown(cx, "market-stale-retry") && shown(cx, "market-button-atlassian"));
}

#[gpui::test]
fn an_integrations_sheet_while_checking_says_so_and_adds_nothing_until_its_known(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_listed(cx, Some("checking"));
    click(cx, "market-item-atlassian");
    assert_eq!(sheet_status(&workspace, cx).as_deref(), Some("Checking with Studio Mini whether it’s added…"));
    click(cx, "market-app-add");
    assert!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/atlassian/add").is_empty(), "nothing added while checking");
    // Known meanwhile: the sheet reads itself again in place, and Connect works.
    stand_in.marketplace_list_state(Some("confirmed"));
    later(cx, 1100);
    assert_eq!(sheet_status(&workspace, cx), None);
    click(cx, "market-app-add");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/marketplace/apps/atlassian/add").len(), 1);
}

#[gpui::test]
fn an_older_box_that_doesnt_say_how_its_list_stands_is_drawn_as_before(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open_listed(cx, None);
    assert!(shown(cx, "market-status-notion") && shown(cx, "market-button-atlassian"));
    assert!(!shown(cx, "market-stale-retry"));
    assert_eq!(line(&workspace, cx).as_deref(), Some(USUAL_LINE));
}

#[gpui::test]
fn empty_bot_catalog_keeps_scratch_creation_and_browse(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-bots");
    click(cx, "new-bot");
    assert!(shown(cx, "new-create") && shown(cx, "new-name-field"));
    assert!(!shown(cx, "new-suggestions"));
    click(cx, "new-marketplace");
    assert_eq!(title(&workspace, cx), (Some("Bots".into()), Some("Marketplace".into())));
    assert!(shown(cx, "market-empty"));
    click(cx, "market-new-bot");
    assert!(shown(cx, "new-name-field"));
}

#[gpui::test]
fn refused_bot_catalog_replaces_the_previous_empty_answer(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-bots");
    click(cx, "new-bot");
    click(cx, "new-marketplace");
    assert!(shown(cx, "market-empty"));
    stand_in.catalog_readable(false);
    click(cx, "market-section-skills");
    click(cx, "market-section-agents");
    assert!(shown(cx, "market-stale") && !shown(cx, "market-empty"));
    click(cx, "rail-bots");
    click(cx, "new-bot");
    assert!(shown(cx, "new-catalog-failed") && !shown(cx, "new-suggestions"));
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    stand_in.catalog_readable(true);
    click(cx, "new-catalog-failed-retry");
    assert!(shown(cx, "new-suggestion-garden-log"));
}

#[gpui::test]
fn new_bot_waits_for_the_first_catalog_answer_and_can_retry(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-bots");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).page().unwrap().clone());
    let held = page.update(cx, |page, _| page.hold_offers());
    stand_in.catalog_readable(false);
    click(cx, "new-bot");
    assert!(shown(cx, "page-loading") && !shown(cx, "new-create"));
    drop(held);
    cx.run_until_parked();
    assert!(shown(cx, "new-failed") && !shown(cx, "new-create"));
    stand_in.catalog_readable(true);
    click(cx, "new-failed-retry");
    assert!(shown(cx, "new-create") && shown(cx, "new-marketplace") && !shown(cx, "new-suggestions"));
}

// Bots in Marketplace: an empty catalog, a search with no match, a catalog still being checked and
// one that couldn't be read each show as what they are, and a read never shows another's answer.

fn open_bots<'a>(cx: &'a mut TestAppContext, bots: Vec<serde_json::Value>, check: CatalogCheck) -> (StandIn, Entity<Workspace>, &'a mut VisualTestContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::Fresh);
    stand_in.catalog_bots(bots);
    stand_in.catalog_check(check);
    click(cx, "rail-marketplace");
    click(cx, "market-section-agents");
    (stand_in, workspace, cx)
}

/// The page's next read answers only once this is sent to, or let go.
fn hold_read(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> impl FnOnce(&mut VisualTestContext) + use<> {
    let market = workspace.read_with(cx, |workspace, _| workspace.marketplace().clone());
    let held = market.update(cx, |market, _| market.hold_read());
    move |cx: &mut VisualTestContext| {
        drop(held);
        cx.run_until_parked();
    }
}

/// Neither bots, nor a word that there are none, nor that they couldn't be read.
fn loading(cx: &mut VisualTestContext) -> bool {
    shown(cx, "market-line") && !shown(cx, "market-empty") && !shown(cx, "market-stale") && !shown(cx, "market-item-garden-log")
}

#[gpui::test]
fn bots_still_being_checked_are_loading_until_the_catalog_is_known_to_be_empty(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open_bots(cx, vec![], CatalogCheck::Checking);
    assert!(shown(cx, "market-new-bot") && shown(cx, "market-import-bots"));
    assert!(loading(cx));
    later(cx, 1100);
    assert!(loading(cx), "read again, and still being checked");
    stand_in.catalog_check(CatalogCheck::Current);
    later(cx, 1100);
    assert!(shown(cx, "market-empty"));
    // Opened again later, while it's checked again: not empty by what it said before.
    stand_in.catalog_check(CatalogCheck::Checking);
    click(cx, "market-section-skills");
    click(cx, "market-section-agents");
    assert!(loading(cx));
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    stand_in.catalog_check(CatalogCheck::Current);
    later(cx, 1100);
    assert!(shown(cx, "market-item-garden-log") && !shown(cx, "market-empty"));
}

#[gpui::test]
fn integrations_still_being_read_leave_bots_as_they_are(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_bots(cx, vec![], CatalogCheck::Current);
    assert!(shown(cx, "market-empty"));
    for state in ["checking", "unanswered"] {
        stand_in.marketplace_list_state(Some(state));
        click(cx, "market-section-skills");
        click(cx, "market-section-agents");
        assert!(shown(cx, "market-empty") && !shown(cx, "market-stale"), "{state}: the catalog itself is known");
        let reads = stand_in.seen_at("GET", "kuvo/marketplace").len();
        let release = hold_read(&workspace, cx);
        later(cx, 5100);
        assert_eq!(stand_in.seen_at("GET", "kuvo/marketplace").len(), reads + 1, "{state}: read again by itself");
        assert!(shown(cx, "market-empty"), "{state}: and not loading meanwhile");
        release(cx);
        assert!(shown(cx, "market-empty") && !shown(cx, "market-stale"));
    }
    // The same read again finds the catalog being checked: what it said before isn't known now.
    stand_in.catalog_check(CatalogCheck::Checking);
    later(cx, 5100);
    assert!(loading(cx));
}

#[gpui::test]
fn a_bot_catalog_that_couldnt_be_checked_says_so_and_try_again_checks_it(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open_bots(cx, vec![], CatalogCheck::Failed);
    assert!(shown(cx, "market-new-bot") && shown(cx, "market-import-bots"));
    assert!(shown(cx, "market-stale") && !shown(cx, "market-empty") && !shown(cx, "market-chips"), "not empty, and no count of none");
    click(cx, "market-section-apps");
    assert!(!shown(cx, "market-stale") && shown(cx, "market-chips"), "Integrations are read as ever");
    click(cx, "market-section-agents");
    assert!(shown(cx, "market-stale"));
    click(cx, "market-stale-retry");
    assert_eq!(stand_in.seen_at("POST", "kuvo/marketplace/refresh").len(), 1);
    assert!(shown(cx, "market-empty") && !shown(cx, "market-stale"));
    // Bots it has from before stay listed.
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    stand_in.catalog_check(CatalogCheck::Failed);
    click(cx, "market-section-skills");
    click(cx, "market-section-agents");
    assert!(shown(cx, "market-item-garden-log") && !shown(cx, "market-stale"));
}

fn search_stays_through_reads(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_bots(cx, vec![StandIn::catalog_bot()], CatalogCheck::Current);
    assert!(shown(cx, "market-item-garden-log"));
    click(cx, "market-search");
    cx.simulate_input("zebra");
    assert!(loading(cx) && shown(cx, "market-search"), "what matched nothing typed isn't shown for it");
    let release = hold_read(&workspace, cx);
    later(cx, 300);
    assert!(loading(cx) && shown(cx, "market-search"));
    // Still typing, with no click: the field kept the keys while the page was read.
    cx.simulate_input("s");
    release(cx);
    later(cx, 300);
    assert!(last_read(&stand_in).contains("q=zebras"), "{}", last_read(&stand_in));
    assert!(shown(cx, "market-empty") && !shown(cx, "market-stale"));
    // A read that fails keeps it too.
    stand_in.catalog_readable(false);
    cx.simulate_input("x");
    later(cx, 300);
    assert!(shown(cx, "market-stale") && !shown(cx, "market-empty") && shown(cx, "market-search"));
    stand_in.catalog_readable(true);
    click(cx, "market-stale-retry");
    assert!(shown(cx, "market-empty") && last_read(&stand_in).contains("q=zebrasx"));
}

#[gpui::test]
fn the_bot_search_keeps_its_words_and_the_keys_while_bots_are_read(cx: &mut TestAppContext) {
    search_stays_through_reads(cx);
}

#[gpui::test]
fn a_late_answer_to_an_earlier_search_never_shows_for_the_one_typed_after(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open_bots(cx, vec![StandIn::catalog_bot()], CatalogCheck::Current);
    click(cx, "market-search");
    let release = hold_read(&workspace, cx);
    cx.simulate_input("garden");
    later(cx, 300);
    assert!(loading(cx), "its answer is on its way");
    cx.simulate_input("x");
    release(cx);
    assert!(loading(cx), "the bot \"garden\" found isn't shown for \"gardenx\"");
    later(cx, 300);
    assert!(shown(cx, "market-empty") && !shown(cx, "market-item-garden-log"));
    assert!(shown(cx, "market-new-bot") && shown(cx, "market-import-bots"));
}

/// A bot with a look of its own, and one without, as Marketplace draws their rows.
fn faces(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> [Option<Look>; 2] {
    workspace.read_with(cx, |workspace, cx| {
        let market = workspace.marketplace().read(cx);
        ["garden-log", "trail-log"].map(|bot| market.bot_look(bot))
    })
}

fn faces_last_through_reads(cx: &mut TestAppContext, row: Look) {
    let (stand_in, workspace, cx) = open_bots(cx, vec![], CatalogCheck::Current);
    let mut plain = StandIn::catalog_bot();
    plain["id"] = json!("trail-log");
    plain["title"] = json!("Trail Log");
    plain.as_object_mut().unwrap().remove("look");
    stand_in.catalog_bots(vec![StandIn::catalog_bot(), plain]);
    let known = [Some(row), Some(Look { color: "pink".into(), shape: "pebble".into(), face: "calm".into() })];

    // Loading, then known: no face before the bots, and the right ones with them.
    click(cx, "market-section-skills");
    let release = hold_read(&workspace, cx);
    click(cx, "market-section-agents");
    assert!(loading(cx));
    assert_eq!(faces(&workspace, cx), [None, None]);
    release(cx);
    assert_eq!(faces(&workspace, cx), known);

    // Searched for (both say "garden").
    click(cx, "market-search");
    cx.simulate_input("garden");
    assert!(loading(cx));
    later(cx, 300);
    assert!(last_read(&stand_in).contains("q=garden"));
    assert_eq!(faces(&workspace, cx), known);

    // Read again by itself, for the integrations: the same while it's read, and after.
    stand_in.marketplace_list_state(Some("checking"));
    click(cx, "market-section-skills");
    click(cx, "market-section-agents");
    let release = hold_read(&workspace, cx);
    later(cx, 1100);
    assert_eq!(faces(&workspace, cx), known);
    release(cx);
    assert_eq!(faces(&workspace, cx), known);

    // Its sheet has its own look, from its details, which an older box says too.
    let own = Look { color: "mint".into(), shape: "squircle".into(), face: "happy".into() };
    assert_eq!(market_looks(&workspace, cx, "garden-log"), (known[0].clone().unwrap(), own.clone()));
    later(cx, 1100);
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_bot_look()), Some(own));
}

#[gpui::test]
fn a_bots_own_face_lasts_through_loading_search_and_reading_again(cx: &mut TestAppContext) {
    faces_last_through_reads(cx, Look { color: "mint".into(), shape: "squircle".into(), face: "happy".into() });
}

#[gpui::test]
fn bot_search_only_appears_for_a_nonempty_catalog(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open_bots(cx, vec![], CatalogCheck::Current);
    assert!(shown(cx, "market-empty") && !shown(cx, "market-search"));
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    click(cx, "market-section-skills");
    assert!(shown(cx, "market-search"));
    let hint = |cx: &mut VisualTestContext| workspace.read_with(cx, |ws, cx| ws.marketplace().read(cx).search_placeholder(cx).to_owned());
    let skills_hint = hint(cx);
    click(cx, "market-section-agents");
    assert!(shown(cx, "market-search"));
    assert_ne!(hint(cx), skills_hint);
    click(cx, "market-search");
    cx.simulate_input("zebra");
    later(cx, 300);
    assert!(shown(cx, "market-empty") && shown(cx, "market-search"));
}

#[gpui::test]
fn import_close_returns_to_the_same_place_in_marketplace_bots(cx: &mut TestAppContext) {
    let bots = (0..16).map(|i| {
        let mut bot = StandIn::catalog_bot();
        bot["id"] = json!(format!("garden-{i}"));
        bot
    }).collect();
    let (_, workspace, cx) = open_bots(cx, bots, CatalogCheck::Current);
    cx.simulate_resize(size(px(1280.), px(480.)));
    cx.run_until_parked();
    let before = bounds(cx, "market-import-bots").unwrap();
    cx.simulate_event(gpui::ScrollEvent { position: before.center(), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-50.))), ..Default::default() });
    cx.run_until_parked();
    let scrolled = bounds(cx, "market-import-bots").unwrap();
    assert!(scrolled.top() < before.top());
    click(cx, "market-import-bots");
    let release = hold_read(&workspace, cx);
    click(cx, "import-close");
    assert!(shown(cx, "market-import-bots"));
    release(cx);
    assert_eq!(bounds(cx, "market-import-bots").unwrap(), scrolled);
    assert!(!workspace.read_with(cx, |workspace, _| workspace.can_go_forward()));

    // New Bot returns through the same history and catalog refresh.
    click(cx, "market-new-bot");
    let release = hold_read(&workspace, cx);
    click(cx, "new-cancel");
    release(cx);
    assert_eq!(bounds(cx, "market-import-bots").unwrap(), scrolled);
}

#[gpui::test]
fn marketplace_bots_opens_import_even_while_the_catalog_is_loading(cx: &mut TestAppContext) {
    let (_, _, cx) = open_bots(cx, vec![], CatalogCheck::Checking);
    click(cx, "market-import-bots");
    assert!(shown(cx, "bot-import"));
}

#[gpui::test]
fn integration_key_focus_and_paste(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    assert!(shown(cx, "market-key-use"));
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-key-needed"));
    cx.simulate_input("fake-secret");
    assert!(shown(cx, "market-key-name"));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert!(sent.iter().filter(|b| b["check"] == true).all(|b| b["apiKey"].is_null()));
    let last = sent.last().unwrap();
    assert_eq!(last["apiKey"]["value"], "fake-secret");
    assert_eq!(last["title"], "stats.example.com");
    assert_eq!(last["input"], "https://stats.example.com/api/mcp");
}

#[gpui::test]
fn integration_key_reference(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-key-use");
    assert!(shown(cx, "market-key-clear"));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let key = &sent.last().unwrap()["apiKey"];
    assert_eq!(key["item"], "v_stats");
    assert!(key["value"].is_null());
}

#[gpui::test]
fn integration_key_is_discarded_when_destination_changes(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-api-key");
    cx.simulate_input("fake-secret");
    click(cx, "market-add-input");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("https://other.example.com/api/mcp");
    assert!(!shown(cx, "market-key-name") && !shown(cx, "market-key-use"));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    assert!(sent.iter().all(|body| body["apiKey"].is_null()));
}

#[gpui::test]
fn integration_key_readable_in_commands_needs_a_fresh_paste(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://shared.example.com/mcp");
    click(cx, "market-key-use");
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-key-fresh"));
    click(cx, "market-key-fresh");
    cx.simulate_input("fixture-new-secret");
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let adds: Vec<_> = sent.iter().filter(|body| body["check"] == false).collect();
    assert_eq!(adds.len(), 1);
    assert!(adds[0]["apiKey"]["item"].is_null());
    assert_eq!(adds[0]["apiKey"]["value"], "fixture-new-secret");
}

/// The Add Integration form for a link that takes an API key: four fields, no header settings,
/// Code Mode still under Advanced, and the key goes with the default header.
#[gpui::test]
fn a_keyed_link_has_four_fields_and_no_header_settings(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-api-key");
    cx.simulate_input("fake-secret");
    assert!(shown(cx, "market-add-input") && shown(cx, "market-add-name"));
    assert!(shown(cx, "market-api-key") && shown(cx, "market-key-name"));
    assert!(!shown(cx, "market-key-header") && !shown(cx, "market-bearer"));
    click(cx, "market-add-advanced");
    assert!(shown(cx, "market-add-codemode"), "Code Mode stays under Advanced");
    assert!(!shown(cx, "market-add-pair-add"), "no Header settings on the keyed form");
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!(added["apiKey"]["value"], "fake-secret");
    assert_eq!(added["apiKey"]["name"], "stats.example.com");
    assert!(added["apiKey"].get("header").is_none() && added["apiKey"].get("bearer").is_none());
    assert!(shown(cx, "market-item-stats-example-com"));
}

/// The installation and key saved, but turning it on here failed: the sheet closes as added,
/// the key is cleared, and the failure is said beside the new integration.
#[gpui::test]
fn an_enable_failure_after_saving_a_key_clears_the_key_and_says_why(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_enable_fails(true);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-api-key");
    cx.simulate_input("fake-secret");
    click(cx, "market-add-submit");
    assert!(!shown(cx, "market-add-sheet"), "the integration was added");
    assert!(shown(cx, "market-problem") && shown(cx, "market-item-stats-example-com"));
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let adds: Vec<_> = sent.iter().filter(|body| body["check"] == false).collect();
    assert_eq!(adds.len(), 1, "the save wasn't repeated");
}

/// Both usual headers refused: the form asks for Header name and another header, adds nothing
/// until a header works, then sends that header and the extra fixed header.
#[gpui::test]
fn a_refused_key_shows_header_name_and_saves_nothing_until_a_header_works(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_key_refused(true);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-api-key");
    cx.simulate_input("fake-secret");
    click(cx, "market-add-submit");
    assert!(shown(cx, "market-add-sheet"));
    assert!(shown(cx, "market-key-header-needed") && shown(cx, "market-key-refused"));
    assert!(shown(cx, "market-key-header") && shown(cx, "market-key-add-header"));
    assert!(!shown(cx, "market-item-stats-example-com"), "nothing added while the key is refused");
    click(cx, "market-key-add-header");
    click(cx, "market-add-pair-key-0");
    cx.simulate_input("X-Tenant");
    click(cx, "market-add-pair-value-0");
    cx.simulate_input("acme");
    click(cx, "market-key-header");
    cx.simulate_input("X-Custom-Key");
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let added = sent.last().expect("added");
    assert_eq!(added["apiKey"]["value"], "fake-secret");
    assert_eq!(added["apiKey"]["header"], "X-Custom-Key");
    assert_eq!(added["apiKey"]["bearer"], false);
    assert_eq!(added["headers"], json!({ "X-Tenant": "acme" }));
    assert_eq!(added["check"], false);
    assert!(!shown(cx, "market-add-sheet") && shown(cx, "market-item-stats-example-com"));
}

// MARK: Importing skills from the other agents on this Mac.

#[gpui::test]
fn importing_skills_reads_nothing_until_opened_lists_agents_reviews_clashes_and_copies_picked(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    // Nothing is read or listed until Import opens.
    assert!(stand_in.seen_at("GET", "kuvo/marketplace/skill-import").is_empty());
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/skill-import").is_empty());
    assert!(shown(cx, "market-import"));
    click(cx, "market-import");
    assert_eq!(stand_in.seen_at("GET", "kuvo/marketplace/skill-import").len(), 1);
    assert!(shown(cx, "import-skills") && shown(cx, "import-step-pick"));
    for agent in ["claude", "codex", "cursor", "grok", "antigravity", "opencode"] {
        assert!(shown(cx, &format!("source-{agent}")), "{agent} is listed");
    }
    // Nothing is picked yet; Claude's skills show, including the one whose name is taken.
    assert!(shown(cx, "pick-claude-accessibility-audit") && shown(cx, "pick-claude-frontend-design"));
    assert!(!shown(cx, "pick-codex-playwright"));
    click(cx, "pick-claude-accessibility-audit");
    click(cx, "pick-claude-frontend-design");
    // Switching agents keeps the picks, and Codex's own skills show.
    click(cx, "source-codex");
    assert!(shown(cx, "import-step-pick") && shown(cx, "pick-codex-playwright") && shown(cx, "pick-codex-release"));
    click(cx, "pick-codex-playwright");
    click(cx, "pick-codex-release");
    // Clashes are reviewed together: keep both for one, skip the other.
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/skill-import").is_empty());
    click(cx, "import-next");
    assert!(shown(cx, "import-step-review"));
    assert!(shown(cx, "import-conflict-0") && shown(cx, "import-conflict-1"));
    assert!(shown(cx, "resolve-claude-frontend-design-keep") && shown(cx, "resolve-codex-release-skip"));
    click(cx, "resolve-claude-frontend-design-keep");
    click(cx, "resolve-codex-release-skip");
    click(cx, "import-next");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/skill-import");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0], json!({ "picks": [
        { "agent": "claude", "skill": "accessibility-audit" },
        { "agent": "claude", "skill": "frontend-design", "choice": "keepBoth" },
        { "agent": "codex", "skill": "playwright" },
        { "agent": "codex", "skill": "release", "choice": "skip" },
    ] }));
    // The receipt names the copies made and the one skipped; no overwrites.
    assert!(shown(cx, "import-step-receipt"));
    for copied in 0..3 {
        assert!(shown(cx, &format!("import-copied-{copied}")), "copied {copied}");
    }
    assert!(!shown(cx, "import-copied-3"));
    assert!(shown(cx, "import-skipped-0") && !shown(cx, "import-skipped-1"));
    // Done closes it and the new copies are in the Skills list.
    click(cx, "import-dismiss");
    assert!(!shown(cx, "import-skills"));
    assert!(shown(cx, "market-item-accessibility-audit") && shown(cx, "market-item-frontend-design-claude") && shown(cx, "market-item-playwright"));
}

#[gpui::test]
fn importing_skills_shows_empty_and_failed_states_and_can_try_again(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    // Empty: no skills found in installed agents' folders.
    stand_in.marketplace_import_empty(true);
    click(cx, "market-import");
    assert!(shown(cx, "import-step-empty") && shown(cx, "no-skills"));
    click(cx, "import-dismiss");
    assert!(!shown(cx, "import-skills"));
    // Failed: the folder couldn't be read; Try Again reads again.
    stand_in.marketplace_import_empty(false);
    stand_in.marketplace_import_fails(true);
    click(cx, "market-import");
    assert!(shown(cx, "import-step-failed") && shown(cx, "import-failed"));
    let before = stand_in.seen_at("GET", "kuvo/marketplace/skill-import").len();
    stand_in.marketplace_import_fails(false);
    click(cx, "import-failed-retry");
    assert!(shown(cx, "import-step-pick"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/marketplace/skill-import").len(), before + 1);
    // Cancelling copies nothing.
    click(cx, "pick-claude-accessibility-audit");
    click(cx, "import-dismiss");
    assert!(!shown(cx, "import-skills"));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/skill-import").is_empty());
}

#[gpui::test]
fn importing_skills_shows_a_partial_failure_with_copies_and_refreshes(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    stand_in.marketplace_import_fail_on(Some("playwright"));
    click(cx, "market-import");
    click(cx, "pick-claude-accessibility-audit");
    click(cx, "source-codex");
    click(cx, "pick-codex-playwright");
    click(cx, "source-cursor");
    click(cx, "pick-cursor-component-tests");
    click(cx, "import-next");
    // The copy already made is shown beside the failure, and the pick after it was not tried.
    assert!(shown(cx, "import-step-receipt"));
    assert!(shown(cx, "import-copied-0") && !shown(cx, "import-copied-1"));
    assert!(shown(cx, "import-not-copied-0") && shown(cx, "import-partial-failure-0"));
    assert!(shown(cx, "import-not-tried-0"));
    click(cx, "import-dismiss");
    assert!(!shown(cx, "import-skills"));
    // The list refreshed: what was copied is in Kuvo, what failed is not.
    assert!(shown(cx, "market-item-accessibility-audit") && !shown(cx, "market-item-playwright"));
}

#[gpui::test]
fn importing_skills_lists_a_cannot_import_row_with_its_reason_and_keeps_it_unpickable(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-import");
    click(cx, "source-cursor");
    assert!(shown(cx, "pick-cursor-linked-notes"));
    assert!(shown(cx, "pick-cursor-linked-notes-disabled"));
    assert!(shown(cx, "import-reason-cursor-linked-notes"));
    click(cx, "pick-cursor-linked-notes");
    click(cx, "import-next");
    assert!(shown(cx, "import-step-pick"), "the row cannot be picked");
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/skill-import").is_empty());
    click(cx, "pick-cursor-component-tests");
    click(cx, "import-next");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/skill-import");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["picks"], json!([{ "agent": "cursor", "skill": "component-tests" }]));
}

fn refused_with_extra(cx: &mut TestAppContext) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_key_refused(true);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-api-key");
    cx.simulate_input("fixture");
    click(cx, "market-add-submit");
    click(cx, "market-key-add-header");
    click(cx, "market-add-pair-key-0");
    cx.simulate_input("X-Tenant");
    click(cx, "market-add-pair-value-0");
    cx.simulate_input("fixture");
    (stand_in, workspace, cx)
}

#[gpui::test]
fn integration_key_headers_never_follow_a_link_change(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = refused_with_extra(cx);
    click(cx, "market-add-input");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("https://other.example.com/api/mcp");
    assert!(!shown(cx, "market-key-header-needed"));
    click(cx, "market-add-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/apps/custom");
    let next = sent.iter().filter(|body| body["input"] == "https://other.example.com/api/mcp").collect::<Vec<_>>();
    assert!(next.iter().any(|body| body["check"] == false));
    assert!(next.iter().all(|body| body["apiKey"].is_null() && body["headers"]["X-Tenant"].is_null()));
}

#[gpui::test]
fn integration_key_clearing_the_key_drops_the_header_prompt(cx: &mut TestAppContext) {
    let (_, _, cx) = refused_with_extra(cx);
    click(cx, "market-api-key");
    cx.simulate_keystrokes("cmd-a backspace");
    assert!(!shown(cx, "market-key-header-needed") && !shown(cx, "market-key-name"));
}

#[gpui::test]
fn integration_key_draft_ends_on_cancel_escape_and_leaving_marketplace(cx: &mut TestAppContext) {
    let (_, workspace, cx) = refused_with_extra(cx);
    click(cx, "market-sheet-cancel");
    for leave in [false, true] {
        click(cx, "market-add-integration");
        assert!(!shown(cx, "market-key-header-needed"));
        click(cx, "market-add-input");
        cx.simulate_input("https://stats.example.com/api/mcp");
        assert!(!shown(cx, "market-key-name"));
        click(cx, "market-api-key");
        cx.simulate_input("fixture");
        click(cx, "market-add-submit");
        assert!(shown(cx, "market-key-header-needed"));
        if leave {
            workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Sessions, window, cx));
        } else {
            cx.simulate_keystrokes("escape");
        }
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).add_sheet_words().is_none()), "leave = {leave}");
    }
}

#[gpui::test]
fn integration_key_refusal_cannot_reopen_headers_in_a_new_sheet(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.marketplace_key_refused(true);
    click(cx, "rail-marketplace");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    click(cx, "market-api-key");
    cx.simulate_input("fixture");
    let release = hold_read(&workspace, cx);
    click(cx, "market-add-submit");
    assert!(!shown(cx, "market-key-header-needed"));
    click(cx, "market-sheet-cancel");
    click(cx, "market-add-integration");
    click(cx, "market-add-input");
    cx.simulate_input("https://stats.example.com/api/mcp");
    release(cx);
    assert!(shown(cx, "market-add-sheet") && !shown(cx, "market-key-header-needed"));
}
