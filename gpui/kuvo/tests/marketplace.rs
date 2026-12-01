//! The Marketplace as someone uses it, against the stand-in box (nothing real is reached; it
//! serves the catalog the box ships, logos and all): opened from the rail, an app's own logo, an
//! app connected with its token, an agent added as a bot with its routines off, a skill from a
//! GitHub link previewed and then installed; and where it took over, Settings and New Bot. Clicks
//! and keys go through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::marketplace::Sample;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::settings::SettingsView;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, sample: Sample) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.marketplace_sample(sample);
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
fn apps_show_each_apps_own_logo_as_the_box_serves_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    assert_eq!(title(&workspace, cx), (Some("Apps".into()), Some("Marketplace".into())));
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
    click(cx, "rail-marketplace");
    click(cx, "market-section-agents");
    click(cx, "market-button-coding-reviewer");
    assert!(shown(cx, "market-agent-sheet"));
    // Where it runs, the account and model, and its routine, off.
    assert!(shown(cx, "market-computer") && shown(cx, "market-model") && shown(cx, "market-routine-weekly"));
    click(cx, "market-add-agent");
    let sent = bodies(&stand_in, "POST", "kuvo/marketplace/agents/coding-reviewer/add");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["routines"], json!([]), "no routine turned on");
    assert_eq!(sent[0]["computer"], json!("here-key"));
    assert_eq!(sent[0]["name"], json!("Coding Reviewer"));
    assert!(sent[0]["model"]["id"].is_string());
    // The bot is made, and its conversation opens, as New Bot's does.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    let bot = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned())).expect("its conversation");
    assert!(shown(cx, &format!("bot-{bot}")), "listed in Bots");
    assert_eq!(title(&workspace, cx).0.as_deref(), Some("Coding Reviewer"));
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
fn new_bot_points_to_the_marketplaces_agents(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open(cx, Sample::Fresh);
    click(cx, "rail-bots");
    click(cx, "new-bot");
    assert!(shown(cx, "new-marketplace"));
    click(cx, "new-marketplace-open");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
    assert_eq!(title(&workspace, cx), (Some("Agents".into()), Some("Marketplace".into())));
    assert!(shown(cx, "market-item-coding-reviewer"));
}

#[gpui::test]
fn the_picked_category_shows_its_whole_edge_and_shadow(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, Sample::InUse);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    let list = bounds(cx, "market-categories").expect("the categories");
    let all = bounds(cx, "market-category-all").expect("All, picked");
    // Its edge rings it by a point, and its shadow falls a few below: all inside the list that
    // scrolls (and cuts what's past it).
    assert!(all.left() - px(1.) >= list.left() && all.right() + px(1.) <= list.right(), "sides cut: {all:?} in {list:?}");
    assert!(all.top() - px(1.) >= list.top(), "top cut: {all:?} in {list:?}");
    // The rows still line up with the Skills row above.
    let skills = bounds(cx, "market-section-skills").unwrap();
    assert_eq!((all.left(), all.right()), (skills.left(), skills.right()));
}

// MARK: Your Servers (Apps): the window's computer's own servers, as its box describes them
// (`kuvo/settings/mcp`), drawn as Settings draws a section.

/// Marketplace › Apps › Your Servers, and the view its servers are drawn in.
fn servers(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    click(cx, "rail-marketplace");
    click(cx, "market-servers");
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).servers().cloned()).expect("Your Servers")
}

/// The form open over the page, read for what it shows.
fn form_words(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    view.read_with(cx, |view, cx| view.form().and_then(|form| form.read(cx).checked().cloned()).map(|checked| checked.fields.into_iter().map(|each| (each.id, each.words)).collect()).unwrap_or_default())
}

#[gpui::test]
fn a_flow_sections_things_show_how_each_stands_in_the_boxs_words(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    let view = servers(&workspace, cx);
    assert_eq!(title(&workspace, cx), (Some("Apps".into()), Some("Marketplace".into())));
    for (row, badge) in [("row-server-files", true), ("row-server-linear", true), ("row-server-postgres", true), ("row-server-sentry", true)] {
        assert!(shown(cx, row) && shown(cx, &format!("{row}-badge")) == badge, "{row}");
    }
    // Its error, set apart under it; what it offers now as a button, what asks first in its menu.
    assert!(shown(cx, "row-server-postgres-notice"));
    assert!(shown(cx, "row-server-postgres-try-again") && shown(cx, "row-server-postgres-menu") && shown(cx, "row-server-postgres-switch"));
    assert!(shown(cx, "row-server-linear-sign-in"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-server-files")).as_deref(), Some("npx -y @modelcontextprotocol/server-filesystem ~/Documents"));
    // Turned off from its switch, from the row's revision.
    click(cx, "row-server-files-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/mcp");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("server-files"), json!(false)));
    // Removed, asked first in the box's words.
    click(cx, "row-server-sentry-menu");
    click(cx, "menu-item-Remove…");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Remove sentry?".into(), "The agent loses its tools.".into(), "Remove".into())));
    click(cx, "confirm-go");
    assert!(!shown(cx, "row-server-sentry"));
}

#[gpui::test]
fn add_servers_form_says_the_boxs_words_as_its_typed_and_adds_one(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    let view = servers(&workspace, cx);
    click(cx, "row-servers-add-add-server");
    assert!(shown(cx, "settings-form"));
    // As it opens: nothing to send yet, and only the fields for a command.
    assert!(!view.read_with(cx, |view, cx| view.form().unwrap().read(cx).is_ready()));
    assert!(shown(cx, "settings-form-command") && !shown(cx, "settings-form-url"));
    click(cx, "settings-form-name-field");
    cx.simulate_input("my files");
    assert!(form_words(&view, cx).contains(&("name".into(), "It'll be called my-files.".into())));
    click(cx, "settings-form-command-field");
    cx.simulate_input("npx -y @scope/files ~/Docs");
    assert!(form_words(&view, cx).contains(&("command".into(), "npx is on this Mac.".into())));
    // On the web shows its URL instead; a word alone isn't an address.
    click(cx, "settings-form-runs-remote");
    assert!(shown(cx, "settings-form-url") && !shown(cx, "settings-form-command"));
    click(cx, "settings-form-url-field");
    cx.simulate_input("nonsense");
    assert!(form_words(&view, cx).contains(&("url".into(), "That isn’t a web address. Give one like https://example.com/mcp.".into())));
    click(cx, "settings-form-submit");
    assert!(stand_in.seen_at("POST", "kuvo/settings/mcp/servers/add").is_empty(), "not ready: nothing sent");
    // Back to a command: what was typed there is still there, and it goes.
    click(cx, "settings-form-runs-local");
    click(cx, "settings-form-environment-add");
    cx.simulate_input("TOKEN");
    click(cx, "settings-form-environment-value-0");
    cx.simulate_input("{env:TOKEN}");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/settings/mcp/servers/add");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["values"]["name"], json!("my files"));
    assert_eq!(sent[0]["values"]["command"], json!("npx -y @scope/files ~/Docs"));
    assert_eq!(sent[0]["values"]["environment"], json!([{ "key": "TOKEN", "value": "{env:TOKEN}" }]));
    assert!(sent[0]["was"].as_str().is_some_and(|was| !was.is_empty()));
    assert!(!shown(cx, "settings-form"), "done: the sheet closes");
    assert!(shown(cx, "row-server-my-files"));
}

/// A sheet over the window as it's drawn now: its dimming the whole window (title bar, rail,
/// sidebar and the page's heading among it), its card in the middle.
fn covers_the_window(cx: &mut VisualTestContext, backdrop: &str, card: &str) {
    let window = cx.update(|window, _| Bounds { origin: gpui::Point::default(), size: window.viewport_size() });
    assert_eq!(bounds(cx, backdrop), Some(window), "{backdrop} dims the whole {:?} window", window.size);
    let card = bounds(cx, card).unwrap_or_else(|| panic!("{card} is open"));
    let (x, y) = (card.center().x - window.center().x, card.center().y - window.center().y);
    // (Its motion in moves it 4 px at most, down.)
    assert!(x.abs() < px(0.5) && y.abs() <= px(4.), "{card} is centred in the {:?} window: off by {x:?}, {y:?}", window.size);
}

/// The user's: Add Server opened in a small window, then the window made large (and small again).
#[gpui::test]
fn add_server_covers_the_window_and_stays_centred_as_the_window_grows_and_shrinks(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    cx.simulate_resize(size(px(900.), px(720.)));
    cx.run_until_parked();
    servers(&workspace, cx);
    click(cx, "row-servers-add-add-server");
    covers_the_window(cx, "settings-sheet", "settings-form");
    for (width, height) in [(1600., 1100.), (1000., 760.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        covers_the_window(cx, "settings-sheet", "settings-form");
    }
    // Still the form it was, and the sidebar under it takes no press.
    assert!(shown(cx, "settings-form-name-field"));
    click(cx, "market-section-agents");
    assert!(shown(cx, "settings-form"), "a press on the dimmed sidebar doesn't leave the sheet");
}

#[gpui::test]
fn a_sign_in_the_box_leads_opens_its_page_here_and_shows_how_its_going(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    servers(&workspace, cx);
    click(cx, "row-server-linear-sign-in");
    // The app that started it opens its page, once; the flow shows under the row.
    assert_eq!(cx.opened_url().as_deref(), Some(kuvo::stand_in::settings::mcp::SIGN_IN_PAGE));
    assert!(shown(cx, "row-server-linear-flow"));
    assert!(shown(cx, "row-server-linear-flow-open-sign-in-page") && shown(cx, "row-server-linear-flow-cancel"));
    // The app beside the box has nothing to paste back.
    assert!(!shown(cx, "row-server-linear-flow-code-go"));
    // Signed in on its page: the page read again says so, and OK puts it away.
    stand_in.with_mcp(|settings| settings.mcp_signed_in("linear"));
    click(cx, "market-section-agents");
    click(cx, "market-section-apps");
    click(cx, "market-servers");
    assert!(shown(cx, "row-server-linear-flow-ok"));
    click(cx, "row-server-linear-flow-ok");
    assert!(!shown(cx, "row-server-linear-flow"));
}

/// A server on the web that signs in when it asks, added: its sign-in starts as it's added, and the
/// app that added it opens the page (#5310: it opened nothing).
#[gpui::test]
fn adding_a_server_that_asks_for_a_sign_in_opens_its_sign_in_page(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    servers(&workspace, cx);
    click(cx, "row-servers-add-add-server");
    click(cx, "settings-form-name-field");
    cx.simulate_input("Cloudflare MCP");
    click(cx, "settings-form-runs-remote");
    click(cx, "settings-form-url-field");
    cx.simulate_input("https://mcp.example.com/mcp");
    click(cx, "settings-form-submit");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/settings/mcp/servers/add").len(), 1);
    assert!(!shown(cx, "settings-form"), "added: the sheet closes");
    assert_eq!(cx.opened_url().as_deref(), Some(kuvo::stand_in::settings::mcp::SIGN_IN_PAGE));
    assert!(shown(cx, "row-server-Cloudflare-MCP-flow") && shown(cx, "row-server-Cloudflare-MCP-flow-cancel"));
}

/// Your Servers of another computer (as a window showing it draws them): its sign-in takes the
/// address the page ended on, pasted here.
#[gpui::test]
fn another_computers_sign_in_takes_the_address_its_page_ended_on(cx: &mut TestAppContext) {
    let (stand_in, workspace, wcx) = open(cx, Sample::InUse);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.show_mcp();
    let computer = workspace.read_with(wcx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.iter().find(|computer| computer.key == "key_devbox").cloned(),
        _ => None,
    });
    let client = workspace.read_with(wcx, |workspace, _| workspace.client().computer(&computer.expect("devbox listed"))).expect("its box");
    let window = wcx.add_window(move |_, cx| SettingsView::one_section(client, false, "mcp", cx));
    let view = window.root(wcx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), wcx).into_mut();
    cx.simulate_resize(size(px(1000.), px(1200.)));
    view.update(cx, |view, cx| view.shown(cx));
    cx.run_until_parked();
    click(cx, "row-server-linear-sign-in");
    assert!(shown(cx, "row-server-linear-flow-code-go"));
    let field = view.read_with(cx, |view, _| view.code_field("row-server-linear").cloned()).expect("its field");
    field.update(cx, |field, cx| field.set_text("http://127.0.0.1:19876/mcp/oauth/callback?code=abc", cx));
    click(cx, "row-server-linear-flow-code-go");
    let sent = bodies(&devbox, "POST", "kuvo/settings/mcp/server-linear/finish");
    assert_eq!(sent[0]["values"]["code"], json!("http://127.0.0.1:19876/mcp/oauth/callback?code=abc"));
    assert!(shown(cx, "row-server-linear-flow-ok"), "done, as the box answered");
}

#[gpui::test]
fn a_form_whose_thing_changed_meanwhile_stays_open_with_what_was_typed(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    let view = servers(&workspace, cx);
    click(cx, "row-server-files-menu");
    click(cx, "menu-item-Edit…");
    click(cx, "settings-form-command-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("npx -y files-server --readonly");
    // Turned off on another device meanwhile.
    stand_in.with_mcp(|settings| settings.mcp.servers[0].entry["disabled"] = json!(true));
    click(cx, "settings-form-submit");
    assert!(shown(cx, "settings-form"), "kept open");
    assert_eq!(view.read_with(cx, |view, cx| view.form().and_then(|form| form.read(cx).refused().map(str::to_owned))).as_deref(), Some("It changed since you opened it. Close this and open it again to see it as it is now."));
    let typed = view.read_with(cx, |view, cx| view.form().unwrap().read(cx).values(cx)["command"].clone());
    assert_eq!(typed, json!("npx -y files-server --readonly"));
}

/// Each computer's Agents tab in Settings points here for servers and apps; its servers aren't on it
/// (#5210).
#[gpui::test]
fn settings_agents_tab_points_to_your_servers(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-agents");
    assert!(!shown(cx, "row-servers") && !shown(cx, "row-server-files") && !shown(cx, "row-timeout-startup"));
    click(cx, "row-marketplace-apps-open-marketplace");
    assert!(workspace.read_with(cx, |workspace, cx| workspace.area() == Area::Marketplace && workspace.marketplace().read(cx).servers_open()));
    assert!(shown(cx, "market-servers") && shown(cx, "row-server-files"));
}

/// Another computer's Agents tab points to that computer's servers, not the window's (#5210).
#[gpui::test]
fn another_computers_agents_tab_points_to_its_own_servers(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, Sample::InUse);
    stand_in.show_mcp();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.show_mcp();
    click(cx, "rail-settings");
    click(cx, "settings-computer-key_devbox");
    click(cx, "settings-tab-agents");
    click(cx, "row-marketplace-apps-open-marketplace");
    let market = workspace.read_with(cx, |workspace, _| workspace.marketplace().clone());
    assert_eq!(market.read_with(cx, |market, _| market.servers_computer().map(str::to_owned)).as_deref(), Some("devbox"));
    assert!(shown(cx, "row-server-files"));
    assert!(!devbox.seen_at("GET", "kuvo/settings/mcp").is_empty(), "read from devbox itself");
    // Left and opened from the window's own: the window's computer's again.
    click(cx, "market-section-agents");
    market.update(cx, |market, cx| market.show_servers(cx));
    cx.run_until_parked();
    assert_eq!(market.read_with(cx, |market, _| market.servers_computer().map(str::to_owned)), None);
}
