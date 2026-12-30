//! Settings as someone uses it, against the stand-in box (nothing real is reached, no key is
//! real): your own settings and a computer's, each with its sidebar; the computer picker (a
//! machine, one that's away); pages drawn from the box's description, each change going to the
//! box from the row's revision; the search, on its side and across; and
//! signing in each way the box offers (in the browser, with a device code, a code pasted back, a
//! key, credentials with a form, an agent installed first), failing, giving up, and signing out.
//! Clicks and keys go through the window; a sign-in is followed on the test's own clock.

use std::sync::Arc;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::{SettingsView, Side};
use kuvo::plan_list::sign_ins::{Now, SignIns};
use kuvo::settings::sign_in::{POLL, Step};
use kuvo::stand_in::settings::every_account::Own;
use kuvo::stand_in::settings::{Ending, Storage};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    open_client(cx, BoxClient::new(stand_in))
}

fn open_client(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    // (Active, as the app's window is when you use it: a field is only left in an active one.)
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(1800.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    park(cx);
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    park(cx);
}

/// The window run until it's parked, with what the tabs it asked for answered drawn.
fn park(cx: &mut VisualTestContext) {
    cx.run_until_parked();
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// The settings on screen: your own in Settings, or a computer's under Computers › that computer.
fn settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned())).expect("Settings")
}

/// Settings, on your own topics, or on this computer (its row under Computers).
fn side(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, side: Side) -> Entity<SettingsView> {
    if workspace.read_with(cx, |workspace, _| workspace.area()) != Area::Settings {
        your_settings(workspace, cx);
    }
    let view = settings(workspace, cx);
    match side {
        Side::Yours if view.read_with(cx, |view, _| view.side()) != Side::Yours => click(cx, "setting-general"),
        Side::Computer if view.read_with(cx, |view, _| view.side()) != Side::Computer => click(cx, "settings-computer-here"),
        _ => {}
    }
    view
}

/// Settings, where it was left.
fn your_settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    if workspace.read_with(cx, |workspace, _| workspace.area()) != Area::Settings {
        click(cx, "column-settings");
    }
}

/// The computer shown's settings, on the tab that draws the section `name` (one that's the same
/// on all your computers, on its topic).
fn section(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) -> Entity<SettingsView> {
    let id = name.to_lowercase().replace(' ', "-");
    if let Some(topic) = kuvo::settings::layout::SHARED.iter().find(|(_, shared)| *shared == id).map(|(topic, _)| *topic).or_else(|| kuvo::settings::layout::topic_of(&id)) {
        let view = side(workspace, cx, Side::Yours);
        let topic_row = format!("setting-{topic}");
        // (Your subagents are a page behind Sessions' row.)
        click(cx, if topic == "subagents" { "setting-agents" } else { &topic_row });
        if topic == "subagents" {
            click(cx, "row-subagents");
        }
        return view;
    }
    let view = side(workspace, cx, Side::Computer);
    click(cx, &format!("settings-tab-{}", kuvo::settings::layout::tab_of(&id, None).id));
    view
}

/// A computer's settings, by its row under Computers (named as your computers list it).
fn pick(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
    let key = workspace.read_with(cx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.iter().find(|computer| computer.name == name || computer.here && name == "This Mac").map(|computer| if computer.here { "here".to_owned() } else { computer.key.clone() }),
        _ => None,
    });
    click(cx, &format!("settings-computer-{}", key.expect(name)));
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

/// How the sign-in of the account `key` goes among `sign_ins`; none where none is under way.
fn step(sign_ins: &Entity<SignIns>, key: &str, cx: &mut VisualTestContext) -> Option<Step> {
    sign_ins.read_with(cx, |sign_ins, cx| sign_ins.sheet_of(key).map(|sheet| sheet.read(cx).step().clone()))
}

/// The attempt it waits on.
fn attempt(sign_ins: &Entity<SignIns>, key: &str, cx: &mut VisualTestContext) -> kuvo_box::accounts::Attempt {
    let Some(Step::Waiting { attempt, .. }) = step(sign_ins, key, cx) else { panic!("the sign-in should be waiting") };
    attempt
}

/// The sign-in going on at an account's row in Accounts.
fn at_its_row(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Entity<SignIns> {
    view.read_with(cx, |view, cx| view.account_rows().next().expect("a row signing in").read(cx).list().read(cx).sign_ins().clone())
}

/// The sign-in's clock moves on: the box is asked how it goes.
fn tick(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(POLL);
    park(cx);
}

/// "Add Account…" on Accounts, for the computer this window is on, and the plan `key` pressed among
/// its plans, which open over the app.
fn add_account(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, key: &str) -> Entity<SignIns> {
    click(cx, "row-add-account-add-account");
    if let Some(here) = ["menu-item-On This Mac", "menu-item-On build-linux"].into_iter().find(|here| shown(cx, here)) {
        click(cx, here);
    }
    let opening = workspace.read_with(cx, |workspace, _| workspace.opening().cloned()).expect("the plans, over the app");
    click(cx, &format!("opening-plan-{key}"));
    opening.read_with(cx, |opening, _| opening.sign_ins().clone())
}

/// The row of the account of `service` (an agent's, or one of OpenCode's providers) on Accounts.
fn account(view: &Entity<SettingsView>, cx: &mut VisualTestContext, service: &str) -> Option<String> {
    let start = format!("row-account-{service}-");
    view.read_with(cx, |view, _| view.page_rows()).into_iter().find(|key| key.starts_with(&start) || key.starts_with("row-account-opencode-") && key.contains(service))
}

/// Its row, one there is.
fn has(view: &Entity<SettingsView>, cx: &mut VisualTestContext, service: &str) -> String {
    account(view, cx, service).unwrap_or_else(|| panic!("{service} in {:?}", view.read_with(cx, |view, _| view.page_rows())))
}

/// This computer has the agents, and none is signed in.
fn none_signed_in(stand_in: &StandIn) {
    stand_in.settings(|settings| settings.accounts_are(&[], &["claude-code", "codex-cli", "antigravity", "cursor"]));
}

/// What was sent to an account's action on Accounts, as the box describes it (`row`: the
/// account's row there).
fn acted(stand_in: &StandIn, row: &str, action: &str) -> Vec<serde_json::Value> {
    let route = format!("kuvo/settings/every-account/{}/{action}", kuvo_box::paths::segment(row));
    stand_in.seen_at("POST", &route).into_iter().map(|seen| seen.body.unwrap_or_default()).collect()
}

fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<serde_json::Value> {
    stand_in.seen_at(method, route).into_iter().filter_map(|seen| seen.body).collect()
}

/// The user's pick (2026-11-29): one sidebar, this app's topics then your computers by name, each
/// once; a computer's page has tabs, each drawn from its box's sections; what's the same on all
/// your computers is on a topic (no mark says so: the split is the sign, #5210); nothing says "not
/// in the app yet".
#[gpui::test]
fn settings_lists_topics_then_computers_and_a_computers_page_has_tabs(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    assert!(shown(cx, "settings-search") && shown(cx, "row-editor"), "General first");
    assert_eq!(title(&workspace, cx).as_deref(), Some("General"));
    // The time zone is on General, with no "All your computers" mark.
    assert!(shown(cx, "row-time-zone") && !shown(cx, "settings-shared"));
    for gone in ["setting-voice", "setting-panel", "settings-later", "settings-foot", "settings-computer"] {
        assert!(!shown(cx, gone), "{gone} is gone");
    }
    // Your computers, by name, each once.
    assert!(shown(cx, "settings-computer-here") && shown(cx, "settings-computer-key_devbox"));
    click(cx, "settings-computer-here");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings, "a computer's settings are Settings'");
    assert!(shown(cx, "settings-tabs") && shown(cx, "row-storage"), "its Overview");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Overview"));
    // Only the tab on screen asks the box anything.
    assert!(stand_in.seen_at("GET", "kuvo/settings/tabs/projects").is_empty());
    for (tab, row) in [("advanced", "row-logs-folder"), ("projects", "row-starts-from")] {
        click(cx, &format!("settings-tab-{tab}"));
        assert!(shown(cx, row), "{tab} shows {row}");
    }
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Projects"));
    // Archived sessions are the sessions list's filter, skills Marketplace's; the browser's
    // choices are General's, its accounts are with every other computer's, and what agents may do
    // is one page for all of them.
    for gone in ["archived", "skills", "clock", "browser", "accounts", "permissions"] {
        assert!(!shown(cx, &format!("settings-tab-{gone}")), "no {gone} tab");
    }
    // Back goes to the tab before; the Settings button keeps where it was.
    cx.simulate_keystrokes("secondary-[");
    park(cx);
    assert!(shown(cx, "row-logs-folder"));
    cx.dispatch_action(kuvo::area::ShowSessions);
    click(cx, "column-settings");
    assert!(shown(cx, "row-logs-folder"), "Advanced, as it was left");
}

/// The user's (#997): "the settings view is reset when I switch to another tab and get back."
/// Settings comes back as it was left, to the page and where it was scrolled: your own, or a
/// computer's (under Computers, at its section). A computer's Settings row opens the section
/// last open in its settings; Settings' "Computer settings" row goes to the computer's
/// settings as Computers has them.
#[gpui::test]
fn settings_comes_back_as_it_was_left_after_another_area(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let (workspace, cx) = open(cx, stand_in.clone());
    // A computer's settings, at Projects; then Sessions; then the Settings button: where it was.
    section(&workspace, cx, "Worktrees");
    cx.dispatch_action(kuvo::area::ShowSessions);
    click(cx, "column-settings");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert!(shown(cx, "row-starts-from"), "its Projects, as it was left");
    // A topic, then the computer again: the tab last open there, not its first.
    click(cx, "setting-general");
    click(cx, "settings-computer-here");
    assert!(shown(cx, "row-starts-from"), "its last tab");
    // Another computer opens at the tab open here.
    click(cx, "settings-computer-key_devbox");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert_eq!(title(&workspace, cx).as_deref(), Some("devbox · Projects"));
}

/// A computer's settings are its own (#997): a flaky connection to it doesn't reset its page
/// (what was read stays, and isn't asked for all over again), and its sections are kept while
/// another computer's settings are shown.
#[gpui::test]
fn a_computers_settings_stay_through_a_flaky_connection_and_another_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    assert!(shown(cx, "row-folder-staging"));
    let view = settings(&workspace, cx);
    let sections_read = devbox.seen_at("GET", "kuvo/settings").len();
    let listed = workspace.read_with(cx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.clone(),
        _ => panic!("your computers read"),
    });
    let mut flaky = listed.clone();
    flaky.iter_mut().filter(|computer| computer.key == "key_devbox").for_each(|computer| computer.reach = "connecting".into());
    for computers in [flaky, listed] {
        view.update(cx, |view, cx| view.set_computers(kuvo::areas::Reading::Ready(computers), cx));
        park(cx);
    }
    assert!(shown(cx, "row-folder-staging"), "devbox's page, as it was");
    assert_eq!(devbox.seen_at("GET", "kuvo/settings").len(), sections_read, "its sections kept, not read all over again");
    // This Mac's settings, then devbox's again: devbox's sections as they were left.
    pick(&workspace, cx, "This Mac");
    assert!(shown(cx, "row-folder-bank"));
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-folder-staging"));
    assert_eq!(devbox.seen_at("GET", "kuvo/settings").len(), sections_read, "kept while This Mac's were shown");
}

/// A page's scroll comes back with it: each page opens where it was scrolled as it was left.
#[gpui::test]
fn each_settings_page_opens_where_it_was_scrolled(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    // (A short window, so the page scrolls.)
    cx.simulate_resize(size(px(1280.), px(560.)));
    park(cx);
    view.update(cx, |view, _| view.scroll_page_to(3));
    park(cx);
    section(&workspace, cx, "Browser");
    assert_eq!(view.read_with(cx, |view, _| view.page_scrolled_to()), 0, "another page opens at its top");
    section(&workspace, cx, "Accounts");
    assert_eq!(view.read_with(cx, |view, _| view.page_scrolled_to()), 3, "where it was left");
}

#[gpui::test]
fn the_picker_shows_another_computers_settings_and_leaves_the_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert!(!shown(cx, "computer-plans"));
    // (There, no agent is signed in; here they are.)
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.set_computer(|computer| computer.idle = Some(kuvo_protocol::settings_pages::computer::NoAgent::SignedOut));
    pick(&workspace, cx, "devbox");
    // The same section, read from the machine's own box: its name in its words.
    assert_eq!(devbox.seen_at("GET", "kuvo/settings/tabs/overview").len(), 1);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert!(shown(cx, "computer-plans"));
    // Only Settings changed: the window still shows this Mac.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.box_name().to_string()), "This Mac");
    // A change there goes to the machine's box, never this Mac's.
    click(cx, "row-other-computers-switch");
    assert_eq!(bodies(&devbox, "PATCH", "kuvo/settings/computer").len(), 1);
    assert!(stand_in.seen_at("PATCH", "kuvo/settings/computer").is_empty());
    // Back goes to this Mac's settings again.
    pick(&workspace, cx, "This Mac");
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert!(!shown(cx, "computer-plans"));
}

#[gpui::test]
fn a_computer_thats_away_or_not_reached_says_so_and_is_asked_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "advanced");
    pick(&workspace, cx, "studio-mini");
    // Nothing was ever read from it: the box's quiet empty state, with Try Again (#994).
    assert!(shown(cx, "settings-unreached") && shown(cx, "settings-unreached-retry") && !shown(cx, "row-logs-folder"));
    assert_eq!(title(&workspace, cx).as_deref(), Some("studio-mini"));
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.stale_line()).map(|(words, _)| words).as_deref(), Some("Can’t reach studio-mini yet"));
    assert!(!shown(cx, "settings-tabs") && !shown(cx, "row-logs-folder"), "none of its tabs are listed");
    // Try Again asks the window's box to reach it again: Refreshing… while it's being reached,
    // never "tried" before that's over.
    click(cx, "settings-unreached-retry");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_studio/connect").len(), 1);
    assert!(shown(cx, "settings-unreached-refreshing") && !shown(cx, "settings-unreached-tried"));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(view.read_with(cx, |view, _| view.stale_retrying()), "still being reached");
    // One on an older Kuvo says what brings it up to date.
    pick(&workspace, cx, "old-mini");
    assert!(shown(cx, "settings-away"));
    // One this app can't reach from here yet says that plainly, and nothing is read through this Mac.
    stand_in.forget_peers();
    let before = stand_in.seen().len();
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "settings-away"));
    // (This Mac's own page, for what the sidebar says of your accounts.)
    let asked: Vec<String> = stand_in.seen()[before..].iter().map(|seen| seen.path.clone()).filter(|path| path != "kuvo/settings/every-account").collect();
    assert!(asked.is_empty(), "{asked:?}");
    // Add a Machine… goes to the Computers area's.
    click(cx, "settings-add-machine");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert!(shown(cx, "add-machine-page"));
}

#[gpui::test]
fn the_rings_accounts_and_usage_are_the_windows_computers_whichever_settings_shows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "advanced");
    pick(&workspace, cx, "studio-mini");
    assert!(shown(cx, "settings-unreached"));
    cx.dispatch_action(kuvo::area::ShowSessions);
    // Accounts, from anywhere in the window, is every computer's, as the window's tells them.
    cx.dispatch_action(kuvo::area::ShowAccounts);
    park(cx);
    assert!(shown(cx, "row-add-account-add-account") && !shown(cx, "settings-away") && !shown(cx, "settings-unreached"));
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.computer_name()), "This Mac");
}

#[gpui::test]
fn a_computer_removed_while_its_settings_show_gives_way_to_the_windows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-folder-staging"));
    // Removed (from another of your computers, say): the list comes back without it.
    stand_in.computers_alone();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert!(shown(cx, "row-folder-bank") && !shown(cx, "row-folder-staging"), "this Mac's own page, read afresh");
    // A change now is this Mac's, never the one that left's.
    click(cx, "row-fetches-switch");
    assert_eq!(stand_in.seen_at("PATCH", "kuvo/settings/worktrees").len(), 1);
    assert!(stand_in.peer_box("key_devbox").expect("devbox").seen_at("PATCH", "kuvo/settings/worktrees").is_empty());
    // Back, to the place kept from when it was there, is the window's too: nothing waits forever.
    cx.simulate_keystrokes("secondary-[");
    park(cx);
    assert!(!shown(cx, "settings-away") && !shown(cx, "note-sections"));
}

#[gpui::test]
fn sections_that_couldnt_be_read_say_so_and_are_asked_for_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings_readable(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    side(&workspace, cx, Side::Computer);
    assert!(shown(cx, "note-sections") && !shown(cx, "settings-sections-problem"), "said once, by the page");
    // Where the page has nothing of it to say, the sidebar's foot does, whole in any window.
    cx.simulate_resize(size(px(1280.), px(600.)));
    click(cx, "setting-notifications");
    let foot = bounds(cx, "settings-sections-problem").expect("said at the sidebar's foot");
    assert!(foot.bottom() <= px(600.), "{foot:?}");
    stand_in.settings_readable(true);
    click(cx, "settings-sections-problem-retry");
    assert!(!shown(cx, "settings-sections-problem"));
    side(&workspace, cx, Side::Computer);
    assert!(shown(cx, "settings-tab-advanced") && !shown(cx, "note-sections"));
}

#[gpui::test]
fn a_computer_without_the_open_section_shows_its_own_page_on_that_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (added, page) = kuvo::stand_in::settings::every_kind();
    stand_in.add_settings_section(added, page);
    // (A row of a kind from a newer box among them.)
    stand_in.newer_than_today();
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "samples");
    assert!(shown(cx, "row-proxy"));
    pick(&workspace, cx, "devbox");
    // devbox's box has no such section, but has the tab it was on (Advanced): its own page
    // there, and no page that never comes.
    assert_eq!(title(&workspace, cx).as_deref(), Some("devbox · Advanced"));
    assert!(shown(cx, "row-logs-folder") && !shown(cx, "row-proxy"));
}

/// A row that names a section opens it only where its own computer shows it: one no computer has
/// any more, or the app draws elsewhere, is no link, here or on another computer. One only devbox
/// lists, for a tab this app hasn't, opens there (on Advanced, where it's drawn), and not here.
#[gpui::test]
fn a_row_naming_a_section_its_computer_doesnt_show_is_no_link(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let link = |section: &str| json!({ "id": format!("to-{section}"), "title": section, "kind": "open", "section": section });
    // (An action of its own, with no form to open here, makes it no more of a link.)
    let mut acting = link("retired");
    acting["id"] = json!("to-acting");
    acting["actions"] = json!([{ "id": "refresh", "title": "Refresh" }]);
    for each in [&stand_in, &devbox] {
        each.add_settings_section(
            json!({ "id": "links", "title": "Links", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "storage" }),
            json!({ "id": "links", "title": "Links", "groups": [{ "id": "g", "title": "Links", "rows": [link("retired"), acting.clone(), link("archived"), link("tomorrow"), link("permissions")] }] }),
        );
    }
    devbox.add_settings_section(
        json!({ "id": "tomorrow", "title": "Tomorrow", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "tomorrow" }),
        json!({ "id": "tomorrow", "title": "Tomorrow", "groups": [{ "id": "g", "rows": [{ "id": "from-tomorrow", "title": "Kept", "kind": "status", "value": "Yes" }] }] }),
    );
    let (workspace, cx) = open(cx, stand_in);
    your_settings(&workspace, cx);
    let view = settings(&workspace, cx);
    for (name, key) in [("This Mac", ""), ("devbox", "key_devbox")] {
        let lands = |cx: &mut VisualTestContext, section: &str| {
            click(cx, "settings-tab-storage");
            click(cx, &format!("row-to-{section}"));
            view.read_with(cx, |view, _| view.place())
        };
        pick(&workspace, cx, name);
        for stale in ["retired", "acting", "archived"] {
            assert_eq!(lands(cx, stale), format!("box/{key}/storage"), "{name}: {stale} is no link");
        }
        let tomorrow = if key.is_empty() { "storage" } else { "advanced" };
        assert_eq!(lands(cx, "tomorrow"), format!("box/{key}/{tomorrow}"), "{name}");
        assert_eq!(shown(cx, "row-from-tomorrow"), !key.is_empty(), "{name}: opened where it's drawn");
        assert_eq!(lands(cx, "permissions"), "yours/permissions", "{name}: one page for all of them");
        pick(&workspace, cx, name);
    }
}

/// A place that names a section (one kept from before, a link) opens the tab its own computer's
/// box draws it on, whichever computer is shown; one shown nowhere opens that computer's
/// Overview, never Advanced.
#[gpui::test]
fn a_place_naming_a_section_goes_by_its_own_computer_and_never_falls_to_advanced(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    for (each, tab) in [(&stand_in, "storage"), (&devbox, "projects")] {
        each.add_settings_section(
            json!({ "id": "worktrees", "title": "Worktrees", "group": "Agents & Tools", "icon": "message", "line": "", "keywords": [], "tab": tab }),
            json!({ "id": "worktrees", "title": "Worktrees", "groups": [{ "id": "g", "rows": [{ "id": "kept", "title": "Kept", "kind": "status", "value": "Yes" }] }] }),
        );
    }
    let (workspace, cx) = open(cx, stand_in);
    your_settings(&workspace, cx);
    let view = settings(&workspace, cx);
    // (Each computer's sections are read once it's been shown.)
    pick(&workspace, cx, "devbox");
    pick(&workspace, cx, "This Mac");
    for (named, opens) in [
        ("box/key_devbox/worktrees", "box/key_devbox/projects"),
        ("box//worktrees", "box//storage"),
        ("box/key_devbox/retired", "box/key_devbox/overview"),
        ("box//retired", "box//overview"),
        ("box/key_devbox/archived", "box/key_devbox/overview"),
        ("box//archived", "box//overview"),
    ] {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_setting(named, window, cx));
        park(cx);
        assert_eq!(view.read_with(cx, |view, _| view.place()), opens, "{named}");
    }
}

/// The stand-in's computers, devbox's search a step behind: it still finds what's in Tomorrow, a
/// section devbox's box no longer lists.
struct StaleSearch {
    at: StandIn,
    behind: bool,
}

impl Transport for StaleSearch {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let mut answer = self.at.send(request)?;
        if self.behind && request.route() == "kuvo/settings" {
            let mut said: serde_json::Value = serde_json::from_slice(&answer.body).expect("its sections");
            said["sections"].as_array_mut().expect("sections").retain(|section| section["id"] != "tomorrow");
            answer.body = serde_json::to_vec(&said).expect("its sections");
        }
        Ok(answer)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.at.open(request, hold)
    }

    fn streams(&self) -> bool {
        self.at.streams()
    }

    fn here(&self) -> bool {
        self.at.here()
    }

    fn peer(&self, key: &str) -> Option<Arc<dyn Transport>> {
        Some(Arc::new(StaleSearch { at: self.at.peer_box(key)?, behind: key == "key_devbox" }))
    }

    fn describe(&self) -> String {
        self.at.describe()
    }
}

/// What a search finds is listed on the tab its own computer's box draws its section on, and opens
/// there. A result for a section that computer doesn't list is left out, never put on Advanced,
/// whatever another computer lists.
#[gpui::test]
fn a_result_in_a_section_its_computer_doesnt_list_is_left_out_and_the_rest_open_on_their_own(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let page = |id: &str, row: &str| json!({ "id": id, "title": id, "groups": [{ "id": "g", "rows": [{ "id": row, "title": "Zephyr", "kind": "status", "value": "Yes" }] }] });
    for (each, tab) in [(&stand_in, "storage"), (&devbox, "projects")] {
        each.add_settings_section(json!({ "id": "tomorrow", "title": "Tomorrow", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "tomorrow" }), page("tomorrow", "from-tomorrow"));
        each.add_settings_section(json!({ "id": "worktrees", "title": "Worktrees", "group": "Agents & Tools", "icon": "message", "line": "", "keywords": [], "tab": tab }), page("worktrees", "kept"));
    }
    let (workspace, cx) = open_client(cx, BoxClient::new(StaleSearch { at: stand_in, behind: false }));
    your_settings(&workspace, cx);
    let view = settings(&workspace, cx);
    for (result, place, row) in [
        ("found-key_devbox-worktrees-kept", "box/key_devbox/projects", "row-kept"),
        ("found-here-worktrees-kept", "box//storage", "row-kept"),
        ("found-here-tomorrow-from-tomorrow", "box//advanced", "row-from-tomorrow"),
    ] {
        click(cx, "settings-search");
        cx.simulate_input("zephyr");
        park(cx);
        assert_eq!(view.read_with(cx, |view, _| view.found_groups()), ["This Mac › Storage", "This Mac › Advanced", "devbox › Projects"]);
        assert!(!shown(cx, "found-key_devbox-tomorrow-from-tomorrow"), "devbox doesn't list it");
        click(cx, result);
        assert_eq!(view.read_with(cx, |view, _| view.place()), place, "{result}");
        assert!(shown(cx, row), "{result} opened where it's drawn");
    }
}

/// Every section a box has is placed by this app: on the tab its box names, a topic, or
/// elsewhere in the app. A new one nobody placed fails here, before it's found on Advanced.
#[test]
fn every_section_a_box_has_is_placed_on_purpose() {
    use kuvo::settings::layout::{ELSEWHERE, SHARED, tab_for};
    for section in kuvo_protocol::settings_pages::sections::SECTIONS {
        let off_tabs = ELSEWHERE.contains(&section.id) || SHARED.iter().any(|(_, shared)| *shared == section.id);
        // Computers still serve these on tabs for older apps. Here they
        // live on Notifications, a session's Activity card and the shared Vault and Accounts topics.
        let tab = if matches!(section.id, "usage" | "vault" | "accounts" | "conversations") { None } else { section.tab };
        assert_eq!(tab_for(section.id, &[]).map(|tab| tab.id), tab, "{}", section.id);
        assert_eq!(off_tabs, tab.is_none(), "{} is on a tab, or placed off them", section.id);
    }
}

#[gpui::test]
fn settings_model_rows_open_the_shared_picker_without_nested_controls(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "new-sessions");
    for row in ["new-model", "subagent-model", "suggestion-model"] {
        click(cx, &format!("row-{row}-menu"));
        assert!(shown(cx, "model-picker") && shown(cx, "model-rail-openai"), "{row}");
        assert!(!shown(cx, "row-agent-menu") && !shown(cx, "model-picker-bar"));
        cx.simulate_keystrokes("escape");
        park(cx);
    }
}

/// A model that isn't on all of your computers says where it is, wherever one is picked for all of
/// them; the others say nothing.
#[gpui::test]
fn a_model_not_on_every_computer_says_where_it_is_before_its_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_everywhere(|said| {
        said.places.insert("openai/gpt-6".into(), "Only on This Mac, old-mini".into());
    });
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "new-sessions");
    for row in ["new-model", "subagent-model", "suggestion-model"] {
        click(cx, &format!("row-{row}-menu"));
        click(cx, "model-rail-openai");
        assert!(shown(cx, "model-detail-openai/gpt-6-Only on This Mac, old-mini"), "{row}");
        click(cx, "model-rail-google");
        assert!(shown(cx, "model-row-google/gemini-3-pro") && !shown(cx, "model-detail-google/gemini-3-pro-Only on This Mac, old-mini"), "{row}");
        cx.simulate_keystrokes("escape");
        park(cx);
    }
}

#[gpui::test]
fn a_row_changed_since_it_was_read_is_turned_down_and_the_page_shows_what_it_is_now(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Worktrees");
    // Another app turned it off meanwhile.
    stand_in.set_added_row("worktrees", "fetches", json!(false));
    click(cx, "row-fetches-switch");
    assert!(shown(cx, "row-fetches-problem") && !shown(cx, "settings-problem"));
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("It changed since you read it."));
    // The page is the box's now: the next flip is from its revision, and turns it on.
    click(cx, "row-fetches-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/worktrees");
    assert_eq!(sent.len(), 2);
    assert_eq!((sent[0]["value"].clone(), sent[1]["value"].clone()), (json!(false), json!(true)));
    assert_ne!(sent[0]["was"], sent[1]["was"]);
    assert!(!shown(cx, "row-fetches-problem"));
    // A change to one row never turns down another's.
    stand_in.set_added_row("worktrees", "fetches", json!(false));
    click(cx, "row-starts-from-segment-1");
    assert!(view.read_with(cx, |view, _| view.problem().is_none()));
}

/// A row of every kind a box may describe, drawn and changed with nothing known of what it is.
#[gpui::test]
fn every_kind_of_row_is_drawn_from_the_boxs_description(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (added, page) = kuvo::stand_in::settings::every_kind();
    stand_in.add_settings_section(added, page);
    // (A row of a kind from a newer box among them.)
    stand_in.newer_than_today();
    let (workspace, cx) = open(cx, stand_in.clone());
    // (Drawn on the Advanced tab, under its own cards, Remove Kuvo's the last.)
    cx.simulate_resize(size(px(1280.), px(2400.)));
    let view = section(&workspace, cx, "samples");
    for row in ["row-proxy", "row-keep", "row-projects", "row-token", "row-key", "row-reads", "row-rules", "row-docs", "row-check-proxy", "row-background", "row-later", "row-cache", "row-hosts", "row-hosts-empty"] {
        assert!(shown(cx, row), "{row}");
    }
    let last = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/settings/samples").last().cloned().unwrap_or_default();
    // A field: typed, and saved with Return, from the row's revision.
    click(cx, "row-proxy-field");
    cx.simulate_input("  http://proxy.example:8080  ");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert_eq!((last(&stand_in)["row"].clone(), last(&stand_in)["value"].clone()), (json!("proxy"), json!("http://proxy.example:8080")));
    assert!(last(&stand_in)["was"].as_str().is_some_and(|was| !was.is_empty()));
    // A number's field takes a number: words that aren't one are said, and not sent.
    click(cx, "row-keep-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("soon");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("Keep sessions for takes a number."));
    click(cx, "row-keep-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("14");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert_eq!(last(&stand_in)["value"], json!(14.0));
    // A replacement typed, then Cancel (or leaving it): nothing's sent, and it isn't kept.
    click(cx, "row-token-replace");
    click(cx, "row-token-field");
    cx.simulate_input("wrong-paste");
    click(cx, "settings-title");
    click(cx, "row-token-cancel");
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/samples").iter().all(|sent| sent["row"] != json!("token")));
    // A secret that's set shows no field until Replace; what's typed is sent and never drawn again.
    assert!(!shown(cx, "row-token-field"));
    click(cx, "row-token-replace");
    click(cx, "row-token-field");
    cx.simulate_input("tok-123");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert_eq!((last(&stand_in)["row"].clone(), last(&stand_in)["value"].clone()), (json!("token"), json!("tok-123")));
    assert!(!shown(cx, "row-token-field") && shown(cx, "row-token-replace"));
    click(cx, "row-token-remove");
    assert_eq!(last(&stand_in)["value"], json!(null));
    assert!(shown(cx, "row-token-field"), "none set: its field");
    // An action that asks first, in the box's words; one that can't be done from here is drawn, with why.
    click(cx, "row-cache-clear");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Clear the cache?".into(), "The next build takes longer.".into(), "Clear".into())));
    assert!(stand_in.seen_at("POST", "kuvo/settings/samples/cache/clear").is_empty());
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/samples/cache/clear").len(), 1);
    click(cx, "row-cache-show");
    assert!(stand_in.seen_at("POST", "kuvo/settings/samples/cache/show").is_empty());
    assert!(shown(cx, "row-cache-why"));
    assert_eq!(view.read_with(cx, |view, _| view.row_why("row-cache")).as_deref(), Some("A build is using it now."));
    // What only an installed app does says the box's why; a page opens; a section opens in Settings.
    assert_eq!(view.read_with(cx, |view, _| view.row_why("row-background")).as_deref(), Some("Only a Mac keeps working with the app closed."));
    click(cx, "row-docs");
    assert_eq!(cx.opened_url().as_deref(), Some("https://www.kuvo.run/code/docs/settings/?utm_source=kuvo&utm_medium=app&utm_content=settings"));
    click(cx, "row-rules");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Permissions"));
}


/// One search for all of Settings (#5285): your own topics, and every computer's tabs, each
/// computer's found by its own box (`kuvo/settings?q=`). One page of results, grouped by where each
/// lives; a computer that couldn't be asked says why, rather than being left out.
#[gpui::test]
fn the_search_asks_every_computer_and_groups_what_it_finds_by_where_it_lives(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    // On This Mac's Advanced: what's elsewhere is found as well.
    section(&workspace, cx, "advanced");
    click(cx, "settings-search");
    cx.simulate_input("recent kuvo");
    park(cx);
    let view = settings(&workspace, cx);
    assert_eq!(title(&workspace, cx).as_deref(), Some("Search"));
    // Each computer's own box was asked, the search's words with it.
    for each in [&stand_in, &devbox] {
        assert!(each.seen_at("GET", "kuvo/settings").iter().any(|seen| seen.path.contains("q=recent%20kuvo")), "{:?}", each.seen_at("GET", "kuvo/settings"));
    }
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["This Mac › Advanced".to_owned(), "devbox › Advanced".to_owned()]);
    assert!(shown(cx, "found-here-advanced-logs-folder") && shown(cx, "found-key_devbox-advanced-logs-folder"));
    assert!(!shown(cx, "row-logs-folder") && !shown(cx, "settings-tabs"), "the page open gives way to the results");
    // Away, and not reached from this app: asked nothing, and each says why, with nothing to press.
    for (key, why) in [("key_studio", "studio-mini is offline. Its settings aren’t in here."), ("key_old", "This app can’t reach old-mini yet. Its settings aren’t in here.")] {
        assert!(shown(cx, &format!("search-unreached-{key}")) && !shown(cx, &format!("search-unreached-{key}-action")), "{why}");
        assert!(view.read_with(cx, |view, _| view.page_words()).contains(why), "{why}");
    }
    // What counts on every computer is found once, on its topic, however many computers say it.
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("search engine");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["General".to_owned()]);
    assert!(shown(cx, "found-here-browser-search-engine") && !shown(cx, "found-key_devbox-browser-search-engine"));
    // Your own topics are found here, each under its own name, before the computers.
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("dark");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()).first().map(String::as_str), Some("General"));
    assert!(shown(cx, "found-row-theme"));
    // Full Access is a choice under Permissions alone, found once; what each system allows (Full
    // Disk Access) is said on its computer's Overview.
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("full access");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["Permissions".to_owned(), "This Mac › Overview".to_owned(), "devbox › Overview".to_owned()]);
    // A computer that couldn't answer says so; the others still show what they found.
    devbox.settings_readable(false);
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("recent kuvo");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["This Mac › Advanced".to_owned()]);
    assert!(shown(cx, "search-no-answer-key_devbox"));
    devbox.settings_readable(true);
    click(cx, "search-no-answer-key_devbox-action");
    assert!(!shown(cx, "search-no-answer-key_devbox"));
    assert!(view.read_with(cx, |view, _| view.found_groups()).contains(&"devbox › Advanced".to_owned()));
    // Nothing anywhere says so.
    click(cx, "settings-search");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("zzzz");
    park(cx);
    assert!(shown(cx, "settings-nothing-found"));
    // Escape clears it: the page open again.
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(shown(cx, "settings-tabs") && !shown(cx, "settings-nothing-found"));
}

/// Only a computer that was asked and didn't answer is said to be at fault. One that couldn't be
/// asked says how it stands, a sandbox asleep too, which isn't woken for it; and one whose plan
/// ended has no settings to be missing.
#[gpui::test]
fn a_computer_a_search_couldnt_ask_says_how_it_stands(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Permissions");
    let view = settings(&workspace, cx);
    let told = |cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
        park(cx);
        let said = view.read_with(cx, |view, _| view.page_words());
        said.lines().filter(|line| line.contains("devbox") && !line.contains('›')).map(str::to_owned).collect::<Vec<_>>()
    };
    click(cx, "settings-search");
    cx.simulate_input("recent kuvo");
    park(cx);
    assert_eq!(told(cx), Vec::<String>::new(), "it answered");
    // (The search starts again as each stands so: what a computer answered stays.)
    let again = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("secondary-a backspace");
        cx.simulate_input("recent kuvo");
        park(cx);
    };
    sandbox_reach(&stand_in, "away");
    told(cx);
    again(cx);
    assert_eq!(told(cx), vec!["devbox is on standby. Its settings aren’t in here.".to_owned()]);
    assert!(shown(cx, "search-unreached-key_devbox") && !shown(cx, "search-no-answer-key_devbox"));
    assert!(stand_in.seen_at("POST", WAKE).is_empty(), "a search wakes nothing");
    // Being woken, the same line follows it.
    sandbox_reach(&stand_in, "connecting");
    assert_eq!(told(cx), vec!["Connecting to devbox…".to_owned()]);
    // Its plan ended: nothing is missing.
    let mut ended = kuvo::stand_in::cloud::Sandbox::new("devbox", "pro", "monthly", "ended", "2027-01-02T00:00:00.000Z")
        .saying(json!({ "planOnly": true, "line": { "words": "Plan ended · 3 days left", "tone": "quiet" } }), json!({ "reach": "away", "actions": [] }));
    ended.key = Some("key_devbox".into());
    stand_in.cloud(kuvo::stand_in::cloud::Cloud::signed_in(vec![ended], kuvo::stand_in::cloud::Licence::Included));
    assert_eq!(told(cx), Vec::<String>::new());
}

/// Your computers changing while a search shows: one reached since is asked, and what the others
/// answered (even not answering) stays, unasked again, whatever else changed about them.
#[gpui::test]
fn a_computer_reached_during_a_search_is_asked_and_the_others_arent_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Permissions");
    let view = settings(&workspace, cx);
    let listed = workspace.read_with(cx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.clone(),
        _ => panic!("your computers read"),
    });
    let with = |change: &dyn Fn(&mut kuvo_box::areas::Computer)| {
        let mut computers = listed.clone();
        computers.iter_mut().filter(|computer| computer.key == "key_devbox").for_each(change);
        kuvo::areas::Reading::Ready(computers)
    };
    let asked = |each: &StandIn| each.seen_at("GET", "kuvo/settings").into_iter().filter(|seen| seen.path.contains("q=")).count();
    // devbox still connecting as the search starts: not asked, and said so.
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.reach = "connecting".into()), cx));
    click(cx, "settings-search");
    cx.simulate_input("recent kuvo");
    park(cx);
    assert!(shown(cx, "search-unreached-key_devbox") && !shown(cx, "search-no-answer-key_devbox"));
    assert_eq!(asked(&devbox), 0);
    // On a Kuvo too old for this app: still not asked, and it says what it needs.
    let held: kuvo_box::info::Compatibility = serde_json::from_value(json!({ "state": "held", "missing": ["messages.send"] })).unwrap();
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.compatibility = held.clone()), cx));
    park(cx);
    assert!(view.read_with(cx, |view, _| view.page_words()).contains("Kuvo on devbox needs an update before it can be used here."));
    assert_eq!(asked(&devbox), 0);
    // Reached: asked, and what it finds shows.
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.reach = "connected".into()), cx));
    park(cx);
    assert_eq!(asked(&devbox), 1);
    assert!(shown(cx, "found-key_devbox-advanced-logs-folder") && !shown(cx, "search-unreached-key_devbox"));
    // Asked and not answering: what's at work there changing asks nobody again.
    devbox.settings_readable(false);
    cx.simulate_input(" ask");
    park(cx);
    assert!(shown(cx, "search-no-answer-key_devbox"));
    let (here, there) = (asked(&stand_in), asked(&devbox));
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.working_title = Some("Nightly test run".into())), cx));
    park(cx);
    assert_eq!((asked(&stand_in), asked(&devbox)), (here, there));
}

#[gpui::test]
fn a_result_opens_its_page_at_its_row_on_its_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rows: Vec<_> = (0..20).map(|n| json!({ "id": format!("kept-{n}"), "title": if n == 19 { "Zephyr".to_owned() } else { format!("Kept {n}") }, "kind": "status", "value": "Yes" })).collect();
    stand_in.peer_box("key_devbox").expect("devbox").add_settings_section(
        json!({ "id": "listed", "title": "Listed", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "storage" }),
        json!({ "id": "listed", "title": "Listed", "groups": [{ "id": "g", "title": "Listed", "rows": rows }] }),
    );
    let (workspace, cx) = open(cx, stand_in.clone());
    // (A short window, so the row is down the page.)
    cx.simulate_resize(size(px(1280.), px(560.)));
    side(&workspace, cx, Side::Yours);
    click(cx, "settings-search");
    // (A row last on devbox's Storage, below the fold.)
    cx.simulate_input("zephyr");
    park(cx);
    click(cx, "found-key_devbox-listed-kept-19");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.place()), "box/key_devbox/storage");
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert!(!view.read_with(cx, |view, _| view.is_searching()), "the search is left");
    // Scrolled to its row (not the page's top), drawn.
    assert!(view.read_with(cx, |view, _| view.page_scrolled_to()) > 0);
    assert!(shown(cx, "row-kept-19"), "landed on the row");
    // One of your own: its topic, at its row.
    click(cx, "settings-search");
    cx.simulate_input("dark");
    park(cx);
    click(cx, "found-row-theme");
    assert_eq!(view.read_with(cx, |view, _| view.place()), "yours/general");
    assert!(shown(cx, "row-theme"));
    // Picking from the sidebar leaves the search too.
    click(cx, "settings-search");
    cx.simulate_input("full access");
    park(cx);
    click(cx, "setting-general");
    assert!(!view.read_with(cx, |view, _| view.is_searching()) && shown(cx, "row-editor"));
}

// MARK: Accounts

/// The coding agents not running on a computer (PROTOCOL.md, "The coding agents' state"): Accounts
/// says the box's sentence in its words in place of their accounts, with no words of the app's in
/// front of it, OpenCode's accounts still listed. Read again, it's as the box says it then, and once they run their
/// accounts are back.
#[gpui::test]
fn the_coding_agents_down_say_the_boxs_sentence_in_its_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let words = "The coding agents keep stopping. Kuvo tries again in about 5 minutes.";
    stand_in.agents_down(words, true);
    stand_in.agents_start_works(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let page = view.read_with(cx, |view, _| view.page_words());
    assert!(!page.contains("aren’t running on") && !page.contains("isn’t running on"), "no words of the app's own: {page}");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-coding-agents-unavailable")).as_deref(), Some(words));
    assert!(shown(cx, "row-coding-agents-unavailable-try-again"));
    // The engine's accounts are still there.
    assert!(account(&view, cx, "github copilot").is_some() && account(&view, cx, "claude").is_none());
    assert!(!page.contains("couldn’t be read"), "{page}");

    // Read again: its sentence as the box says it now.
    let later = "The coding agents didn't finish starting.";
    stand_in.agents_down(later, false);
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "Accounts");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-coding-agents-unavailable")).as_deref(), Some(later));
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)), None, "its state is the page's, not a problem over it");

    assert!(!shown(cx, "row-coding-agents-unavailable-try-again"));
    // Running again: their accounts return.
    stand_in.agents_running(true);
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "Accounts");
    assert!(!shown(cx, "row-coding-agents-unavailable") && account(&view, cx, "claude").is_some());
}

#[gpui::test]
fn signing_in_in_the_browser_follows_the_box_until_it_goes_through(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let gitlab = has(&view, cx, "gitlab");
    click(cx, &format!("{gitlab}-trouble-0-button"));
    let sign_ins = at_its_row(&view, cx);
    // Its one way starts at once: the page opens, and it waits. Nothing is asked for here.
    assert!(matches!(step(&sign_ins, "account-gitlab", cx), Some(Step::Waiting { .. })));
    assert!(shown(cx, "account-row") && shown(cx, "account-row-cancel") && shown(cx, "sign-in-open") && !shown(cx, "opening-card"));
    // Started through the box, which starts it on its engine.
    let started = stand_in.seen_at("POST", "kuvo/sign-in/start");
    assert_eq!(started.iter().map(|seen| (seen.path.as_str(), seen.body.clone())).collect::<Vec<_>>(), vec![("kuvo/sign-in/start?integration=gitlab", Some(json!({ "methodID": "browser" })))]);
    assert!(stand_in.seen_at("POST", "api/integration/gitlab/connect/oauth").is_empty());
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://sign-in.stand-in.invalid/gitlab")));
    tick(cx);
    assert!(stand_in.seen_at("GET", "kuvo/sign-in/status").len() == 1, "asked how it goes");
    assert!(matches!(step(&sign_ins, "account-gitlab", cx), Some(Step::Waiting { .. })));
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    // Signed in, no longer ended, and its notice gone by itself.
    assert_eq!(step(&sign_ins, "account-gitlab", cx), None);
    let gitlab = has(&view, cx, "gitlab");
    assert!(!shown(cx, "account-row") && !shown(cx, &format!("{gitlab}-trouble-0")));
    click(cx, &format!("{gitlab}-menu"));
    assert!(shown(cx, "menu-item-Sign Out…"));
}

#[gpui::test]
fn a_device_code_is_shown_and_copied_after_signing_out(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    // Signing out is asked first, then goes to the box's route.
    let copilot = has(&view, cx, "github copilot");
    let id = copilot.trim_start_matches("row-").to_owned();
    click(cx, &format!("{copilot}-menu"));
    click(cx, "menu-item-Sign Out…");
    assert!(shown(cx, "settings-confirm"));
    assert!(acted(&stand_in, &id, "signOut").is_empty());
    click(cx, "confirm-go");
    assert_eq!(acted(&stand_in, &id, "signOut").len(), 1);
    // Signed out, it's no row: signed in to again as another provider, with its device code, as the
    // box says it apart when it starts the sign-in (the engine leaves it in its page's address,
    // which this never reads).
    assert!(!shown(cx, &copilot));
    let sign_ins = add_account(&workspace, cx, "account-github-copilot");
    click(cx, "sign-in-field-deploymentType-0");
    let copilot = "account-github-copilot";
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    assert_eq!(attempt(&sign_ins, copilot, cx).user_code.as_deref(), Some("WDJB-MJHT"));
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-user-code"));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("WDJB-MJHT"), "copied for the page");
    // OpenCode's status says only that it's pending: the code and the page stay through each check.
    for _ in 0..3 {
        tick(cx);
        assert!(matches!(step(&sign_ins, copilot, cx), Some(Step::Waiting { attempt, status: Some(status) }) if status.user_code.is_none() && status.url.is_none() && attempt.user_code.as_deref() == Some("WDJB-MJHT") && !attempt.url.is_empty()));
        assert!(shown(cx, "sign-in-user-code") && shown(cx, "sign-in-open"));
    }
    // Expired, then tried again where it was: a new sign-in, waiting with its code.
    stand_in.end_sign_ins(Ending::Expired, None);
    tick(cx);
    assert!(matches!(step(&sign_ins, copilot, cx), Some(Step::Failed(_))) && !shown(cx, "sign-in-user-code"));
    click(cx, "opening-plan-account-github-copilot");
    click(cx, "sign-in-field-deploymentType-0");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 2);
    tick(cx);
    assert!(attempt(&sign_ins, copilot, cx).user_code.as_deref() == Some("WDJB-MJHT") && shown(cx, "sign-in-user-code"));
    // Cancel gives it up on the box too.
    click(cx, "opening-plan-account-github-copilot-cancel");
    assert!(!shown(cx, "opening-card"));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/sign-in/action").last().map(|body| body["action"].clone()), Some(json!("cancel")));
}

const CODEX: &str = "agent-codex-cli";

/// Codex's sign-in in the browser, started from Accounts.
fn sign_in_to_codex(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SignIns> {
    section(workspace, cx, "Accounts");
    add_account(workspace, cx, CODEX)
}

/// Whether the field for a code is open with the keyboard in it, to paste straight in.
fn pastes_straight_in(sign_ins: &Entity<SignIns>, key: &str, cx: &mut VisualTestContext) -> bool {
    use gpui::Focusable as _;
    let sheet = sign_ins.read_with(cx, |sign_ins, _| sign_ins.sheet_of(key).cloned().expect("the sign-in"));
    shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code") && cx.update(|window, cx| sheet.read(cx).code_field().focus_handle(cx).is_focused(window))
}

/// A port on this computer no program holds now.
fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

/// The browser on this computer coming back to a sign-in's page return: what it was answered.
fn browser_comes_back(port: u16, target: &str) -> String {
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).expect("this computer listens for the page");
    socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    write!(socket, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    answer
}

/// A sign-in on another computer whose page this computer passes back (#923, #5362): only the
/// wait, with nothing to do here, and it finishes by itself when the browser comes back.
#[gpui::test]
fn a_sign_in_on_another_computer_finishes_by_itself_when_its_page_is_passed_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    none_signed_in(&stand_in);
    stand_in.set_elsewhere(true);
    let port = free_port();
    stand_in.set_sign_in_return_port(port);
    let (workspace, cx) = open(cx, stand_in.clone());
    let sign_ins = sign_in_to_codex(&workspace, cx);
    let attempt = attempt(&sign_ins, CODEX, cx);
    assert_eq!(bodies(&stand_in, "POST", "kuvo/sign-in/start").last().map(|body| body["browserReturn"].clone()), Some(json!(true)), "asked to pass its page back");
    assert_eq!(attempt.browser_return, Some(kuvo_box::accounts::BrowserReturn::Waiting));
    // It says where to finish, not that the page is still opening, and nothing opens here for it.
    let says = |cx: &mut VisualTestContext| match sign_ins.read_with(cx, |sign_ins, cx| sign_ins.now_of(CODEX, cx)) {
        Now::Browser { says, .. } => says.to_string(),
        _ => panic!("it goes on in the browser"),
    };
    assert_eq!(says(cx), "Finish in your browser");
    assert!(!shown(cx, "opening-card") && shown(cx, "sign-in-open"));
    tick(cx);
    assert_eq!(says(cx), "Finish in your browser");
    let state = format!("stand-in-{}", attempt.id);
    assert!(browser_comes_back(port, &format!("/callback?state={state}&code=synthetic")).starts_with("HTTP/1.1 200"), "the page loads");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/sign-in/return").len(), 1, "passed to the computer being signed in");
    tick(cx);
    assert!(sign_ins.read_with(cx, |sign_ins, _| sign_ins.is_in(CODEX)));
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(), "the port is let go");
}

/// Its address can be pasted instead at its own row, while this computer still waits for the page.
#[gpui::test]
fn the_address_can_be_pasted_instead_while_the_page_is_waited_for(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.accounts_are(&[Own { agent: "claude-code", label: None, who: "sam@example.com", plan: Some("Max"), ended: true }], &[]));
    stand_in.set_elsewhere(true);
    stand_in.set_sign_in_return_port(free_port());
    let (workspace, cx) = open(cx, stand_in);
    let view = section(&workspace, cx, "Accounts");
    let row = has(&view, cx, "claude");
    click(cx, &format!("{row}-trouble-0-button"));
    assert!(shown(cx, "sign-in-open") && shown(cx, "sign-in-paste-instead") && !shown(cx, "opening-card"));
    click(cx, "sign-in-paste-instead");
    let sign_ins = at_its_row(&view, cx);
    assert!(shown(cx, "opening-card") && pastes_straight_in(&sign_ins, "agent-claude-code", cx));
    assert!(!shown(cx, "sign-in-reason"), "nothing went wrong");
}

/// Where this computer can't pass the page back (another app holds its port), the field is there
/// at once, focused, saying why; the pasted address finishes it.
#[gpui::test]
fn a_sign_in_on_another_computer_opens_the_field_with_why_when_its_page_cant_be_passed_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    none_signed_in(&stand_in);
    stand_in.set_elsewhere(true);
    let busy = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = busy.local_addr().unwrap().port();
    stand_in.set_sign_in_return_port(port);
    let (workspace, cx) = open(cx, stand_in.clone());
    let sign_ins = sign_in_to_codex(&workspace, cx);
    let attempt = attempt(&sign_ins, CODEX, cx);
    assert_eq!(attempt.browser_return, Some(kuvo_box::accounts::BrowserReturn::PortBusy(port)));
    assert!(pastes_straight_in(&sign_ins, CODEX, cx) && shown(cx, "sign-in-reason"), "the field at once, with why");
    let sheet = sign_ins.read_with(cx, |sign_ins, _| sign_ins.sheet_of(CODEX).cloned().unwrap());
    assert_eq!(sheet.read_with(cx, |sheet, cx| sheet.code_field().read(cx).placeholder_text().to_owned()), "Paste the address");
    tick(cx);
    assert!(shown(cx, "sign-in-reason"), "still said after its status");
    cx.simulate_input(&format!("http://127.0.0.1:{port}/callback?state=stand-in-{}&code=synthetic", attempt.id));
    cx.simulate_keystrokes("enter");
    park(cx);
    tick(cx);
    assert!(sign_ins.read_with(cx, |sign_ins, _| sign_ins.is_in(CODEX)));
    drop(busy);
}

/// The page came back, but the computer being signed in turned it down: the field opens by
/// itself, focused, saying why.
#[gpui::test]
fn a_page_return_the_other_computer_turns_down_opens_the_field_with_why(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    none_signed_in(&stand_in);
    stand_in.set_elsewhere(true);
    let port = free_port();
    stand_in.set_sign_in_return_port(port);
    stand_in.refuse_sign_in_returns();
    let (workspace, cx) = open(cx, stand_in.clone());
    let sign_ins = sign_in_to_codex(&workspace, cx);
    let attempt = attempt(&sign_ins, CODEX, cx);
    assert!(!shown(cx, "opening-card"), "waiting first");
    assert!(browser_comes_back(port, &format!("/callback?state=stand-in-{}&code=synthetic", attempt.id)).starts_with("HTTP/1.1 400"));
    tick(cx);
    assert!(matches!(step(&sign_ins, CODEX, cx), Some(Step::Waiting { .. })));
    assert!(pastes_straight_in(&sign_ins, CODEX, cx) && shown(cx, "sign-in-reason"), "the field, with why");
}

/// An agent whose sign-in always ends on a code its page prints (Antigravity's, on another
/// computer) keeps its field at once, with nothing to say why and no waiting on a page; Claude
/// Code's, whose own page comes back to this computer there, waits like any other.
#[gpui::test]
fn a_code_sign_in_on_another_computer_keeps_its_field_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    none_signed_in(&stand_in);
    stand_in.set_elsewhere(true);
    stand_in.set_sign_in_return_port(free_port());
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Accounts");
    let sign_ins = add_account(&workspace, cx, "agent-antigravity");
    let printed = attempt(&sign_ins, "agent-antigravity", cx);
    assert_eq!(printed.mode, "code");
    assert_eq!(printed.browser_return, None, "its page doesn't come back to this computer");
    assert!(pastes_straight_in(&sign_ins, "agent-antigravity", cx) && !shown(cx, "sign-in-reason"));
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    park(cx);
    tick(cx);
    assert!(sign_ins.read_with(cx, |sign_ins, _| sign_ins.is_in("agent-antigravity")));
    click(cx, "opening-plan-agent-claude-code");
    assert_eq!(attempt(&sign_ins, "agent-claude-code", cx).browser_return, Some(kuvo_box::accounts::BrowserReturn::Waiting));
    assert!(!shown(cx, "opening-card"), "Claude Code's own page comes back here");
}

#[gpui::test]
fn a_code_pasted_back_finishes_an_agents_sign_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    none_signed_in(&stand_in);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Accounts");
    let claude = "agent-claude-code";
    let sign_ins = add_account(&workspace, cx, claude);
    assert!(pastes_straight_in(&sign_ins, claude, cx));
    let started: Vec<String> = stand_in.seen_at("POST", "kuvo/sign-in/start").into_iter().map(|seen| seen.path).collect();
    assert_eq!(started, vec!["kuvo/sign-in/start?integration=claude-code&agents=1".to_owned()], "through the box, on the agents' bridge");
    cx.simulate_input("wrong-code");
    click(cx, "sign-in-send-code");
    assert!(shown(cx, "sign-in-code-error"), "turned down, in the box's words");
    assert!(matches!(step(&sign_ins, claude, cx), Some(Step::Waiting { .. })));
    click(cx, "sign-in-code");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    park(cx);
    tick(cx);
    assert!(sign_ins.read_with(cx, |sign_ins, _| sign_ins.is_in(claude)));
}

#[gpui::test]
fn escape_closes_the_confirm(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let view = section(&workspace, cx, "Accounts");
    let copilot = has(&view, cx, "github copilot");
    click(cx, &format!("{copilot}-menu"));
    click(cx, "menu-item-Sign Out…");
    // The sidebar waits under the dimming, which covers the whole window: a section clicked there
    // isn't opened. (The press dismisses it, as Escape does, and goes no further: #5475.)
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(bounds(cx, "settings-sheet").map(|dim| (dim.origin, dim.size)), Some((gpui::Point::default(), window)));
    click(cx, "setting-general");
    assert!(!shown(cx, "settings-confirm") && !shown(cx, "row-theme"));
    click(cx, &format!("{copilot}-menu"));
    click(cx, "menu-item-Sign Out…");
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(!shown(cx, "settings-confirm"));
}

/// A maker's plan has no chip on Accounts for its card to open from: its key is asked for at its row.
#[gpui::test]
fn a_makers_plan_asks_for_its_key_at_its_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| {
        settings.more_plans();
        settings.end_key("alibaba-coding-plan");
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let row = has(&view, cx, "alibaba");
    click(cx, &format!("{row}-trouble-0-button"));
    assert!(shown(cx, "account-row") && shown(cx, "opening-card") && shown(cx, "sign-in-key"), "{}", view.read_with(cx, |view, _| view.page_words()));
    cx.simulate_input("sk-stand-in");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert!(!shown(cx, "opening-card") && !shown(cx, &format!("{row}-trouble-0-button")));
}

/// Its row says why, and Try Again starts another one there.
#[gpui::test]
fn a_sign_in_the_engine_forgot_is_given_up_after_a_while(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let gitlab = has(&view, cx, "gitlab");
    click(cx, &format!("{gitlab}-trouble-0-button"));
    let sign_ins = at_its_row(&view, cx);
    stand_in.forget_sign_ins();
    for _ in 0..9 {
        tick(cx);
    }
    assert!(matches!(step(&sign_ins, "account-gitlab", cx), Some(Step::Waiting { .. })), "a few not heard is waited through");
    tick(cx);
    assert_eq!(step(&sign_ins, "account-gitlab", cx), Some(Step::Failed("Sign-in stopped responding. Try again.".into())));
    click(cx, "account-row-go");
    assert!(matches!(step(&sign_ins, "account-gitlab", cx), Some(Step::Waiting { .. })));
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 2);
}

#[gpui::test]
fn an_added_account_can_be_renamed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let key = "row-account-claude-sam@studio.example-plan";
    let row = key.trim_start_matches("row-");
    // Rename…: the box's form, its name as it is; Escape sends nothing.
    click(cx, &format!("{key}-menu"));
    click(cx, "menu-item-Rename…");
    assert!(shown(cx, "settings-form") && shown(cx, "settings-form-label-field"));
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(acted(&stand_in, row, "rename").is_empty());
    assert!(!shown(cx, "settings-form"));
    click(cx, &format!("{key}-menu"));
    click(cx, "menu-item-Rename…");
    click(cx, "settings-form-label-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("Studio");
    park(cx);
    click(cx, "settings-form-submit");
    assert_eq!(acted(&stand_in, row, "rename").iter().map(|sent| sent["values"]["label"].clone()).collect::<Vec<_>>(), [json!("Studio")]);
    assert!(!shown(cx, "settings-form"));
    assert!(view.read_with(cx, |view, _| view.row_title(key)).is_some_and(|name| name.ends_with("Studio")));
}

/// The app's way: the box asked off the window's thread, its answers coming in later.
mod live {
    use super::*;
    use gpui::{AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Window, div};
    use kuvo::settings::Pick;

    // These tests exercise asynchronous requests on GPUI's executor. A streaming
    // transport also starts a real follow thread, whose channel wakes are outside
    // the test scheduler. Use the supported request/response path so every answer
    // is driven by that scheduler, including pages discovered during a search.
    struct RequestBox(StandIn);

    impl kuvo_box::transport::Transport for RequestBox {
        fn send(&self, request: &kuvo_box::transport::Request) -> kuvo_box::Result<kuvo_box::transport::Response> {
            kuvo_box::transport::Transport::send(&self.0, request)
        }

        fn open(&self, _: &kuvo_box::transport::Request, _: &dyn Fn(kuvo_box::transport::Closer) -> bool) -> kuvo_box::Result<kuvo_box::transport::Stream> {
            panic!("these tests use scheduler-driven requests")
        }

        fn streams(&self) -> bool { false }
        fn here(&self) -> bool { kuvo_box::transport::Transport::here(&self.0) }
        fn describe(&self) -> String { kuvo_box::transport::Transport::describe(&self.0) }
    }

    pub(super) struct Host {
        pub(super) settings: Entity<SettingsView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let sidebar = self.settings.update(cx, |settings, cx| settings.sidebar(cx));
            div().size_full().flex().child(div().w(px(272.)).h_full().child(sidebar)).child(div().flex_1().h_full().child(self.settings.clone()))
        }
    }

    /// Typed live: the search is asked once typing pauses, once for what was typed by then, and
    /// what each computer answers shows as it comes.
    #[gpui::test]
    fn a_search_is_asked_once_typing_pauses(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let stand_in = StandIn::at(Replies::Never, NOW);
        let client = BoxClient::new(RequestBox(stand_in.clone()));
        let (host, cx) = cx.add_window_view(|_, cx| {
            let settings = cx.new(|cx| SettingsView::new(client, true, cx));
            cx.subscribe(&settings, |host: &mut Host, _, pick: &Pick, cx| host.settings.update(cx, |settings, cx| settings.set_place(&pick.place, cx))).detach();
            Host { settings }
        });
        cx.simulate_resize(size(px(1280.), px(1400.)));
        host.update(cx, |host, cx| host.settings.update(cx, |settings, cx| settings.set_place("Clock", cx)));
        park(cx);
        click(cx, "settings-search");
        cx.simulate_input("full");
        park(cx);
        cx.simulate_input(" access");
        park(cx);
        let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/settings").into_iter().filter(|seen| seen.path.contains("q=")).map(|seen| seen.path).collect::<Vec<_>>();
        assert!(asked(&stand_in).is_empty(), "nothing asked while typing");
        let words = host.read_with(cx, |host, cx| host.settings.read(cx).page_words());
        assert!(words.contains("Searching…") && !shown(cx, "settings-nothing-found"), "{words}");
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        park(cx);
        assert_eq!(asked(&stand_in), vec!["kuvo/settings?q=full%20access".to_owned()]);
        assert!(shown(cx, "found-here-permissions-permissions"));
        let _ = host;
    }

    fn open_live(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Host>, &mut VisualTestContext) {
            cx.executor().allow_parking();
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            let settings = cx.new(|cx| SettingsView::new(client, true, cx));
            Host { settings }
        });
        cx.simulate_resize(size(px(1280.), px(1400.)));
        host.update(cx, |host, cx| host.settings.update(cx, |settings, cx| {
            settings.set_place("Accounts", cx);
            settings.shown(cx);
        }));
        park(cx);
        (host, cx)
    }

    /// Storage read again by itself under an open question, with more to delete than it asked
    /// about: the revision it asked from is sent, so the box refuses and nothing that wasn't said
    /// goes; asked again, it's about what's there now.
    #[gpui::test]
    fn storage_confirms_only_what_it_asked_about_when_the_page_changes_under_the_question(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        describe_storage(&stand_in, 2);
        let (host, cx) = open_live(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        view.update(cx, |view, cx| view.set_place("Storage", cx));
        park(cx);
        click(cx, OLDER_DELETE);
        assert_eq!(view.read_with(cx, |view, _| view.confirm_words()).map(|(title, ..)| title).as_deref(), Some("Delete older versions?"));
        describe_storage(&stand_in, 3);
        advance(cx, 11);
        assert_eq!(view.read_with(cx, |view, _| view.row_aside("row-older-copies")).as_deref(), Some("3 GB"), "read again under the question");
        assert!(shown(cx, "confirm-go"), "the question stays");
        click(cx, "confirm-go");
        assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("It changed since you read it."));
        click(cx, OLDER_DELETE);
        click(cx, "confirm-go");
        let sent = bodies(&stand_in, "POST", CLEAR_OLDER);
        assert_eq!(sent.len(), 2);
        assert_ne!(sent[0]["was"], sent[1]["was"], "first from the page it asked on, then from the one there now");
        assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)), None);
    }

    /// One that's picked and that an agent starts working in while the list is open isn't picked any
    /// more: the list stays open, and the others stay picked.
    #[gpui::test]
    fn a_worktree_that_starts_work_drops_out_of_whats_picked(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (section, mut page) = storage_described(Storage::Usual);
        stand_in.add_settings_section(section.clone(), page.clone());
        let (host, cx) = open_live(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        view.update(cx, |view, cx| view.set_place("Storage", cx));
        park(cx);
        let button = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.picks_open()).map(|open| open.2);
        click(cx, "row-worktrees-in-use");
        click(cx, &in_use(0));
        click(cx, &in_use(1));
        assert_eq!(button(cx).as_deref(), Some("Put 2 Away"));
        let item = &mut row_of(&mut page, "worktrees-in-use")["pick"]["items"][0];
        (item["can"], item["state"]) = (json!({ "why": "An agent works in it." }), json!("going"));
        stand_in.add_settings_section(section, page);
        advance(cx, 11);
        assert_eq!(button(cx).as_deref(), Some("Put 1 Away"));
    }

    fn advance(cx: &mut VisualTestContext, seconds: u64) {
        cx.executor().advance_clock(std::time::Duration::from_secs(seconds));
        park(cx);
    }

    #[gpui::test]
    fn try_again_on_a_settings_note_reads_the_same_tab(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (section, mut page) = kuvo::stand_in::settings::described_pages(Storage::Usual).into_iter()
            .find(|(section, _)| section["id"] == "storage").unwrap();
        page["notes"] = json!([{"tone":"warning","words":"Couldn’t check storage. Try again."}]);
        stand_in.add_settings_section(section, page);
        let (host, cx) = open_live(cx, BoxClient::new(RequestBox(stand_in.clone())));
        host.update(cx, |host, cx| host.settings.update(cx, |view, cx| view.set_place("Storage", cx)));
        park(cx);
        assert!(shown(cx, "note-storage-0"));
        assert!(shown(cx, "note-storage-0-action"), "the note needs Try Again beside it");
        describe_storage(&stand_in, 2);
        click(cx, "note-storage-0-action");
        assert!(!shown(cx, "note-storage-0"));
        assert!(shown(cx, "row-older-copies"));
    }
}

#[gpui::test]
fn a_number_with_a_question_asks_before_sending_and_cancel_sends_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"storage", "title":"Storage", "group":"System", "icon":"drive"}), json!({
        "id":"storage","title":"Storage","groups":[{"id":"copies","rows":[{
            "id":"budget","title":"Budget","kind":"number","value":2000000000,"can":true,"unit":{"name":"GiB","factor":1073741824,"decimals":2,"rounding":"nearest"},
            "confirm":{"title":"Ordinary question","body":"Generic words.","button":"Save"}
        }]}]
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "storage");
    click(cx, "row-budget-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("0.5");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Ordinary question".into(), "Generic words.".into(), "Save".into())));
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/storage").is_empty());
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/storage").is_empty());
    click(cx, "row-budget-field");
    cx.simulate_keystrokes("enter");
    park(cx);
    click(cx,"confirm-go");
    let sent = bodies(&stand_in,"PATCH","kuvo/settings/storage");
    assert_eq!(sent.len(),1);
    assert_eq!(sent[0]["value"],json!(536870912.0));
}

/// When a window of use starts over: in its box's words, or, from an older box that sends its time
/// alone, as a countdown by the same rule. One that says neither says nothing.
#[gpui::test]
fn a_usage_window_says_when_it_resets_from_an_older_box_too(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let resets = NOW + (2. * 60. + 30.) * 60_000.;
    stand_in.add_settings_section(json!({"id":"metered","title":"Metered","group":"System","icon":"sliders"}), json!({
        "id":"metered","title":"Metered","groups":[{"id":"plan","title":"Plan","rows":[{
            "id":"reads","title":"This month","kind":"meter","windows":[
                {"title":"Worded","used":0.42,"resets":resets,"resetWords":"Resets in 2h 29m"},
                {"title":"Older","used":0.42,"resets":resets},
                {"title":"Days away","used":0.42,"resets":NOW + 28. * 3_600_000.},
                {"title":"Unsaid","used":0.42}
            ]
        }]}]
    }));
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "metered");
    assert!(shown(cx, "row-reads-window-0-Resets in 2h 29m"), "the box's words as they are");
    assert!(shown(cx, "row-reads-window-1-Resets in 2h 30m"));
    assert!(shown(cx, "row-reads-window-2-Resets in 1d 4h"));
    assert!(shown(cx, "row-reads-window-3"));
}

#[gpui::test]
fn a_described_list_search_filters_items_without_sending_a_change(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"listed","title":"Listed","group":"System","icon":"archive"}), json!({
        "id":"listed","title":"Listed","groups":[{"id":"sessions","title":"Kuvo","rows":[{
            "id":"sessions","title":"Archived Sessions","kind":"list",
            "search":{"placeholder":"Search sessions…","empty":"No sessions match {query}."},
            "items":[{"id":"alpha","title":"Alpha","line":"First project","kind":"status","value":3}, {"id":"beta","title":"Beta","line":"Second project","kind":"status","value":4}]
        }]}]
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace,cx,"listed");
    assert!(shown(cx,"row-alpha") && shown(cx,"row-beta"));
    click(cx,"row-sessions-field");
    cx.simulate_input("Second");
    park(cx);
    assert!(!shown(cx,"row-alpha") && shown(cx,"row-beta"));
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("archived");
    park(cx);
    assert!(shown(cx,"row-alpha") && shown(cx,"row-beta"));
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("missing");
    park(cx);
    assert!(!shown(cx,"row-alpha") && !shown(cx,"row-beta") && shown(cx,"row-sessions-empty"));
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/listed").is_empty());
}

#[gpui::test]
fn a_rounded_unit_field_sends_nothing_untouched_and_ordinary_confirmation_has_no_attestation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"storage","title":"Storage","group":"System","icon":"drive"}), json!({
        "id":"storage","title":"Storage","groups":[{"id":"copies","rows":[{
            "id":"budget","title":"Budget","kind":"number","value":1073741831,"can":true,
            "unit":{"name":"GiB","factor":1073741824,"decimals":2,"rounding":"nearest"},
            "confirm":{"title":"Save?","body":"Keep the budget.","button":"Save"}
        }]}]
    }));
    let (workspace,cx) = open(cx,stand_in.clone());
    let view = section(&workspace,cx,"storage");
    // Return, or leaving it, as it is: nothing to save.
    click(cx,"row-budget-field");
    cx.simulate_keystrokes("enter");
    park(cx);
    click(cx,"settings-title");
    park(cx);
    assert!(view.read_with(cx, |view, _| view.confirm_words()).is_none());
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/storage").is_empty());
    click(cx,"row-budget-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("2");
    cx.simulate_keystrokes("enter");
    park(cx);
    click(cx,"confirm-go");
    let sent = bodies(&stand_in,"PATCH","kuvo/settings/storage");
    assert_eq!(sent.len(),1);
    assert_eq!(sent[0]["value"],json!(2147483648.0));
    assert!(sent[0].get("confirmed").is_none());
}

#[gpui::test]
fn a_folder_picker_browses_the_selected_computers_box_and_cancel_sends_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never,NOW);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.add_settings_section(json!({"id":"worktrees","title":"Worktrees","group":"Projects","icon":"folder"}), json!({
        "id":"worktrees","title":"Worktrees","groups":[{"id":"place","rows":[{
            "id":"place","title":"Folder","kind":"folder","value":"","can":true,
            "folder":{"choose":"Choose a Folder…","clear":"Default","prompt":"Choose","message":"Choose where worktrees go."}
        }]}]
    }));
    let (workspace,cx)=open(cx,stand_in.clone());
    section(&workspace,cx,"Permissions");
    pick(&workspace, cx, "devbox");
    section(&workspace,cx,"worktrees");
    click(cx,"row-place-browse");
    assert!(shown(cx,"settings-folder-picker"));
    assert!(!devbox.seen_at("GET","kuvo/folders").is_empty());
    assert!(stand_in.seen_at("GET","kuvo/folders").is_empty());
    click(cx,"settings-folder-cancel");
    assert!(bodies(&devbox,"PATCH","kuvo/settings/worktrees").is_empty());
    click(cx,"row-place-browse");
    click(cx,"settings-folder-2");
    click(cx,"settings-folder-parent");
    click(cx,"settings-folder-2");
    click(cx,"settings-folder-choose");
    let sent=bodies(&devbox,"PATCH","kuvo/settings/worktrees");
    assert_eq!(sent.len(),1);
    assert!(sent[0]["value"].as_str().unwrap().ends_with("/Documents"));
}

/// New Folder… in the folder chooser: the name typed in place; one the computer refuses (with a
/// separator in it, or already there) says why right there; one it makes is opened, ready for
/// Choose.
#[gpui::test]
fn new_folder_in_the_folder_chooser_makes_it_and_opens_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never,NOW);
    stand_in.add_settings_section(json!({"id":"worktrees","title":"Worktrees","group":"Projects","icon":"folder"}), json!({
        "id":"worktrees","title":"Worktrees","groups":[{"id":"place","rows":[{
            "id":"place","title":"Folder","kind":"folder","value":"","can":true,
            "folder":{"choose":"Choose a Folder…","clear":"Default","prompt":"Choose","message":"Choose where worktrees go."}
        }]}]
    }));
    let (workspace,cx)=open(cx,stand_in.clone());
    section(&workspace,cx,"worktrees");
    click(cx,"row-place-browse");
    click(cx,"settings-folder-4");
    assert!(!shown(cx,"settings-new-folder"));
    click(cx,"settings-folder-new");
    assert!(shown(cx,"settings-new-folder-name"));
    let problem = |cx: &mut VisualTestContext| shown(cx,"settings-new-folder-problem");
    cx.simulate_input("a/b");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert!(problem(cx) && shown(cx,"settings-folder-picker"), "said in place, the chooser still open");
    cx.simulate_keystrokes("secondary-a backspace");
    assert!(!problem(cx), "gone as the name changes");
    cx.simulate_input("api");
    click(cx,"settings-new-folder-make");
    assert!(problem(cx));
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("trees");
    cx.simulate_keystrokes("enter");
    park(cx);
    let asked = bodies(&stand_in,"POST","kuvo/folders");
    assert_eq!(asked.len(),3);
    assert!(asked[2]["in"].as_str().unwrap().ends_with("/Projects"));
    assert_eq!(asked[2]["name"],json!("trees"));
    assert!(!shown(cx,"settings-new-folder") && !shown(cx,"settings-folder-0"), "the new folder, empty, is open");
    click(cx,"settings-folder-choose");
    let sent=bodies(&stand_in,"PATCH","kuvo/settings/worktrees");
    assert_eq!(sent.len(),1);
    assert!(sent[0]["value"].as_str().unwrap().ends_with("/Projects/trees"));
}

#[gpui::test]
fn multiline_instructions_keep_whitespace_and_return_adds_a_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never,NOW);
    stand_in.add_settings_section(json!({"id":"worktrees","title":"New Projects","group":"Projects","icon":"branch"}),json!({
        "id":"worktrees","title":"New Projects","groups":[{"id":"instructions","rows":[{"id":"instructions","title":"Instructions","kind":"text","can":true,"value":"","lines":{"min":3,"max":8}}]}]
    }));
    let (workspace,cx)=open(cx,stand_in.clone());
    section(&workspace,cx,"worktrees");
    click(cx,"row-instructions-field");
    cx.simulate_input("  First");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Second  ");
    click(cx, "markdown-preview");
    assert!(shown(cx, "markdown-rendered"));
    click(cx, "markdown-write");
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/worktrees").is_empty());
    // Saved as it's left: a press anywhere else on the page.
    click(cx,"settings-title");
    park(cx);
    let sent=bodies(&stand_in,"PATCH","kuvo/settings/worktrees");
    assert_eq!(sent[0]["value"],json!("  First\nSecond  "));
}

#[gpui::test]
fn single_line_text_trims_whitespace_and_refreshes_canonical_value(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"git","title":"Git","group":"System","icon":"branch"}), json!({
        "id":"git","title":"Git","groups":[{"id":"prefix","rows":[{"id":"prefix","title":"Branch prefix","kind":"text","can":true,"value":"feature/","revision":"rev-1"}]}]
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "git");
    click(cx, "row-prefix-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("  release/  ");
    cx.simulate_keystrokes("enter");
    park(cx);
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/git");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["value"], json!("release/"));
    let shown_text = view.read_with(cx, |view, cx| view.field("row-prefix").unwrap().read(cx).text().to_owned());
    assert_eq!(shown_text, "release/");
}

#[gpui::test]
fn matching_list_heading_puts_search_first_without_a_duplicate_heading_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"listed","title":"Listed","group":"System","icon":"archive"}), json!({
        "id":"listed","title":"Listed","groups":[{"id":"project-kuvo","title":"Kuvo","rows":[{
            "id":"sessions","title":"Kuvo","kind":"list",
            "search":{"placeholder":"Search archived sessions","empty":"No archived session matches “{query}”."},
            "items":[{"id":"alpha","title":"Alpha","line":"Kuvo","kind":"status","value":3}]
        }]}]
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "listed");
    assert!(!shown(cx, "row-sessions-heading"));
    assert!(shown(cx, "row-sessions-field"));
    assert!(shown(cx, "row-alpha"));
}

/// Settings › This Mac is the box's page of how Kuvo stands on this computer: drawn from its
/// description, each row's title saying how it stands, with no word of a box anywhere.
/// "sleep" from any topic finds Keep this Mac awake on This Mac › Overview and lands on it; its
/// switch goes to the box (#5111).
#[gpui::test]
fn sleep_finds_keep_awake_on_this_macs_overview_and_its_switch_goes_to_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    side(&workspace, cx, Side::Yours);
    click(cx, "settings-search");
    cx.simulate_input("sleep");
    park(cx);
    assert!(settings(&workspace, cx).read_with(cx, |view, _| view.found_groups()).contains(&"This Mac › Overview".to_owned()));
    click(cx, "found-here-computer-keep-awake");
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.place()), "box//overview", "landed on the tab that has it");
    assert!(shown(cx, "row-keep-awake-switch"));
    click(cx, "row-keep-awake-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/computer");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["row"].as_str(), sent[0]["value"].as_bool()), (Some("keep-awake"), Some(false)));
}

/// What macOS doesn't allow is on the page only once it's certain, first, and only that; its button
/// opens the pane, and the line goes once it's allowed.
#[gpui::test]
fn what_macos_doesnt_allow_is_said_first_and_goes_once_its_allowed(cx: &mut TestAppContext) {
    use kuvo::stand_in::permissions::Permissions;
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_permissions(|permissions| *permissions = Permissions {
        full_disk_access: true, later: vec!["screenRecording".into()], ..Permissions::nothing_allowed()
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Computer");
    let (screen, accessibility) = ("row-allows-screenRecording", "row-allows-accessibility");
    assert!(shown(cx, screen) && shown(cx, accessibility) && !shown(cx, "row-allows-fullDiskAccess"));
    assert_eq!(bounds(cx, screen).unwrap().bottom(), bounds(cx, accessibility).unwrap().top());
    assert!(bounds(cx, accessibility).unwrap().bottom() < bounds(cx, "row-storage").unwrap().top());
    click(cx, "row-allows-screenRecording-allow");
    assert_eq!(stand_in.computer().opened_panes, ["screenRecording"]);
    assert!(shown(cx, "row-allows-screenRecording-open-again"));

    cx.deactivate_window();
    stand_in.set_permissions(|permissions| permissions.screen_recording = true);
    cx.update(|window, _| window.activate_window());
    park(cx);
    assert!(!shown(cx, screen) && shown(cx, accessibility));
    stand_in.set_permissions(|permissions| permissions.accessibility = true);
    click(cx, "settings-tab-overview");
    assert!(!shown(cx, screen) && !shown(cx, accessibility));
}

/// How a Mac is kept awake is one row: a switch, or on a Mac with a battery a choice that says when;
/// and whether your other computers may start work here is beside it.
#[gpui::test]
fn keep_awake_is_one_row_and_other_computers_may_start_work_here(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer(|computer| computer.battery = true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-keep-awake")).as_deref(), Some("Always"));
    assert!(!shown(cx, "row-awake-on-battery") && !shown(cx, "row-state") && !shown(cx, "row-devices"));
    click(cx, "row-other-computers-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/computer");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("other-computers"), json!(true)));

    // Your only computer has no other that could.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer(|computer| computer.alone = true);
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "Computer");
    assert!(shown(cx, "row-keep-awake-switch") && !shown(cx, "row-other-computers-switch"));
}

/// Storage's row says how much is free and opens the page; almost full, it says what there is to win
/// and its button opens it too.
#[gpui::test]
fn storage_says_whats_free_and_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual).into_iter().filter(|(section, _)| section["id"] == "storage") {
        stand_in.add_settings_section(section, page);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-storage")).as_deref(), Some("214 GB free"));
    stand_in.set_computer(|computer| {
        computer.disk = Some(kuvo_protocol::settings_pages::storage::Disk { free: 9_000_000_000, total: 494_000_000_000, almost_full: true });
        computer.done_with = Some(31_000_000_000);
    });
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "Computer");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-storage")).as_deref(), Some("Only 9 GB free. Worktrees you’re done with take 31 GB."));
    click(cx, "row-storage-make-room");
    assert_eq!(view.read_with(cx, |view, _| view.place()), "box//storage");
}

/// The page of a computer where no agent can work yet has the plans you use elsewhere. One signed in
/// to there stays, and says what can be done now; whatever goes wrong is said there.
#[gpui::test]
fn a_computer_no_agent_can_work_on_has_your_plans(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.set_computer(|computer| computer.idle = Some(kuvo_protocol::settings_pages::computer::NoAgent::SignedOut));
    devbox.settings(|settings| settings.accounts_are(&[], &["claude-code", "codex-cli"]));
    devbox.used_elsewhere(Some(&[("claude-code", true), ("codex-cli", true)]));
    stand_in.share_setup_lists();
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    let plans = view.read_with(cx, |view, _| view.plans().cloned()).expect("its plans");
    let keys = |cx: &mut VisualTestContext| plans.read_with(cx, |plans, cx| plans.rows(cx).into_iter().map(|row| row.key.to_string()).collect::<Vec<_>>());
    assert_eq!(keys(cx), ["agent-claude-code", "agent-codex-cli"], "those used elsewhere, and no others");
    assert!(shown(cx, "opening-plan-agent-codex-cli") && !shown(cx, "opening-plan-agent-cursor"));
    // What it asks for is beside its plan.
    click(cx, "opening-plan-agent-claude-code");
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-code"));
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").is_empty() && devbox.seen_at("POST", "kuvo/sign-in/start").len() == 1, "on devbox");
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "opening-card"));
    // Signed in: it says what comes next, on that computer, and the plans stay where they are.
    devbox.settings(|settings| settings.agents_stand(&["codex-cli"], &["claude-code"]));
    devbox.set_computer(|computer| computer.idle = None);
    plans.read_with(cx, |plans, cx| plans.list().read(cx).sign_ins().clone()).update(cx, |sign_ins, cx| sign_ins.read(cx));
    cx.run_until_parked();
    assert_eq!(keys(cx), ["agent-claude-code", "agent-codex-cli"]);
    click(cx, "computer-plans-session");
    assert_eq!(workspace.read_with(cx, |workspace, cx| (workspace.area(), workspace.landing().read(cx).runs_on().map(str::to_owned))), (Area::Sessions, Some("key_devbox".into())));
    // Its page opened again has none: agents can work there.
    click(cx, "column-settings");
    pick(&workspace, cx, "This Mac");
    pick(&workspace, cx, "devbox");
    assert!(!shown(cx, "computer-plans"));
}

/// Which plans you use elsewhere isn't known yet: their places, and never a guess. A box from before
/// it said has every plan, and a computer that isn't reached has none.
#[gpui::test]
fn a_computers_plans_wait_until_they_are_known(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer(|computer| computer.idle = Some(kuvo_protocol::settings_pages::computer::NoAgent::NotInstalled));
    stand_in.settings(|settings| settings.accounts_are(&[], &[]));
    stand_in.used_elsewhere(None);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.plans().map(|plans| plans.read(cx).rows(cx).len()));
    assert_eq!(rows(cx), Some(0));
    assert!(shown(cx, "computer-plans-waits-0"));
    // Every other plan is a press away meanwhile.
    click(cx, "computer-plans-more");
    assert!(workspace.read_with(cx, |workspace, cx| workspace.opening().is_some_and(|opening| opening.read(cx).title() == format!("Sign in on {}.", kuvo::launch::HERE))));
    workspace.update(cx, |workspace, cx| workspace.drop_opening(cx));
    // Nobody uses any elsewhere: every plan there is, as soon as the computer has heard so.
    told_late(cx, &stand_in, &[], |cx| rows(cx).is_some_and(|rows| rows > 3));
    assert!(!shown(cx, "computer-plans-waits-0"));
}

/// Another computer's page: its plans come once that computer has heard of your others' accounts,
/// even where this one knew them all along.
#[gpui::test]
fn a_new_computers_plans_come_when_it_hears_of_your_others(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.set_computer(|computer| computer.idle = Some(kuvo_protocol::settings_pages::computer::NoAgent::SignedOut));
    devbox.settings(|settings| settings.accounts_are(&[], &["claude-code", "codex-cli"]));
    devbox.used_elsewhere(None);
    stand_in.share_setup_lists();
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    let keys = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.plans().map(|plans| plans.read(cx).rows(cx).into_iter().map(|row| row.key.to_string()).collect::<Vec<_>>()));
    assert_eq!(keys(cx), Some(Vec::new()));
    told_late(cx, &devbox, &[("codex-cli", true)], |cx| keys(cx).is_some_and(|keys| !keys.is_empty()));
    assert_eq!(keys(cx), Some(vec!["agent-codex-cli".to_owned()]));
    assert!(shown(cx, "opening-plan-agent-codex-cli") && !shown(cx, "computer-plans-waits-0"));
}

/// The accounts of your other computers reach `computer` late, through what it tells whoever follows
/// Accounts there. Its page follows that only until it knows.
fn told_late(cx: &mut VisualTestContext, computer: &StandIn, used: &[(&str, bool)], mut there: impl FnMut(&mut VisualTestContext) -> bool) {
    heard(cx, "Accounts followed", |_| computer.accounts_followed());
    computer.used_elsewhere(Some(used));
    heard(cx, "its plans", |cx| there(cx));
    heard(cx, "Accounts let go of", |_| !computer.accounts_followed());
}

/// Waits for what comes over the computer's own line, on a thread of its own.
fn heard(cx: &mut VisualTestContext, what: &str, mut so: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if so(cx) { return; }
        assert!(std::time::Instant::now() < deadline, "waited too long for {what}");
        // Between two looks at the condition: the line's own thread answers meanwhile.
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// On another Mac's page, Allow… is asked of that Mac, which opens the pane on its own screen:
/// nothing opens here, and the row says what's left to do there (#5772).
#[gpui::test]
fn another_macs_allow_opens_on_that_macs_own_screen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.set_computer_name("mini-local");
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions::nothing_allowed());
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    for id in ["screenRecording", "accessibility", "fullDiskAccess"] {
        assert!(shown(cx, &format!("row-allows-{id}-allow")), "{id} isn't a dead end");
    }
    click(cx, "row-allows-fullDiskAccess-allow");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/computer/allows-fullDiskAccess/open-fullDiskAccess").len(), 1);
    assert_eq!(cx.opened_url(), None, "nothing opens on this computer");
    assert_eq!(stand_in.computer().opened_panes, ["fullDiskAccess"]);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-fullDiskAccess")).as_deref(), Some("Turn on Kuvo Helper in Full Disk Access. System Settings is open on mini-local’s screen."));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-screenRecording")).as_deref(), Some("Allow it if you want agents to see the screen."));
}

/// With nobody signed in on that Mac's screen, System Settings can't open there: each row says so and
/// where to go, with no button. Once someone is back at its screen, Allow… is offered again (#5772).
#[gpui::test]
fn with_nobody_at_that_macs_screen_a_row_says_where_to_go(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.set_computer_name("mini-local");
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { accessibility: true, ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    // (Opened a moment ago; nobody is signed in there now.)
    stand_in.set_computer(|computer| {
        computer.nobody_at_screen = true;
        computer.opened_panes = vec!["fullDiskAccess".into()];
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    for (id, pane) in [("screenRecording", "Screen Recording"), ("fullDiskAccess", "Full Disk Access")] {
        assert_eq!(view.read_with(cx, |view, _| view.row_detail(&format!("row-allows-{id}"))), Some(format!("Nobody is signed in at mini-local. Do this there or by Screen Sharing: System Settings › Privacy & Security › {pane}.")));
        assert!(!shown(cx, &format!("row-allows-{id}-allow")), "{id} has no button that can't open");
    }
    assert!(!shown(cx, "row-allows-accessibility"));

    // Back at its screen (the box forgets the earlier open once nobody was there).
    stand_in.set_computer(|computer| {
        computer.nobody_at_screen = false;
        computer.opened_panes.clear();
    });
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "Computer");
    assert!(shown(cx, "row-allows-fullDiskAccess-allow"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-fullDiskAccess")).as_deref(), Some("Allow it if you want agents to open every folder."));
}

/// The form open over the page, read for what it shows.
fn form_words(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    view.read_with(cx, |view, cx| view.form().and_then(|form| form.read(cx).checked().cloned()).map(|checked| checked.fields.into_iter().map(|each| (each.id, each.words)).collect()).unwrap_or_default())
}

/// A menu opened from a field in a sheet, as the window is made larger and smaller: the sheet
/// dims the whole window, centred in it, and the menu stays under its field.
#[gpui::test]
fn a_menu_in_a_sheet_stays_on_its_field_as_the_window_is_resized(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "agents");
    click(cx, "row-agent-reviewer");
    click(cx, "settings-form-model-menu");
    for (width, height) in [(1000., 800.), (1700., 1150.), (1100., 780.)] {
        cx.simulate_resize(size(px(width), px(height)));
        park(cx);
        let window = cx.update(|window, _| gpui::Bounds { origin: gpui::Point::default(), size: window.viewport_size() });
        assert_eq!(bounds(cx, "settings-sheet"), Some(window), "the sheet dims the whole {width}×{height} window");
        let form = bounds(cx, "settings-form").expect("its form");
        assert!((form.center().x - window.center().x).abs() < px(0.5) && (form.center().y - window.center().y).abs() <= px(4.), "the form is centred in the {width}×{height} window");
        let field = bounds(cx, "settings-form-model-menu").expect("its field");
        let menu = bounds(cx, "model-picker").expect("its menu stays open");
        // Under its field, lined up with its trailing edge (the model picker opens to the end).
        assert_eq!(menu.right(), field.right(), "lined up with its field at {width}×{height}");
        // (Its motion in starts it 4 px higher.)
        let under = menu.top() - field.bottom();
        assert!(under >= kuvo_ui::anchor::GAP - px(4.) && under <= kuvo_ui::anchor::GAP, "just under its field at {width}×{height}: {under:?} below it");
    }
    // Still the menu's: a pick goes into the form it opened from.
    click(cx, "model-row-anthropic/claude-sonnet-4-5");
    assert!(!shown(cx, "model-picker") && shown(cx, "settings-form"));
}

/// Your subagents are a page behind Sessions' row for them, with its way back; one opens its form,
/// whole, and a change to it is sent with what it didn't change.
#[gpui::test]
fn subagents_are_a_page_behind_sessions_and_changed_in_their_form(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    assert!(!shown(cx, "setting-subagents"), "no topic of its own");
    click(cx, "setting-agents");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-subagents")).as_deref(), Some("docs-writer, reviewer, security-auditor"));
    click(cx, "row-subagents");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Subagents"));
    for row in ["row-agent-docs-writer", "row-agent-reviewer", "row-agent-security-auditor"] {
        assert!(shown(cx, row), "{row}");
    }
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-agent-reviewer")).as_deref(), Some("Reviews a change and says what's wrong, without fixing it."));

    click(cx, "row-agent-reviewer");
    assert!(view.read_with(cx, |view, cx| view.form().unwrap().read(cx).is_ready()));
    // (Rules it had from before there was this choice stay, until something else is picked.)
    let (model, may) = (bounds(cx, "settings-form-model").unwrap(), bounds(cx, "settings-form-may").unwrap());
    assert!(model.top() == may.top() && model.right() < may.left(), "the two short choices share a line");
    click(cx, "settings-form-model-menu");
    click(cx, "model-rail-anthropic");
    click(cx, "model-row-anthropic/claude-sonnet-4-5");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/settings/agents/agent-reviewer/edit");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["values"]["model"].clone(), sent[0]["values"]["may"].clone()), (json!("anthropic/claude-sonnet-4-5"), json!("own")));
    assert!(!shown(cx, "settings-form"), "done: the sheet closes");

    click(cx, "settings-back");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Sessions"));
    assert!(shown(cx, "row-new-model"));
}

#[gpui::test]
fn a_new_subagent_is_made_from_its_form_and_one_is_deleted_from_its_own_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    click(cx, "row-agents-new-subagent");
    click(cx, "settings-form-name-field");
    cx.simulate_input("Bug Hunter");
    click(cx, "settings-form-system-field");
    cx.simulate_input("Look for bugs; change nothing.");
    assert!(!shown(cx, "settings-form-delete"), "there's nothing to delete yet");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/settings/agents/agents/add");
    assert_eq!((sent[0]["values"]["name"].clone(), sent[0]["values"]["system"].clone()), (json!("Bug Hunter"), json!("Look for bugs; change nothing.")));
    assert!(shown(cx, "row-agent-Bug Hunter"));

    // Cancelled, the form is still there with what was typed.
    click(cx, "row-agent-docs-writer");
    click(cx, "settings-form-description-field");
    cx.simulate_input("Hm. ");
    click(cx, "settings-form-delete");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Delete docs-writer?".into(), "It goes from every computer.".into(), "Delete".into())));
    click(cx, "confirm-cancel");
    assert!(shown(cx, "settings-form") && shown(cx, "row-agent-docs-writer"));
    assert!(view.read_with(cx, |view, cx| view.form().unwrap().read(cx).values(cx)["description"].as_str().is_some_and(|text| text.contains("Hm."))));
    click(cx, "settings-form-delete");
    click(cx, "confirm-go");
    assert!(!shown(cx, "settings-form") && !shown(cx, "row-agent-docs-writer"));
    assert!(shown(cx, "row-agent-reviewer") && shown(cx, "row-agent-security-auditor"), "the rest stay");
}

#[gpui::test]
fn what_claude_code_alone_has_is_used_here_too_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-claude-code")).as_deref(), Some("1 more in Claude Code on this Mac"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-claude-code")).as_deref(), Some("Test Writer"));
    click(cx, "row-claude-code-use-here-too");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/agents/claude-code/import").len(), 1);
    assert!(!shown(cx, "row-claude-code") && shown(cx, "row-agent-test-writer"));
}

// MARK: Vault (`settings.vault`): a computer's vault, drawn from the box's description alone. No
// value is ever on the page: one is shown only when Show is pressed, after Touch ID or the Mac's
// password, read through the vault's own route, and gone with the sheet; a check is sent each value
// masked. What lets something use what's yours more asks first too; taking access away doesn't.

/// The stand-in's vault item named `title`, by its row's id.
fn vault_item(title: &str) -> String {
    let page = kuvo::stand_in::settings::vault::Vault::default().page();
    let items = page["groups"].as_array().unwrap().iter().flat_map(|group| group["rows"].as_array().unwrap().iter()).find(|row| row["id"] == json!("items")).unwrap()["items"].clone();
    items.as_array().unwrap().iter().find(|item| item["title"] == json!(title)).unwrap()["id"].as_str().unwrap().to_owned()
}

/// The text in a form's field, as it's drawn there now.
fn form_text(view: &Entity<SettingsView>, cx: &mut VisualTestContext, field: &str) -> Option<String> {
    view.read_with(cx, |view, cx| view.form().map(|form| form.read(cx).values(cx)).and_then(|values| values.get(field).and_then(|value| value.as_str()).map(str::to_owned)))
}

/// Touch ID or the Mac's password, as a test answers it (`it_is_you`): each ask's reason, kept.
fn confirming(cx: &mut TestAppContext, it_is_you: bool) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = asked.clone();
    cx.update(|cx| {
        cx.set_global(kuvo::confirm_you::ConfirmYou(std::sync::Arc::new(move |reason: &str| {
            kept.lock().unwrap().push(reason.to_owned());
            it_is_you
        })))
    });
    asked
}

/// The check before a saved value is shown (a stand-in, never a real prompt), answering
/// `answer`: each ask's reason, kept.
fn seeing(cx: &mut TestAppContext, answer: kuvo::confirm_you::Answer) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = asked.clone();
    cx.update(|cx| {
        cx.set_global(kuvo::confirm_you::SeeValues::new(move |reason: &str| {
            kept.lock().unwrap().push(reason.to_owned());
            answer
        }, std::time::Instant::now))
    });
    asked
}

/// The actions sent to the stand-in's vault, in order.
fn vault_sent(stand_in: &StandIn) -> Vec<String> {
    stand_in.with_vault(|vault| vault.sent.iter().map(|(_, action, _)| action.clone()).collect())
}

#[gpui::test]
fn a_computers_vault_lists_what_waits_its_items_and_activity_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Vault"));
    // What an agent waits for, its answers as buttons. Always Allow lets it use the item from now
    // on, which asks Touch ID or the computer's password first: where this app can't (as in this
    // test, with no way to ask), it's there, can't be pressed, and says why.
    let asks = view.read_with(cx, |view, _| view.page_rows().into_iter().filter(|key| key.starts_with("row-ask-")).collect::<Vec<_>>());
    assert_eq!(asks.len(), 2);
    assert!(shown(cx, &format!("{}-allow-once", asks[0])) && shown(cx, &format!("{}-always-allow", asks[0])));
    let check = if cfg!(target_os = "macos") { "Touch ID or your computer’s password" } else { "your computer’s password" };
    assert_eq!(view.read_with(cx, |view, _| view.row_why(&asks[0])).as_deref(), Some(format!("Always Allow needs {check}, which this app can’t ask for here yet.").as_str()));
    click(cx, &format!("{}-always-allow", asks[0]));
    assert!(vault_sent(&stand_in).is_empty(), "Always Allow sends nothing from here");
    click(cx, &format!("{}-allow-once", asks[0]));
    assert_eq!(vault_sent(&stand_in), vec!["once".to_owned()]);
    assert!(!shown(cx, &asks[0]), "answered: gone from the page");
    // Website Sign-ins, each saying who can use it; a badge only for what's set apart.
    let github = vault_item("GitHub");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail(&format!("row-{github}"))).as_deref(), Some("Sign-in · octo@example.com · github.com · My bots, Scout"));
    assert!(!shown(cx, &format!("row-{github}-badge")) && shown(cx, &format!("row-{github}-menu")));
    assert!(shown(cx, "row-item-v_vercel0001-badge"), "Paused is set apart");
    assert!(shown(cx, "row-pause-switch") && shown(cx, "row-paused-bot_ranger-let-go-on"));
}

/// A damaged Vault is said in one card in place of its items (never an empty list, nor Add), and
/// Rebuild asks first with what stays unavailable. It fails: said, with the card still there.
#[gpui::test]
fn a_damaged_vault_is_rebuilt_after_a_question(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.damage("failed"));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    assert_eq!(view.read_with(cx, |view, _| view.page_rows()), vec!["row-vault-damaged".to_owned()]);
    click(cx, "row-vault-damaged-rebuild");
    let (title, body, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("asked first");
    assert_eq!((title.as_str(), button.as_str()), ("Rebuild the Vault on this Mac?", "Rebuild"));
    assert_eq!(body, "Kuvo will set the damaged file aside and rebuild your Vault, leaving 2 items unavailable here.");
    assert!(view.read_with(cx, |view, _| view.confirm_is_calm()), "nothing is deleted: not red");
    click(cx, "confirm-cancel");
    assert!(vault_sent(&stand_in).is_empty());
    click(cx, "row-vault-damaged-rebuild");
    click(cx, "confirm-go");
    assert_eq!(vault_sent(&stand_in), vec!["rebuild".to_owned()]);
    assert!(shown(cx, "row-vault-damaged-rebuild"), "it can be tried again");
    stand_in.with_vault(|vault| vault.rebuild_fails = false);
    click(cx, "row-vault-damaged-rebuild");
    click(cx, "confirm-go");
    assert!(!shown(cx, "row-vault-damaged") && shown(cx, &format!("row-{}", vault_item("GitHub"))), "its items are back");
}

/// What can't be rebuilt from here offers no Rebuild; where waiting helps, Try Again reads it anew.
#[gpui::test]
fn a_damaged_vault_offers_only_what_helps_now(cx: &mut TestAppContext) {
    for (state, again) in [("waits", true), ("asleep", true), ("elsewhere", true), ("updating", true), ("unchecked", true), ("never", false)] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.show_vault();
        stand_in.with_vault(|vault| vault.damage(state));
        let (workspace, cx) = open(cx, stand_in.clone());
        section(&workspace, cx, "vault");
        assert!(shown(cx, "row-vault-damaged") && !shown(cx, "row-vault-damaged-rebuild"), "{state}");
        assert_eq!(shown(cx, "row-vault-damaged-try-again"), again, "{state}");
        if again {
            stand_in.with_vault(|vault| vault.damage("none"));
            click(cx, "row-vault-damaged-try-again");
            park(cx);
            assert!(shown(cx, "row-vault-damaged-rebuild"), "{state}");
        }
        assert!(vault_sent(&stand_in).is_empty());
    }
}

/// An integration token's row opens its own sheet over the Vault page, never Integrations: the
/// token for that integration on that computer, read only on Show and gone on Hide, with nothing to
/// change it there. Another computer's token, and a sign-in, have nothing to read, and say why.
#[gpui::test]
fn an_integration_tokens_row_shows_its_token_in_the_vault(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.token_sheets(Some("here-key")));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(4000.)));
    let view = section(&workspace, cx, "vault");
    let reads = || stand_in.with_vault(|vault| vault.shown.clone());
    let token = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.form().expect("its sheet").read(cx).values(cx)["token"].clone());
    let area = workspace.read_with(cx, |workspace, _| workspace.area());
    click(cx, "row-integration-github-here-key");
    assert!(shown(cx, "settings-form") && workspace.read_with(cx, |workspace, _| workspace.area()) == area, "over the Vault page");
    assert!(reads().is_empty() && token(cx) == json!(""), "nothing read as it opens");
    assert!(!shown(cx, "settings-form-submit") && !shown(cx, "settings-form-refused"), "only looked at");
    click(cx, "settings-form-token-show");
    assert_eq!(reads(), ["v_github0000"]);
    assert_eq!(token(cx), json!("stand-in-token-github0000"));
    // Hidden: gone from the sheet, and read again when it's shown again.
    click(cx, "settings-form-token-show");
    assert_eq!(token(cx), json!(""));
    click(cx, "settings-form-token-show");
    assert_eq!(reads().len(), 2);
    click(cx, "settings-form-cancel");
    assert!(!shown(cx, "settings-form"));
    // hetzner's token for the same integration, Linear's sign-in: nothing to read from here.
    for row in ["row-integration-github-hetzner-key", "row-integration-linear-here-key"] {
        click(cx, row);
        assert!(shown(cx, "settings-form") && !shown(cx, "settings-form-token-show"), "{row}");
        assert_eq!(token(cx), json!(""), "nothing of the last one's");
        click(cx, "settings-form-cancel");
    }
    assert_eq!(reads().len(), 2);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), area);
    assert!(vault_sent(&stand_in).is_empty(), "nothing sent to the vault");
}

/// Another computer picked while a token shows: its sheet goes with the page it was opened on, and
/// the other computer's page shows no token here. (A late answer: `settings_elsewhere`.)
#[gpui::test]
fn a_shown_token_goes_when_another_computer_is_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.token_sheets(Some("here-key")));
    devbox.show_vault();
    devbox.with_vault(|vault| vault.token_sheets(None));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(4000.)));
    let view = section(&workspace, cx, "vault");
    click(cx, "row-integration-github-here-key");
    click(cx, "settings-form-token-show");
    let sheet = view.read_with(cx, |view, _| view.form().expect("its sheet").downgrade());
    // (The sheet is over the whole window: the list of computers behind it can't be pressed. Back, or
    // a link to another computer's settings, still turns the page.)
    let place = view.read_with(cx, |view, _| view.place());
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "settings-form") && view.read_with(cx, |view, _| view.place()) == place);
    view.update(cx, |view, cx| view.set_place("box/key_devbox/overview", cx));
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert!(!shown(cx, "settings-form") && view.read_with(cx, |view, _| view.form().is_none()));
    assert!(sheet.upgrade().is_none(), "the sheet, and the token in it, are gone");
    assert!(!shown(cx,"settings-tab-vault"));
    // A legacy link also opens the one shared topic on the window’s computer.
    view.update(cx, |view, cx| view.set_place("box/key_devbox/vault", cx));
    park(cx);
    assert_eq!(view.read_with(cx,|view,_|view.place()),"yours/vault");
    assert!(!shown(cx,"settings-form"));
    assert!(devbox.seen_at("GET","kuvo/settings/tabs/vault").is_empty());
    assert!(devbox.with_vault(|vault| vault.shown.is_empty()), "no value is asked of another computer");
    assert_eq!(stand_in.with_vault(|vault| vault.shown.len()), 1);
}

/// A token shown while its tab is read again stays as long
/// as its row keeps the same token, and its sheet goes once the row is signed out elsewhere or keeps
/// another. A sheet with nothing to show goes with its row too.
#[gpui::test]
fn a_shown_token_goes_once_the_page_read_again_no_longer_keeps_it(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    const KEPT: &str = "integration-github-here-key";
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.token_sheets(Some("here-key")));
    let client = BoxClient::new(stand_in.clone());
    let (host, cx) = cx.add_window_view(move |_, cx| live::Host {
        settings: cx.new(|cx| SettingsView::new(client, false, cx)),
    });
    cx.simulate_resize(size(px(1280.), px(4000.)));
    let view = host.read_with(cx, |host, _| host.settings.clone());
    let read_again = |cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| view.shown(cx));
        park(cx);
    };
    let token = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.form().map(|form| form.read(cx).values(cx)["token"].clone()));
    let show = |cx: &mut VisualTestContext| {
        click(cx, &format!("row-{KEPT}"));
        click(cx, "settings-form-token-show");
    };
    view.update(cx, |view, cx| view.set_place("box//vault", cx));
    read_again(cx);
    show(cx);
    assert_eq!(token(cx), Some(json!("stand-in-token-github0000")));
    // Another computer's signed out: this one's row is as it was.
    stand_in.with_vault(|vault| vault.token_signed_out("integration-sentry-lokum-key"));
    read_again(cx);
    assert!(!shown(cx, "row-integration-sentry-lokum-key"));
    assert_eq!(token(cx), Some(json!("stand-in-token-github0000")));
    // Rotated in place. Only the form revision changes.
    stand_in.with_vault(|vault| vault.token_kept_as(KEPT, "v_github0000"));
    read_again(cx);
    assert!(token(cx).is_none() && !shown(cx, "settings-form"));
    show(cx);
    assert!(token(cx).is_some());
    // Kept as another now.
    stand_in.with_vault(|vault| vault.token_kept_as(KEPT, "v_another000"));
    read_again(cx);
    assert!(token(cx).is_none() && !shown(cx, "settings-form"));
    show(cx);
    assert_eq!(token(cx), Some(json!("stand-in-token-another000")));
    // Signed out elsewhere.
    stand_in.with_vault(|vault| vault.token_signed_out(KEPT));
    read_again(cx);
    assert!(token(cx).is_none() && !shown(cx, "settings-form"));
    click(cx, "row-integration-github-hetzner-key");
    assert!(shown(cx, "settings-form"));
    stand_in.with_vault(|vault| vault.token_signed_out("integration-github-hetzner-key"));
    read_again(cx);
    assert!(!shown(cx, "settings-form"));
}

/// Touch ID (or the computer's password) asked for and not given: the token isn't read.
#[gpui::test]
fn a_token_isnt_read_unless_its_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.token_sheets(Some("here-key")));
    let asked = seeing(cx, kuvo::confirm_you::Answer::No);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(4000.)));
    section(&workspace, cx, "vault");
    click(cx, "row-integration-github-here-key");
    click(cx, "settings-form-token-show");
    assert_eq!(*asked.lock().unwrap(), ["show the token for GitHub"]);
    assert!(stand_in.with_vault(|vault| vault.shown.is_empty()));
}

/// The Vault lists each integration's token on each computer that keeps it, in the box's words: the
/// integration's name and picture, the computer's name, the value hidden, and nothing to change or
/// delete it there. From a box whose rows have no sheet of their own yet, a row opens that
/// integration's sheet in Integrations, where it's managed (#5638).
#[gpui::test]
fn the_vault_lists_integration_tokens_and_each_opens_its_integration(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    // (GitHub is added in Integrations, across This Mac, Studio Mini and hetzner.)
    stand_in.marketplace_sample(kuvo::stand_in::marketplace::Sample::InUse);
    stand_in.marketplace_fleet(kuvo::stand_in::marketplace::Layout::Three);
    let (workspace, cx) = open(cx, stand_in.clone());
    // (Tall enough that the whole page is drawn: it's below the sign-ins and keys.)
    cx.simulate_resize(size(px(1280.), px(4000.)));
    let view = section(&workspace, cx, "vault");
    // (In the Items card, after its own line: #5799.)
    let rows = view.read_with(cx, |view, _| view.page_rows().into_iter().filter(|key| key.starts_with("row-integration-") && key != "row-integration-tokens").collect::<Vec<_>>());
    assert_eq!(rows, ["row-integration-github-here-key", "row-integration-github-hetzner-key", "row-integration-linear-here-key", "row-integration-sentry-lokum-key"]);
    let on_hetzner = "row-integration-github-hetzner-key";
    assert_eq!(view.read_with(cx, |view, _| view.row_detail(on_hetzner)).as_deref(), Some("hetzner · Token ••••••••"));
    assert!(shown(cx, &format!("{on_hetzner}-badge")));
    assert!(!shown(cx, &format!("{on_hetzner}-menu")), "nothing to change or delete it in the Vault");
    park(cx);
    assert!(shown(cx, &format!("{on_hetzner}-logo")), "GitHub's picture, as Integrations draws it");
    // (Pressed whole, as a row that opens a page is.)
    click(cx, on_hetzner);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
    let sheet = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_words()).expect("its sheet in Integrations");
    assert_eq!(sheet.name, "GitHub");
    // The sheet is for hetzner's token: its row is marked, with every one of its actions on it,
    // and nothing is ticked (#5638).
    let focused: Vec<&str> = sheet.rows.iter().filter(|row| row.focus).map(|row| row.computer.as_str()).collect();
    assert_eq!(focused, ["hetzner-key"]);
    assert!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_ticks()).is_empty(), "nothing ticked");
    assert!(!shown(cx, "market-token-field"), "no token pasted for computers picked");
    let hetzner = sheet.rows.iter().find(|row| row.focus).unwrap();
    assert!(!hetzner.actions.is_empty());
    let ids = workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).sheet_row_action_ids("hetzner-key"));
    for id in ids {
        assert!(shown(cx, &format!("market-signin-hetzner-key-{id}")), "{id} on hetzner's row");
    }
    assert!(vault_sent(&stand_in).is_empty(), "nothing sent to the vault");
}

/// Opened from a Vault row whose computer is low in a long sheet (eight computers: more rows than
/// the sheet shows), the sheet scrolls so that computer's row is in view, its action on it (#5638).
#[gpui::test]
fn the_page_opened_from_a_vault_row_scrolls_to_its_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.marketplace_sample(kuvo::stand_in::marketplace::Sample::InUse);
    stand_in.marketplace_fleet(kuvo::stand_in::marketplace::Layout::Eight);
    // (Refused, each row says why on a second line: more than the sheet shows.)
    for computer in ["mini-local-key", "lokum-tailscale-key", "hetzner-key", "studio-key", "build-1-key", "build-2-key", "air-key"] {
        stand_in.marketplace_sign_in_refused("sentry", computer);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    // (As its row in the Vault opens it: the first test clicks one. The window is shorter than the page.)
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(520.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.marketplace().update(cx, |view, cx| view.open_integration("sentry", Some("air-key"), window, cx));
        workspace.show_area(Area::Marketplace, window, cx);
    });
    park(cx);
    let body = bounds(cx, "market-page-scroll").expect("Sentry's page");
    let first = bounds(cx, "market-signins-row-here-key").expect("this computer's row");
    let row = bounds(cx, "market-signins-row-air-key").expect("air's row");
    assert!(first.top() < body.top(), "the page is scrolled: its first row {first:?} is above its view {body:?}");
    assert!(row.top() >= body.top() && row.bottom() <= body.bottom(), "air's row {row:?} in the page's view {body:?}");
    assert!(shown(cx, "market-signin-air-key-try-again"), "its Try Again on it");
}

/// On a Mac, Always Allow asks Touch ID or the Mac's password after its confirmation, and goes only
/// once it's you; and every settings request says the app asks (`x-kuvo-confirms-you`).
#[gpui::test]
fn always_allow_asks_its_you_first_and_goes_only_then(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let asked = confirming(cx, false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    let ask = view.read_with(cx, |view, _| view.page_rows().into_iter().find(|key| key.starts_with("row-ask-")).unwrap());
    assert!(view.read_with(cx, |view, _| view.row_why(&ask)).is_none());
    click(cx, &format!("{ask}-always-allow"));
    click(cx, "confirm-go");
    // Not you: nothing sent, and said.
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert!(vault_sent(&stand_in).is_empty());
    assert!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).is_some_and(|said| said.contains("wasn’t confirmed")));
    // You: sent.
    cx.update(|_, cx| cx.set_global(kuvo::confirm_you::ConfirmYou(std::sync::Arc::new(|_: &str| true))));
    click(cx, &format!("{ask}-always-allow"));
    click(cx, "confirm-go");
    assert_eq!(vault_sent(&stand_in), vec!["always".to_owned()]);
}

#[gpui::test]
fn add_item_checks_what_is_typed_without_the_value_and_sends_it_only_to_add_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    click(cx, "row-items-add-add-sign-in");
    assert!(shown(cx, "settings-form"));
    assert!(shown(cx, "settings-form-password") && !shown(cx, "settings-form-value") && !shown(cx, "settings-form-file"));
    click(cx, "settings-form-name-field");
    cx.simulate_input("Linear");
    click(cx, "settings-form-site-field");
    cx.simulate_input("linear.app");
    click(cx, "settings-form-password-field");
    cx.simulate_input("abc");
    assert!(form_words(&view, cx).contains(&("password".into(), "A value needs at least 4 characters, so Kuvo can hide it in what commands print.".into())));
    cx.simulate_input("-much-longer");
    // Every check was sent the password as dots, never the password.
    let checked = stand_in.with_vault(|vault| vault.checked.clone());
    assert!(!checked.is_empty());
    for values in &checked {
        let sent = values["password"].as_str().unwrap_or_default();
        assert!(sent.chars().all(|letter| letter == '•'), "a check carried {sent:?}");
    }
    assert!(checked.iter().any(|values| values["password"] == json!("•".repeat("abc-much-longer".len()))));
    click(cx, "settings-form-submit");
    let sent = stand_in.with_vault(|vault| vault.sent.clone());
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].0.as_str(), sent[0].1.as_str()), ("items", "add"));
    assert_eq!(sent[0].2["password"], json!("abc-much-longer"));
    assert!(!shown(cx, "settings-form"), "done: the sheet closes");
}

/// Where this computer has no check of its own (Linux, a Windows PC without Windows Hello), Show
/// reads what a secret keeps, asking nothing; what's typed shows as typed.
#[gpui::test]
fn a_kept_value_shows_where_this_computer_has_no_check(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    let github = vault_item("GitHub");
    let id = github.trim_start_matches("item-").to_owned();
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Edit…");
    click(cx, "settings-form-password-show");
    assert_eq!(stand_in.with_vault(|vault| vault.shown.clone()), vec![id.clone()]);
    assert_eq!(form_text(&view, cx, "password"), Some(kuvo::stand_in::settings::vault::made_up(&id, "password")));
}

/// On a Mac, Show asks Touch ID or the Mac's password, then reads what's kept through the vault's
/// own route; the value lives in its field alone, and goes with the sheet as the page is left.
#[gpui::test]
fn a_kept_value_shows_after_its_you_and_goes_with_the_sheet(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let asked = seeing(cx, kuvo::confirm_you::Answer::Yes);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    let github = vault_item("GitHub");
    let id = github.trim_start_matches("item-").to_owned();
    let secret = kuvo::stand_in::settings::vault::made_up(&id, "password");
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Edit…");
    assert_eq!(form_text(&view, cx, "password").as_deref(), Some(""));
    assert!(stand_in.with_vault(|vault| vault.shown.is_empty()), "nothing read as it opens");
    click(cx, "settings-form-password-show");
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert_eq!(stand_in.with_vault(|vault| vault.shown.clone()), vec![id.clone()]);
    assert_eq!(form_text(&view, cx, "password").as_deref(), Some(secret.as_str()));
    // Another section while it's open (Back, from the keyboard: the dimmed sidebar takes no press):
    // the sheet and its value are gone; opened again, empty, nothing read.
    cx.simulate_keystrokes("secondary-[");
    park(cx);
    assert!(view.read_with(cx, |view, _| view.form().is_none()));
    section(&workspace, cx, "vault");
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Edit…");
    assert_eq!(form_text(&view, cx, "password").as_deref(), Some(""));
    assert_eq!(stand_in.with_vault(|vault| vault.shown.len()), 1);
    assert!(vault_sent(&stand_in).is_empty());
}

/// Where this app can't make sure it's you, taking access away is still done here, asking nothing;
/// and should it be offered more (the stand-in's page is the one an app that asks gets; the box
/// itself offers such an app no more), the app sends nothing and says so.
#[gpui::test]
fn who_can_use_it_is_only_taken_away_where_this_app_cant_make_sure_its_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    let github = vault_item("GitHub");
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Who Can Use It…");
    // (Scout uses it on its own: No takes that away.)
    click(cx, "settings-form-bot-bot_scout-no");
    assert_eq!(view.read_with(cx, |view, cx| view.form().unwrap().read(cx).values(cx)["bot-bot_scout"].clone()), json!("no"));
    click(cx, "settings-form-submit");
    let sent = stand_in.with_vault(|vault| vault.sent.clone());
    assert_eq!((sent.len(), sent[0].1.as_str(), sent[0].2["bot-bot_scout"].clone()), (1, "who", json!("no")));
    assert!(!shown(cx, "settings-form"), "done: the sheet closes");
    // Letting another bot use it: nothing's sent, the sheet stays open, and says why.
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Who Can Use It…");
    click(cx, "settings-form-add-bot-bot_ranger");
    click(cx, "settings-form-submit");
    assert_eq!(vault_sent(&stand_in).len(), 1);
    assert!(shown(cx, "settings-form"));
    assert_eq!(view.read_with(cx, |view, cx| view.form().and_then(|form| form.read(cx).refused().map(str::to_owned))).as_deref(), Some("It wasn’t confirmed, so nothing was done."));
}

/// On a Mac: taking access away asks nothing; letting a bot use it asks Touch ID or the Mac's
/// password first, and goes only once it's you.
#[gpui::test]
fn who_can_use_it_asks_its_you_only_to_let_it_be_used_more(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let asked = confirming(cx, true);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "vault");
    let github = vault_item("GitHub");
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Who Can Use It…");
    click(cx, "settings-form-bot-bot_scout-ask");
    click(cx, "settings-form-submit");
    assert!(asked.lock().unwrap().is_empty(), "less: nothing asked");
    let sent = stand_in.with_vault(|vault| vault.sent.clone());
    assert_eq!((sent[0].1.as_str(), sent[0].2["bot-bot_scout"].clone()), ("who", json!("ask")));
    click(cx, &format!("row-{github}-menu"));
    click(cx, "menu-item-Who Can Use It…");
    click(cx, "settings-form-add-bot-bot_ranger");
    click(cx, "settings-form-submit");
    assert_eq!(asked.lock().unwrap().len(), 1, "more: asked first");
    let sent = stand_in.with_vault(|vault| vault.sent.clone());
    assert_eq!(sent[1].2["add-bot"], json!("bot_ranger"));
}

/// A vault of a thousand sign-ins (#966: "I have 900 passwords"): its search finds one by its site
/// or its username, and a keystroke only picks among the rows built as the page was read.
#[gpui::test]
fn a_thousand_sign_ins_are_searched_by_site_and_username_without_being_built_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.with_sign_ins(1000));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.page_rows().into_iter().filter(|key| key.starts_with("row-item-v_many")).collect::<Vec<_>>());
    assert_eq!(rows(cx).len(), 1000);
    let built = view.read_with(cx, |view, _| view.list_rows_built());
    click(cx, "row-items-field");
    cx.simulate_input("site-512.");
    assert_eq!(rows(cx), ["row-item-v_many00512"]);
    for _ in 0.."site-512.".len() {
        cx.simulate_keystrokes("backspace");
    }
    cx.simulate_input("USER7@");
    assert_eq!(rows(cx), ["row-item-v_many00007"], "by username, whatever its case");
    cx.simulate_input("nobody");
    assert!(rows(cx).is_empty() && shown(cx, "row-items-empty"));
    assert_eq!(view.read_with(cx, |view, _| view.list_rows_built()), built, "typing built no row again");
    // (The SSH keys aren't searched by the sign-ins' search.)
    assert!(shown(cx, "row-item-v_deploy0001"));
}

/// An SSH key pasted is checked through the vault's own route as it is, line breaks and all: one
/// with a passphrase is refused plainly and can't be added; a good one says what it is and goes.
#[gpui::test]
fn a_pasted_ssh_key_is_checked_as_pasted_and_one_with_a_passphrase_is_refused(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    click(cx, "row-ssh-keys-add-add-ssh-key");
    let form = view.read_with(cx, |view, _| view.form().cloned()).expect("its sheet");
    let locked = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHI\naes256-ctr\n-----END OPENSSH PRIVATE KEY-----\n";
    form.update(cx, |form, cx| {
        form.set_text("name", "Deploy", cx);
        form.set_text("private_key", locked, cx);
    });
    park(cx);
    assert_eq!(form.read_with(cx, |form, _| form.key_words()), ["This key has a passphrase: Kuvo's agent uses keys without one (ssh-keygen -p takes it off a copy)."]);
    assert!(!form.read_with(cx, |form, _| form.is_ready()));
    click(cx, "settings-form-submit");
    assert!(stand_in.with_vault(|vault| vault.sent.is_empty()), "refused: nothing added");
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ\nAAAAMwAAAAtzc2gtZWQyNTUxOQ\n-----END OPENSSH PRIVATE KEY-----\n";
    form.update(cx, |form, cx| form.set_text("private_key", key, cx));
    park(cx);
    assert_eq!(form.read_with(cx, |form, _| form.key_words()), ["Ed25519 key (256 bits) · SHA256:q3TnV0gYb8m1kJ2pWcZr7QxLs4dEo9fUa0Nv5Lm0"]);
    assert_eq!(stand_in.with_vault(|vault| vault.keys_checked.last().cloned()).as_deref(), Some(key), "checked exactly as pasted");
    click(cx, "settings-form-submit");
    let sent = stand_in.with_vault(|vault| vault.sent.clone());
    assert_eq!((sent[0].0.as_str(), sent[0].1.as_str(), sent[0].2["private_key"].clone()), ("ssh-keys", "add", json!(key)));
    // Made by Kuvo instead: nothing to paste, nothing checked.
    click(cx, "row-ssh-keys-add-add-ssh-key");
    let checks = stand_in.with_vault(|vault| vault.keys_checked.len());
    let form = view.read_with(cx, |view, _| view.form().cloned()).expect("its sheet");
    form.update(cx, |form, cx| {
        form.set_text("name", "Made", cx);
        form.pick("keySource", json!("generate"), cx);
    });
    park(cx);
    assert!(!shown(cx, "settings-form-private_key") && form.read_with(cx, |form, _| form.is_ready()));
    assert_eq!(stand_in.with_vault(|vault| vault.keys_checked.len()), checks);
}

/// A key's public half is shown in its sheet in type, with Copy beside it.
#[gpui::test]
fn an_ssh_keys_public_key_is_shown_with_copy(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "vault");
    click(cx, "row-item-v_deploy0001-menu");
    click(cx, "menu-item-Edit…");
    click(cx, "settings-form-publicKey-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHq3TnV0gYb8m1kJ2p6WcZr7QxLs4dEo9fUa0Nv5Lm0 kuvo@this-mac"));
}

/// On the Mac that has them, Kuvo 0.7's saved passwords are offered: the Keychain is explained
/// before anything starts, the run says it waits for macOS, the result says what came over with
/// Why for those that stayed, and Done puts it away for good.
#[gpui::test]
fn kuvo_07s_passwords_are_brought_over_with_the_keychain_explained_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.rehome = Some(json!({ "state": "done", "way": "move", "owed": ["passwords"], "signInsWaiting": 42 })));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    assert!(view.read_with(cx, |view, _| view.row_detail("row-old-sign-ins")).is_some_and(|line| line.contains("42 website sign-ins")));
    click(cx, "row-old-sign-ins-bring-over");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()).map(|(_, body, button)| (body.contains("Always Allow"), button)), Some((true, "Continue".to_owned())));
    assert!(stand_in.with_vault(|vault| vault.rehome_sent.is_empty()), "nothing starts before it's explained");
    click(cx, "confirm-go");
    assert_eq!(stand_in.with_vault(|vault| vault.rehome_sent.clone()), [json!({ "signIns": true })]);
    assert!(shown(cx, "row-old-sign-ins") && view.read_with(cx, |view, _| view.row_detail("row-old-sign-ins")).is_some_and(|line| line.contains("Always Allow")));
    // Done: what came over, and why two stayed.
    stand_in.with_vault(|vault| vault.rehome = Some(json!({ "state": "done", "way": "move", "owed": [], "signIns": { "state": "done", "added": 40, "kept": 0, "skipped": [
        { "site": "192.168.1.20:8080", "why": "No website address." }, { "site": "intranet.acme.dev", "username": "sam", "why": "The password could not be read exactly." }
    ] } })));
    view.update(cx, |view, cx| view.refresh_old_sign_ins(cx));
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-old-sign-ins")).as_deref(), Some("Brought over 40 sign-ins"));
    click(cx, "row-old-sign-ins-why-2-skipped");
    assert!(shown(cx, "settings-why-skipped") && view.read_with(cx, |view, _| view.page_words()).contains("Brought over 40"));
    click(cx, "settings-why-skipped-done");
    click(cx, "row-old-sign-ins-done");
    assert_eq!(stand_in.with_vault(|vault| vault.rehome_sent.last().cloned()), Some(json!({ "signInsDismissed": true })));
    assert!(!shown(cx, "row-old-sign-ins"), "put away");
}

/// macOS told Deny: said plainly, nothing moved, and it can be tried again. (Only the Mac's own
/// app is offered it: a vault reached elsewhere never is.)
#[gpui::test]
fn a_keychain_denial_is_said_plainly_and_can_be_tried_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.rehome = Some(json!({ "state": "done", "way": "move", "owed": ["passwords"], "signIns": { "state": "failed", "message": "Keychain access was denied.", "failure": "denied" } })));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    assert!(view.read_with(cx, |view, _| view.row_detail("row-old-sign-ins")).is_some_and(|line| line.starts_with("macOS didn’t allow Kuvo to read the Keychain")));
    assert!(shown(cx, "row-old-sign-ins-try-again") && shown(cx, "row-old-sign-ins-badge"));
}

#[gpui::test]
fn another_computers_vault_never_offers_kuvo_07s_passwords(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.rehome = Some(json!({ "state": "done", "way": "move", "owed": ["passwords"] })));
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "vault");
    assert!(!shown(cx, "row-old-sign-ins"));
}

/// An empty vault says how each shelf is filled.
#[gpui::test]
fn an_empty_vault_says_how_each_shelf_is_filled(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.empty());
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    let words = view.read_with(cx, |view, _| view.page_words());
    assert!(words.contains("save one when you sign in to a site in Kuvo’s browser") && words.contains("Paste one or make a new one"));
}

#[gpui::test]
fn a_locked_vault_says_so_and_lists_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|vault| vault.locked = true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "vault");
    assert!(shown(cx, "note-vault-0"));
    assert!(view.read_with(cx, |view, _| view.page_rows()).is_empty());
}


/// What the Activity Card shows is the same on all your computers: it's on Appearance, once, and
/// not among a computer's settings (#5210); a switch goes to the box.
#[gpui::test]
fn what_the_activity_card_shows_is_chosen_on_the_card_and_settings_search_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    click(cx, "setting-general");
    assert!(shown(cx, "row-theme") && !shown(cx, "row-activity-outputs"));
    section(&workspace, cx, "agents");
    assert!(!shown(cx, "row-activity-outputs"));
    click(cx, "settings-search");
    cx.simulate_input("activity card");
    park(cx);
    assert!(shown(cx, "found-activity-card"));
}

/// One text of instructions, on Sessions, for every agent on all your computers: Save comes with the
/// first letter and leaving saves it too.
#[gpui::test]
fn instructions_are_on_sessions_and_saved_by_save_or_as_theyre_left(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    click(cx, "setting-agents");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Sessions"));
    assert!(!shown(cx, "row-instructions-save"), "nothing to save yet");
    assert!(shown(cx, "row-instructions-field") && !shown(cx, "settings-shared") && !shown(cx, "row-agents-each"));
    // Not again on a computer's tabs: with nothing of its own there, it has no Agents tab.
    click(cx, "settings-computer-here");
    assert!(!shown(cx, "settings-tab-agents"));
    click(cx, "setting-agents");
    click(cx, "row-instructions-field");
    cx.simulate_input("Answer in Turkish.");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Use pnpm, never npm.");
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/instructions").is_empty());
    click(cx, "settings-title");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/instructions");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("instructions"), json!("Answer in Turkish.\nUse pnpm, never npm.")));
    assert!(sent[0]["was"].as_str().is_some_and(|was| !was.is_empty()));
    assert!(!shown(cx, "settings-problem") && !shown(cx, "row-instructions-save"));
    click(cx, "row-instructions-field");
    cx.simulate_input("Hello. ");
    click(cx, "row-instructions-save");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/settings/instructions").len(), 2, "sent once, though the press left the field too");
    assert!(!shown(cx, "row-instructions-save"));
}

/// What you wrote is never lost: not when it can't be saved, not when it was changed somewhere else
/// meanwhile, and not on another page.
#[gpui::test]
fn instructions_that_couldnt_be_saved_are_kept_and_say_why(cx: &mut TestAppContext) {
    use kuvo_box::transport::{Request, Transport as _};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    click(cx, "setting-agents");
    let view = settings(&workspace, cx);
    let text = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.field("row-instructions").map(|field| field.read(cx).text().to_owned()));
    let words = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.row_notice("row-instructions")).unwrap_or_default();
    click(cx, "row-instructions-field");
    cx.simulate_input("Mine.");
    stand_in.set_down(true);
    click(cx, "row-instructions-save");
    assert!(shown(cx, "row-instructions-notice") && !shown(cx, "settings-problem"));
    assert_eq!(words(cx), "Not saved. Kuvo isn’t answering. Your words are still here.");
    assert!(shown(cx, "row-instructions-save"));
    stand_in.set_down(false);
    click(cx, "setting-general");
    click(cx, "setting-agents");
    assert_eq!(text(cx).as_deref(), Some("Mine."), "still there after another page");

    // Changed on another computer: neither is lost, and only Save decides.
    let client = kuvo_box::BoxClient::new(stand_in.clone());
    let was = client.settings_page("instructions").unwrap().row("instructions").unwrap().revision.clone();
    stand_in.send(&Request { method: "PATCH".into(), path: "kuvo/settings/instructions".into(), headers: Vec::new(), body: Some(json!({ "row": "instructions", "value": "Theirs.", "was": was })) }).unwrap();
    click(cx, "row-instructions-save");
    assert!(words(cx).contains("changed on another computer"), "{}", words(cx));
    assert_eq!(text(cx).as_deref(), Some("Mine."));
    let before = bodies(&stand_in, "PATCH", "kuvo/settings/instructions").len();
    click(cx, "row-instructions-field");
    click(cx, "settings-title");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/settings/instructions").len(), before, "leaving it puts nothing over theirs");
    click(cx, "row-instructions-save");
    assert_eq!(client.settings_page("instructions").unwrap().row("instructions").unwrap().words(), Some("Mine."));
    assert!(!shown(cx, "row-instructions-notice") && !shown(cx, "row-instructions-save"));
}

/// How hard the model for new sessions thinks is picked with it and said beside it (#5208); the one
/// used last thinks as it did, so it has no level to pick.
#[gpui::test]
fn the_model_for_new_sessions_says_its_thinking_level_beside_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    assert!(shown(cx, "row-new-model") && !shown(cx, "row-thinking"), "on one tab");
    click(cx, "row-new-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("new-model"), json!("openai/gpt-6")));
    let model = view.read_with(cx, |view, _| view.row_shown("row-new-model")).expect("the model for new sessions");
    // (The same control as the model below it.)
    assert_eq!(bounds(cx, "row-new-model-menu").map(|at| (at.right(), at.size.height)), bounds(cx, "row-subagent-model-menu").map(|at| (at.right(), at.size.height)));
    assert!(!model.contains(" · "), "{model}: no level picked yet");
    click(cx, "model-effort-high");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!((sent[1]["row"].clone(), sent[1]["value"].clone()), (json!("thinking"), json!("high")));
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-new-model")), Some(format!("{model} · High")));
    // (The other models keep no level.)
    assert!(view.read_with(cx, |view, _| view.row_shown("row-subagent-model")).is_some_and(|shown| !shown.contains(" · ")));
    stand_in.set_config_value(&["model"], json!(null));
    section(&workspace, cx, "permissions");
    section(&workspace, cx, "new-sessions");
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-new-model")).as_deref(), Some("The one I used last"));
    click(cx, "row-new-model-menu");
    assert!(shown(cx, "model-picker") && !shown(cx, "model-effort-high"));
}

/// A computer's Advanced tab, as its box describes it: Diagnostics' Copy puts the box's words on
/// the clipboard and sends nothing. A section is drawn on the tab
/// its box names, over this app's own table; one naming a tab this app hasn't, on Advanced.
#[gpui::test]
fn advanced_copies_diagnostics_and_a_section_goes_on_the_tab_its_box_names(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let page = |id: &str, row: &str| json!({ "id": id, "title": id, "groups": [{ "id": "g", "rows": [{ "id": row, "title": row, "kind": "status", "value": "Kept" }] }] });
    stand_in.add_settings_section(json!({ "id": "worktrees", "title": "Worktrees", "group": "Agents & Tools", "icon": "message", "line": "", "keywords": [], "tab": "storage" }), page("worktrees", "moved-here"));
    stand_in.add_settings_section(json!({ "id": "tomorrow", "title": "Tomorrow", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "tomorrow" }), page("tomorrow", "from-tomorrow"));
    let (_workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-storage");
    assert!(shown(cx, "row-moved-here"), "on the tab its box names");
    assert!(!shown(cx, "settings-tab-projects"), "not where this app's table had it");
    click(cx, "settings-tab-advanced");
    assert!(shown(cx, "row-from-tomorrow") && shown(cx, "row-logs-folder"));
    assert!(!shown(cx, "row-settings-file"), "Kuvo's settings aren't a file to edit (#5211)");
    click(cx, "row-diagnostics-copy");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.starts_with("Kuvo 1.4.0\n"), "{copied}");
    assert!(stand_in.seen_at("POST", "kuvo/settings/advanced/diagnostics/copy").is_empty());
}

/// A group's rows are never drawn without a heading: one a box sends without its own (an older
/// box's) belongs under the heading before it, in that group's card, with no gap where a heading
/// would be.
#[gpui::test]
fn a_group_without_a_heading_is_drawn_under_the_one_before_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let row = |id: &str| json!({ "id": id, "title": id, "kind": "status", "value": "Kept" });
    stand_in.add_settings_section(
        json!({ "id": "tomorrow", "title": "Tomorrow", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "advanced" }),
        json!({ "id": "tomorrow", "title": "Tomorrow", "groups": [
            { "id": "titled", "title": "Titled", "rows": [row("titled-row")] },
            { "id": "untitled", "rows": [row("untitled-row")] },
        ] }),
    );
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "column-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-advanced");
    let titled = bounds(cx, "row-titled-row").expect("the titled group's row");
    let untitled = bounds(cx, "row-untitled-row").expect("the untitled group's row");
    assert_eq!(untitled.origin.y, titled.origin.y + titled.size.height, "in the same card, right under it");
}

/// Diagnostics' Copy says Copied, with a check, for two seconds after each click (as a message's
/// Copy does), and stays the same button to click again meanwhile.
#[gpui::test]
fn copy_diagnostics_says_copied_for_two_seconds(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-advanced");
    let view = settings(&workspace, cx);
    let copied = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.copied().map(str::to_owned));
    let width = |cx: &mut VisualTestContext| bounds(cx, "row-diagnostics-copy").expect("the button").size.width;
    let at_rest = width(cx);
    assert_eq!(copied(cx), None);
    click(cx, "row-diagnostics-copy");
    assert_eq!(copied(cx).as_deref(), Some(kuvo::stand_in::settings::DIAGNOSTICS));
    assert_ne!(width(cx), at_rest, "drawn as Copied, with its check");
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    click(cx, "row-diagnostics-copy");
    cx.executor().advance_clock(std::time::Duration::from_millis(1000));
    park(cx);
    assert!(copied(cx).is_some(), "a second click starts its two seconds again");
    cx.executor().advance_clock(std::time::Duration::from_millis(1100));
    park(cx);
    assert_eq!(copied(cx), None, "back to Copy");
    assert_eq!(width(cx), at_rest, "drawn as Copy again");
}

/// A field is saved as it's left (or on Return), with its row's revision, and leaving one unchanged
/// sends nothing. The instructions are written full width under their group's heading, not titled again.
#[gpui::test]
fn fields_save_as_theyre_left_and_instructions_are_full_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    assert!(!shown(cx, "row-branch-prefix-save"));
    // The instructions' own title isn't drawn: the group's heading says it.
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-instructions")).as_deref(), Some(""));
    let prefix = bounds(cx, "row-branch-prefix-field").unwrap();
    let area = bounds(cx, "row-instructions-field").unwrap();
    assert!(area.size.width > prefix.size.width * 2., "full width");
    // Left unchanged: nothing.
    click(cx, "row-branch-prefix-field");
    click(cx, "settings-title");
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions").is_empty());
    // Typed and left: saved, from the row's revision.
    click(cx, "row-branch-prefix-field");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("sam/");
    click(cx, "row-instructions-field");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("branch-prefix"), json!("sam/")));
    assert!(sent[0]["was"].as_str().is_some_and(|was| !was.is_empty()));
    // Return adds a line in the instructions; leaving saves them.
    cx.simulate_input("Say why");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Keep it short");
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/instructions").is_empty());
    click(cx, "settings-title");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/instructions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("instructions"), json!("Say why\nKeep it short")));
    // Escape puts back what the box has.
    click(cx, "row-branch-prefix-field");
    cx.simulate_input("oops");
    cx.simulate_keystrokes("escape");
    let text = view.read_with(cx, |view, cx| view.field("row-branch-prefix").unwrap().read(cx).text().to_owned());
    let shown_value = view.read_with(cx, |view, _| view.row_value("row-branch-prefix"));
    assert_eq!(Some(text), shown_value);
}

/// Settings with this Mac's Storage open, as `state` says.
fn storage_page(cx: &mut TestAppContext, state: Storage) -> (StandIn, Entity<Workspace>, Entity<SettingsView>, &mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(state) {
        stand_in.add_settings_section(section, page);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "storage");
    (stand_in, workspace, view, cx)
}

const PUT_AWAY_DONE: &str = "kuvo/settings/storage/worktrees-done/put-away";
const PUT_AWAY_PICKED: &str = "kuvo/settings/storage/worktrees-in-use/put-away";
/// The first worktree of the list, not used for four hours; the fourth is at work.
fn in_use(n: usize) -> String {
    format!("pick-{}", kuvo_protocol::settings_pages::storage::tree_id(&format!("/Users/sam/.kuvo-code/data/opencode/worktree/used-{n}")))
}

/// Storage says how much is free and whose the rest is, and puts away what you're done with on one
/// press: each comes back, so nothing is asked. What takes little has no row.
#[gpui::test]
fn storage_says_whats_free_and_makes_room_on_one_press(cx: &mut TestAppContext) {
    let (stand_in, _, view, cx) = storage_page(cx, Storage::Usual);
    assert!(shown(cx, "row-used-title") && shown(cx, "row-used-bar") && shown(cx, "row-used-part-1") && !shown(cx, "row-used-part-2"));
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-used")).as_deref(), Some("76 GB free"));
    let done = view.read_with(cx, |view, _| (view.row_title("row-worktrees-done"), view.row_aside("row-worktrees-done")));
    assert_eq!((done.0.as_deref(), done.1.as_deref()), (Some("62 worktrees you’re done with"), Some("13.3 GB")));
    assert!(!shown(cx, "row-older-copies") && !shown(cx, "row-browser-downloads"), "too little to be worth a row");
    assert!(shown(cx, "row-bot-scout-show") && shown(cx, "row-folder-build-show"));
    click(cx, "row-worktrees-done-put-away");
    assert!(view.read_with(cx, |view, _| view.confirm_words()).is_none());
    assert_eq!(stand_in.seen_at("POST", PUT_AWAY_DONE).len(), 1);
}

/// The worktrees still in use are a page of their own to pick from: one at work can't be, the button
/// says how many go and what that frees, and only those picked are sent.
#[gpui::test]
fn worktrees_in_use_are_picked_on_a_page_of_their_own(cx: &mut TestAppContext) {
    let (stand_in, _, view, cx) = storage_page(cx, Storage::Usual);
    let foot = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.picks_open()).map(|(_, words, button)| (words, button));
    let said = |words: &str, button: &str| Some((words.to_owned(), button.to_owned()));
    click(cx, "row-worktrees-in-use");
    assert_eq!(view.read_with(cx, |view, _| view.picks_open()).map(|open| open.0).as_deref(), Some("Worktrees in Use"));
    assert!(!shown(cx, "row-used-bar"), "a page of its own");
    assert_eq!(foot(cx), said("Largest first.", "Put Away"));
    click(cx, "picks-send");
    assert!(stand_in.seen_at("POST", PUT_AWAY_PICKED).is_empty(), "nothing is picked yet");
    click(cx, &in_use(0));
    assert_eq!(foot(cx), said("4.1 GB on this Mac", "Put 1 Away"));
    click(cx, &in_use(3));
    assert_eq!(foot(cx), said("4.1 GB on this Mac", "Put 1 Away"), "one at work can’t be picked");
    click(cx, &in_use(1));
    click(cx, &in_use(2));
    click(cx, &in_use(1));
    assert_eq!(foot(cx), said("5.2 GB on this Mac", "Put 2 Away"));
    click(cx, "picks-send");
    let sent = bodies(&stand_in, "POST", PUT_AWAY_PICKED);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["values"]["trees"], json!([in_use(0).strip_prefix("pick-"), in_use(2).strip_prefix("pick-")]));
    assert!(view.read_with(cx, |view, _| view.picks_open()).is_none() && shown(cx, "row-used-bar"), "back on Storage, which says how it goes");
}

/// Escape and the arrow lead back to Storage with nothing sent, and nothing stays picked.
#[gpui::test]
fn escape_and_the_arrow_lead_back_from_the_worktrees_in_use(cx: &mut TestAppContext) {
    let (stand_in, _, view, cx) = storage_page(cx, Storage::Usual);
    let button = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.picks_open()).map(|open| open.2);
    click(cx, "row-worktrees-in-use");
    click(cx, &in_use(0));
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(button(cx).is_none() && shown(cx, "row-used-bar"));
    click(cx, "row-worktrees-in-use");
    assert_eq!(button(cx).as_deref(), Some("Put Away"), "opened again, nothing is picked");
    click(cx, "picks-back");
    assert!(button(cx).is_none() && shown(cx, "row-used-bar"));
    assert!(stand_in.seen_at("POST", PUT_AWAY_PICKED).is_empty());
}

/// Deleting old sessions asks how old, each age with what it comes to; one with none can't be
/// picked, and the button says how many go. Cancel sends nothing.
#[gpui::test]
fn old_sessions_go_by_an_age_that_says_how_many(cx: &mut TestAppContext) {
    let (stand_in, _, view, cx) = storage_page(cx, Storage::Usual);
    let route = "kuvo/settings/storage/old-sessions/delete";
    click(cx, "row-old-sessions-delete");
    assert!(shown(cx, "settings-form") && shown(cx, "settings-form-line"));
    for age in ["30", "90", "365"] {
        assert!(shown(cx, &format!("settings-form-days-{age}")), "{age}");
    }
    click(cx, "settings-form-days-90");
    click(cx, "settings-form-cancel");
    assert!(!shown(cx, "settings-form") && stand_in.seen_at("POST", route).is_empty());
    click(cx, "row-old-sessions-delete");
    click(cx, "settings-form-days-90");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", route);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["values"], json!({ "days": "30" }), "there are none of ninety days");
    assert!(!shown(cx, "settings-form") && view.read_with(cx, |view, _| view.problem().map(str::to_owned)).is_none());
}

/// Where new worktrees go is one row with one button. The chooser leads back to the usual folder
/// where another is chosen, and doesn't offer it where it's the one in use.
#[gpui::test]
fn the_worktree_folder_has_one_button_and_its_default_in_the_chooser(cx: &mut TestAppContext) {
    let (stand_in, workspace, view, cx) = storage_page(cx, Storage::Usual);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-worktrees-folder")).as_deref(), Some("~/.kuvo-code/data/opencode/worktree"));
    assert!(!shown(cx, "row-worktrees-folder-field"));
    click(cx, "row-worktrees-folder-change");
    assert!(shown(cx, "settings-folder-picker") && !shown(cx, "settings-folder-usual"));
    click(cx, "settings-folder-cancel");

    let (listed, mut page) = storage_described(Storage::Usual);
    row_of(&mut page, "worktrees-folder")["value"] = json!("/Users/sam/Projects");
    stand_in.add_settings_section(listed, page);
    section(&workspace, cx, "git");
    section(&workspace, cx, "storage");
    click(cx, "row-worktrees-folder-change");
    click(cx, "settings-folder-usual");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/storage");
    assert_eq!(sent.len(), 1);
    assert_eq!((&sent[0]["row"], &sent[0]["value"]), (&json!("worktrees-folder"), &json!("")));
}

/// A computer from before worktrees were put away shows what its disk takes, and says that making
/// room needs a newer Kuvo: none of its old rows, whose ways are gone from this app.
#[gpui::test]
fn storage_of_an_older_kuvo_says_it_needs_a_newer_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.before_room();
    let (listed, _) = storage_described(Storage::Usual);
    for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
        stand_in.add_settings_section(section, page);
    }
    devbox.add_settings_section(listed, json!({ "id": "storage", "title": "Storage", "groups": [
        { "id": "kuvo", "title": "Kuvo on devbox", "rows": [{ "id": "used", "title": "10.2 GB", "kind": "meter", "parts": [{ "id": "sessions", "title": "Sessions", "value": 1_210_000_000, "words": "1.2 GB" }, { "id": "other", "title": "Other", "value": 9_000_000_000_u64, "words": "9 GB" }] }] },
        { "id": "clean", "title": "Clean Up", "rows": [{ "id": "worktrees-safe", "title": "9 worktrees safe to remove", "kind": "actions", "actions": [{ "id": "remove-safe", "title": "Remove…", "style": "destructive" }] }] },
    ] }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "storage");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-storage");
    assert!(shown(cx, "note-storage-older") && shown(cx, "row-used-bar"));
    assert!(!shown(cx, "row-worktrees-safe"));
    assert!(view.read_with(cx, |view, _| view.page_words()).contains("Freeing space here needs a newer Kuvo. devbox updates by itself."));
}

fn storage_described(state: Storage) -> (serde_json::Value, serde_json::Value) {
    kuvo::stand_in::settings::described_pages(state).into_iter().find(|(section, _)| section["id"] == "storage").expect("Storage")
}

fn row_of<'a>(page: &'a mut serde_json::Value, id: &str) -> &'a mut serde_json::Value {
    page["groups"].as_array_mut().expect("groups").iter_mut().flat_map(|group| group["rows"].as_array_mut().expect("rows")).find(|row| row["id"] == id).expect("its row")
}

/// Storage described on `stand_in`'s computer, older versions of files taking this many gigabytes.
fn describe_storage(stand_in: &StandIn, older: u64) {
    let (section, mut page) = storage_described(Storage::MoreKinds);
    let row = row_of(&mut page, "older-copies");
    (row["value"], row["aside"]) = (json!(older * 1_000_000_000), json!(format!("{older} GB")));
    stand_in.add_settings_section(section, page);
}

const CLEAR_OLDER: &str = "kuvo/settings/storage/older-copies/clear";
const OLDER_DELETE: &str = "row-older-copies-delete";

/// devbox's Storage, its Delete… for older versions asking first; this Mac has Storage too.
fn asking_on_devbox(cx: &mut TestAppContext) -> (StandIn, StandIn, Entity<Workspace>, &mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    describe_storage(&stand_in, 5);
    describe_storage(&devbox, 2);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "storage");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-storage");
    click(cx, OLDER_DELETE);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()).expect("asks first").0, "Delete older versions?");
    (stand_in, devbox, workspace, cx)
}

/// Another computer picked with the question open: it goes with the page it was about, and
/// neither computer is asked for anything.
#[gpui::test]
fn storage_question_goes_when_another_computer_is_picked(cx: &mut TestAppContext) {
    let (stand_in, devbox, workspace, cx) = asking_on_devbox(cx);
    let view = settings(&workspace, cx);
    let here = workspace.read_with(cx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.iter().find(|computer| computer.here).map(|computer| computer.key.clone()),
        _ => None,
    });
    view.update(cx, |view, cx| view.set_place(&format!("box/{}/storage", here.expect("this Mac")), cx));
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert!(view.read_with(cx, |view, _| view.confirm_words()).is_none() && !shown(cx, "confirm-go"));
    assert!(stand_in.seen_at("POST", CLEAR_OLDER).is_empty() && devbox.seen_at("POST", CLEAR_OLDER).is_empty());
}

/// The computer removed with the question open: the window's own settings show, never with the
/// other's question over them.
#[gpui::test]
fn storage_question_goes_when_its_computer_is_removed(cx: &mut TestAppContext) {
    let (stand_in, devbox, workspace, cx) = asking_on_devbox(cx);
    stand_in.computers_alone();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert!(view.read_with(cx, |view, _| view.confirm_words()).is_none() && !shown(cx, "confirm-go"));
    assert!(stand_in.seen_at("POST", CLEAR_OLDER).is_empty() && devbox.seen_at("POST", CLEAR_OLDER).is_empty());
}

/// Confirmed after more was kept there: sent to that computer alone, refused, and the line
/// names it.
#[gpui::test]
fn storage_confirmed_on_another_computers_old_page_is_refused_by_that_computer(cx: &mut TestAppContext) {
    let (stand_in, devbox, workspace, cx) = asking_on_devbox(cx);
    describe_storage(&devbox, 3);
    click(cx, "confirm-go");
    assert_eq!(devbox.seen_at("POST", CLEAR_OLDER).len(), 1);
    assert!(stand_in.seen_at("POST", CLEAR_OLDER).is_empty(), "never this Mac's");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("Updated from devbox — check and try again"));
    assert_eq!(view.read_with(cx, |view, _| view.row_aside("row-older-copies")).as_deref(), Some("3 GB"));
}

/// Storage as it's first measured: what each would free says it's being measured, never 0, and
/// what's Kuvo's isn't told apart; putting away works already.
#[gpui::test]
fn storage_being_measured_says_so_beside_what_it_would_free(cx: &mut TestAppContext) {
    let (stand_in, _, view, cx) = storage_page(cx, Storage::Measuring);
    for row in ["row-worktrees-done", "row-worktrees-in-use", "row-old-sessions"] {
        assert!(shown(cx, &format!("{row}-measuring")) && view.read_with(cx, |view, _| view.row_aside(row)).is_none(), "{row}");
    }
    assert!(shown(cx, "row-used-part-0") && !shown(cx, "row-used-part-1") && shown(cx, "row-used-line"));
    click(cx, "row-worktrees-in-use");
    click(cx, &in_use(0));
    let (_, words, button) = view.read_with(cx, |view, _| view.picks_open()).expect("its list");
    assert_eq!((words.as_str(), button.as_str()), ("", "Put 1 Away"), "no total while one isn’t known");
    click(cx, "picks-back");
    click(cx, "row-worktrees-done-put-away");
    assert_eq!(stand_in.seen_at("POST", PUT_AWAY_DONE).len(), 1);
}

/// No Settings row opens a section Settings doesn't show (one drawn elsewhere in the app, or none
/// at all): it would land on a page with nothing about it.
#[test]
fn no_settings_row_names_a_section_settings_does_not_show() {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
        stand_in.add_settings_section(section, page);
    }
    let client = BoxClient::new(stand_in);
    let sections = client.settings_sections().expect("sections");
    let listed: Vec<&str> = sections.iter().map(|section| section.id.as_str()).collect();
    fn named(rows: &[kuvo_box::settings_pages::Row], into: &mut Vec<(String, String)>) {
        for row in rows {
            if let Some(section) = &row.section {
                into.push((row.id.clone(), section.clone()));
            }
            named(&row.items, into);
        }
    }
    assert!(listed.contains(&"storage"), "Storage's page is read");
    // (A computer's own Accounts is only for older apps: this one never reads it.)
    for id in listed.iter().filter(|id| **id != "accounts") {
        let page = client.settings_page(id).unwrap_or_else(|e| panic!("{id}: {e}"));
        let mut opens = Vec::new();
        for group in &page.groups {
            named(&group.rows, &mut opens);
        }
        for (row, section) in opens {
            assert!(listed.contains(&section.as_str()) && kuvo::settings::layout::drawn_in_settings(&section), "{id}'s row {row} opens {section}, which Settings doesn't show");
        }
    }
}

#[gpui::test]
fn added_agent_signs_in_to_its_new_provider_and_cancel_removes_it(cx: &mut TestAppContext) {
    added_agent_cancel(cx, false);
}

#[gpui::test]
fn closing_after_oauth_completed_before_ui_poll_keeps_the_added_account(cx: &mut TestAppContext) {
    added_agent_cancel(cx, true);
}

fn added_agent_cancel(cx: &mut TestAppContext, completed: bool) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "accounts");
    let sign_ins = add_account(&workspace, cx, CODEX);
    // Codex offers two ways (its browser sign-in and an API key): the browser's starts at once.
    let starts = stand_in.seen_at("POST", "kuvo/sign-in/start");
    let start = starts.last().expect("new account sign-in");
    assert!(start.path.contains("integration=codex-cli%40added"), "{}", start.path);
    if completed { stand_in.end_sign_ins(Ending::Complete, None); }
    sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(CODEX, cx));
    park(cx);
    assert!(stand_in.seen().iter().any(|seen| seen.method == "DELETE" && seen.path.starts_with("kuvo/agents/api/kuvo/accounts/codex-cli")));
    let accounts = BoxClient::new(stand_in).sign_in_accounts().unwrap();
    assert_eq!(accounts.agents.iter().any(|entry| entry.integration.id.starts_with("codex-cli@added")), completed);
}

/// What a computer runs is said as its box reports it: a Mac added over SSH is no Linux machine, and
/// one that doesn't say isn't guessed at.
#[gpui::test]
fn a_mac_added_as_a_machine_shows_macos_in_settings(cx: &mut TestAppContext) {
    for (system, said) in [(Some("macOS 15.1"), "macOS 15.1"), (None, "")] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.set_computer_system("key_devbox", system);
        let (workspace, cx) = open(cx, stand_in);
        section(&workspace, cx, "Permissions");
        pick(&workspace, cx, "devbox");
        let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned())).expect("your computers");
        assert_eq!(page.read_with(cx, |page, _| page.head(Some("key_devbox")).words), said);
    }
}

/// A computer that stops answering while its settings are open (#994): its page keeps what was
/// read, with one quiet line in the box's words and Try Again; Try Again failing says it was tried
/// just now; and the line goes as soon as it answers again. Its changes stay on (it isn't known
/// to be offline: the revision guard keeps an edit on old data safe).
#[gpui::test]
fn a_computer_that_stops_answering_keeps_its_page_with_one_quiet_line_until_it_answers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    assert!(shown(cx, "row-folder-staging") && !shown(cx, "settings-stale"));
    let view = settings(&workspace, cx);

    // It stops answering; the page is read again (its tab picked again).
    devbox.set_down(true);
    click(cx, "settings-tab-projects");
    assert!(shown(cx, "row-folder-staging"), "what was read stays");
    assert!(shown(cx, "settings-stale") && shown(cx, "settings-stale-retry"));
    let (words, writes) = view.read_with(cx, |view, _| view.stale_line()).expect("the line");
    assert!(words.starts_with("Couldn’t refresh from devbox · showing data from "), "{words}");
    assert!(writes, "changes stay on");
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("couldn’t be read"), "no technical line");
    // The line is the window's box's (it knows whether devbox is away), never devbox's.
    assert!(!stand_in.seen_at("GET", "kuvo/computers/stale").is_empty());

    // Try Again, still not answering: the line comes back, tried just now.
    click(cx, "settings-stale-retry");
    assert!(shown(cx, "settings-stale-tried") && shown(cx, "row-folder-staging"));
    assert!(!view.read_with(cx, |view, _| view.stale_retrying()));

    // It answers again: Try Again reads it, and the line goes.
    devbox.set_down(false);
    click(cx, "settings-stale-retry");
    assert!(!shown(cx, "settings-stale") && shown(cx, "row-folder-staging"));
    assert_eq!(view.read_with(cx, |view, _| view.stale_line()), None);
}

/// A computer the box says is away keeps its page as last read, saying it's offline; its changes
/// are off, quietly (nothing is sent to it), and come back with it.
#[gpui::test]
fn a_computer_known_offline_keeps_its_page_with_its_changes_off(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    assert!(shown(cx, "row-folder-staging"));
    let view = settings(&workspace, cx);

    stand_in.set_away("key_devbox", true);
    devbox.set_down(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(shown(cx, "row-folder-staging") && shown(cx, "settings-tabs"), "its page, as last read");
    let (words, writes) = view.read_with(cx, |view, _| view.stale_line()).expect("the line");
    assert!(words.starts_with("devbox is offline · showing data from ") && words.ends_with(" · changes aren’t available while it’s offline"), "{words}");
    assert!(!writes);
    assert!(!shown(cx, "settings-away"));
    // Its switch and menu are drawn off; Forget too.
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-fetches")), Some(false));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-starts-from")), Some(false));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-folder-staging")), Some(false));
    click(cx, "row-fetches-switch");
    assert!(devbox.seen_at("PATCH", "kuvo/settings/worktrees").is_empty());

    // Back: read again, the line gone, its changes on.
    stand_in.set_away("key_devbox", false);
    devbox.set_down(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(!shown(cx, "settings-stale") && shown(cx, "row-folder-staging"));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-fetches")), Some(true));
    click(cx, "row-fetches-switch");
    assert_eq!(devbox.seen_at("PATCH", "kuvo/settings/worktrees").len(), 1);
}

/// A computer's own page keeps its rows while it's away, and says how old they are; one that this app
/// can't read says so where its rows would be, never only its name.
#[gpui::test]
fn a_computers_page_says_how_old_its_rows_are_or_why_there_are_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-storage"));
    let view = settings(&workspace, cx);
    stand_in.set_away("key_devbox", true);
    devbox.set_down(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let head = view.read_with(cx, |view, cx| view.head_said(cx)).expect("its head").words;
    assert!(head.starts_with("Not answering since ") && head.contains("This is how it was"), "{head}");
    assert!(shown(cx, "row-storage") && shown(cx, "notice-away"));

    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.forget_peers();
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "settings-away") && !shown(cx, "row-storage"));
}

/// Try Again under way when the box says the computer went away: the reads it waited on are gone,
/// so it's over: the line says offline, and Try Again can be pressed again (never stuck on
/// Refreshing…).
#[gpui::test]
fn try_again_under_way_ends_when_the_computer_goes_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    let view = settings(&workspace, cx);
    devbox.set_down(true);
    click(cx, "settings-tab-projects");
    assert!(shown(cx, "settings-stale-retry"));
    // (Pressed, its reads still on their way.)
    view.update(cx, |view, cx| view.show_retrying(cx));
    park(cx);
    assert!(shown(cx, "settings-stale-refreshing"));
    stand_in.set_away("key_devbox", true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(!view.read_with(cx, |view, _| view.stale_retrying()));
    assert!(shown(cx, "settings-stale-retry") && !shown(cx, "settings-stale-refreshing"));
    assert!(view.read_with(cx, |view, _| view.stale_line()).is_some_and(|(words, writes)| words.starts_with("devbox is offline") && !writes));
}

/// A change on another computer made on data that's since changed there is turned down by its box,
/// the page comes back as it is now, and it says where it was updated from (#994).
#[gpui::test]
fn an_edit_on_another_computers_old_data_is_refused_and_the_page_refreshes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    let view = settings(&workspace, cx);
    // Changed on devbox meanwhile.
    devbox.set_added_row("worktrees", "fetches", json!(false));
    click(cx, "row-fetches-switch");
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("Updated from devbox — check and try again"));
    // The page is devbox's now: the next flip is from its revision.
    click(cx, "row-fetches-switch");
    let sent = bodies(&devbox, "PATCH", "kuvo/settings/worktrees");
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["was"], sent[1]["was"]);
    assert_eq!(sent[1]["value"], json!(true));
}

// MARK: The Vault page (#5656): one list of items, Add… for each kind with who may use it chosen
// as it's added, and import and export in sheets of their own on the computer whose Vault it
// is. The box says what each row shows; these tests look at what the app draws and sends.

/// A computer whose box draws the whole Vault page, as `which` (`three`, `many`, `empty`).
fn vault_page<'a>(cx: &'a mut TestAppContext, which: &str) -> (StandIn, Entity<Workspace>, &'a mut VisualTestContext, Entity<SettingsView>) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_vault(|vault| vault.drawn(which));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(3000.)));
    let view = section(&workspace, cx, "vault");
    (stand_in, workspace, cx, view)
}

/// What the stand-in's Vault was sent, in order: the row, the action, its values.
fn vault_sends(stand_in: &StandIn) -> Vec<(String, String, serde_json::Value)> {
    stand_in.with_vault(|vault| vault.sent.clone())
}

#[gpui::test]
fn the_vault_lists_its_items_in_one_list_with_only_what_isnt_the_default(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let rows = view.read_with(cx, |view, _| view.page_rows());
    let items: Vec<&String> = rows.iter().filter(|key| key.starts_with("row-item-")).collect();
    assert_eq!(items, ["row-item-v_github0001", "row-item-v_deploy0001", "row-item-v_openai0001"]);
    // Each its kind's icon, its one quiet line, and only what isn't as usual.
    assert!(shown(cx, "row-item-v_github0001-icon") && shown(cx, "row-item-v_openai0001-icon"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-item-v_github0001")).as_deref(), Some("github.com · octo@example.com"));
    assert!(!shown(cx, "row-item-v_github0001-tags") && shown(cx, "row-item-v_openai0001-aside"));
    // Three items: neither a search nor filters, and no count.
    assert!(!shown(cx, "row-items-field") && !shown(cx, "row-items-chip-0") && !shown(cx, "row-items-heading-count"));
    assert!(!shown(cx, "row-integration-tokens"));
    assert!(!shown(cx,"row-pause-switch") && !shown(cx,"row-export"));
    click(cx, "row-items-heading-add");
    for kind in ["Sign-in", "API Key", "SSH Key", "File", "Note"] {
        assert!(shown(cx, &format!("menu-item-{kind}")), "{kind} in Add…");
    }
    assert!(!shown(cx,"menu-item-Import from a Password Manager…"));
}

#[gpui::test]
fn the_vault_topic_opens_an_item_with_its_access_first(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "three");
    click(cx, "row-item-v_github0001");
    let rows = view.read_with(cx, |view, _| view.page_rows());
    assert!(rows.iter().any(|id| id == "vault-name"));
    assert!(rows.iter().any(|id| id == "vault-recipient"));
    assert!(!rows.iter().any(|id| id == "row-items-heading"));
}

#[gpui::test]
fn the_vault_topic_keeps_activity_under_items_and_browser_settings(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let rows = view.read_with(cx, |view, _| view.page_rows());
    let at = |id: &str| rows.iter().position(|row| row == id).unwrap();
    assert!(at("row-item-v_openai0001") < at("row-activity"));
    assert!(shown(cx, "row-activity-fold"));
    click(cx, "row-activity");
    assert!(view.read_with(cx, |view, _| view.page_rows()).len() > rows.len());
}

#[gpui::test]
fn many_items_are_searched_together_and_what_waits_shows_its_bot(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "many");
    let items = |view: &Entity<SettingsView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.page_rows().into_iter().filter(|key| key.starts_with("row-item-")).count());
    assert_eq!(items(&view, cx), 24);
    assert!(!shown(cx,"row-items-chip-4"));
    // Searched.
    click(cx, "row-items-field");
    cx.simulate_input("stripe");
    assert_eq!(items(&view, cx), 2);
    // What waits for you, each with its bot’s face.
    assert!(shown(cx, "row-ask-q_herald0001-face") && shown(cx, "row-ask-q_herald0001-give"));
    assert!(shown(cx, "row-paused-bot_ranger-let-go-on"));
    assert!(!shown(cx, "row-integration-tokens"));
}

#[gpui::test]
fn an_empty_vault_says_what_its_for_and_offers_add_and_import(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "empty");
    assert!(view.read_with(cx, |view, _| view.row_detail("row-items-empty")).is_some_and(|words| words.starts_with("Add what they may use")));
    assert!(shown(cx, "row-items-empty-add") && shown(cx, "row-items-empty-import") && !shown(cx, "row-items-empty-restore-a-backup"));
    assert!(!shown(cx, "row-export"), "nothing to export yet");
    assert!(!shown(cx, "row-items-heading-add"), "one Add…: the first step's");
}

#[gpui::test]
fn an_api_key_is_added_for_my_bots_by_default(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    assert!(shown(cx, "settings-form") && shown(cx, "settings-form-who-bots"));
    assert!(!shown(cx, "settings-form-bots-picks"), "My Bots: no faces to pick");
    assert!(form_words(&view, cx).is_empty(), "nothing under the empty Name and Key");
    click(cx, "settings-form-name-field");
    cx.simulate_input("RESEND_API_KEY");
    assert!(form_words(&view, cx).is_empty() && !view.read_with(cx, |view, cx| view.form().unwrap().read(cx).is_ready()), "no key yet: only Save says so");
    click(cx, "settings-form-value-field");
    cx.simulate_input("re_made_up_0001");
    // Each check got the key as dots.
    assert!(stand_in.with_vault(|vault| vault.checked.iter().all(|values| values["value"].as_str().is_none_or(|sent| sent.chars().all(|letter| letter == '•')))));
    click(cx, "settings-form-submit");
    let sent = vault_sends(&stand_in);
    assert_eq!((sent[0].0.as_str(), sent[0].1.as_str()), ("items", "add-key"));
    assert_eq!((sent[0].2["who"].as_str(), sent[0].2["value"].as_str()), (Some("bots"), Some("re_made_up_0001")));
    assert!(!shown(cx, "settings-form"));
    assert!(view.read_with(cx, |view, _| view.page_rows()).iter().any(|key| view.read_with(cx, |view, _| view.row_detail(key)).is_some() && key.starts_with("row-item-v_added")));
}

#[gpui::test]
fn vault_add_gains_the_bot_picker_without_losing_the_form(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    stand_in.with_vault(|v| v.topic("waiting-bots"));
    view.update(cx, |view, cx| view.try_again_tab(cx));
    park(cx);
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    assert!(!shown(cx, "settings-form-who-some"));
    click(cx, "settings-form-name-field");
    cx.simulate_input("Example");
    click(cx, "settings-form-value-field");
    cx.simulate_input("example-only");
    stand_in.with_vault(|v| v.topic("reopened"));
    view.update(cx, |view, cx| view.try_again_tab(cx));
    park(cx);
    click(cx, "settings-form-who-some");
    click(cx, "settings-form-bots-bot_mira");
    click(cx, "settings-form-submit");
    let sent = vault_sends(&stand_in);
    assert!(sent.len() == 1 && sent[0].2["name"] == "Example" && sent[0].2["bots"] == json!(["bot_mira"]));
}

#[gpui::test]
fn a_key_can_be_added_for_only_some_bots_by_their_faces(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, _view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    click(cx, "settings-form-name-field");
    cx.simulate_input("Stripe Live");
    click(cx, "settings-form-value-field");
    cx.simulate_input("sk_live_made_up_4xK9");
    click(cx, "settings-form-who-some");
    assert!(shown(cx, "settings-form-bots-picks"));
    // None picked yet: it can't be saved.
    click(cx, "settings-form-submit");
    assert!(vault_sends(&stand_in).is_empty());
    click(cx, "settings-form-bots-bot_mira");
    click(cx, "settings-form-bots-bot_captain");
    click(cx, "settings-form-submit");
    let sent = vault_sends(&stand_in);
    assert_eq!(sent[0].2["who"], json!("some"));
    assert_eq!(sent[0].2["bots"], json!(["bot_mira", "bot_captain"]));
}

#[gpui::test]
fn give_on_a_bots_ask_opens_the_key_sheet_with_its_name_and_only_that_bot(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "many");
    click(cx, "row-ask-q_herald0001-give");
    assert!(shown(cx, "settings-form-from"), "who asked, under its title");
    assert_eq!(form_text(&view, cx, "name").as_deref(), Some("OPENAI_API_KEY"));
    let values = view.read_with(cx, |view, cx| view.form().map(|form| form.read(cx).values(cx))).unwrap();
    assert_eq!((values["who"].clone(), values["bots"].clone()), (json!("some"), json!(["bot_herald"])));
    click(cx, "settings-form-value-field");
    cx.simulate_input("sk-made-up-herald");
    click(cx, "settings-form-submit");
    let sent = vault_sends(&stand_in);
    assert_eq!((sent[0].0.as_str(), sent[0].1.as_str()), ("ask-q_herald0001", "give"));
    assert!(!shown(cx, "row-ask-q_herald0001"), "given: it waits no more");
}

#[gpui::test]
fn a_file_is_added_named_for_itself_and_one_too_big_or_empty_is_said_before_save(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-File");
    let form = view.read_with(cx, |view, _| view.form().cloned()).unwrap();
    let staging = b"API_URL=https://staging.example\n".to_vec();
    form.update(cx, |form, cx| form.chose_file("file", "staging.env", staging.clone(), cx));
    park(cx);
    assert_eq!(form_text(&view, cx, "name").as_deref(), Some("staging.env"), "named for its file");
    form.update(cx, |form, cx| form.chose_file("file", "too-big.bin", vec![7u8; 720_000], cx));
    assert!(form_words(&view, cx).contains(&("file".into(), "That file is too big for the Vault (at most about 700 KB).".into())));
    form.update(cx, |form, cx| form.chose_file("file", "empty.txt", Vec::new(), cx));
    assert!(form_words(&view, cx).contains(&("file".into(), "That file is empty.".into())));
    form.update(cx, |form, cx| form.chose_file("file", "staging.env", staging, cx));
    park(cx);
    assert!(shown(cx, "settings-form-file-choose"), "Replace… on its card");
    click(cx, "settings-form-submit");
    let sent = vault_sends(&stand_in);
    assert_eq!(sent[0].1, "add-file");
    assert_eq!(sent[0].2["file"]["name"], json!("staging.env"));
}

#[gpui::test]
fn a_note_is_added_with_its_text_kept_only_here(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, _view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-Note");
    assert!(shown(cx, "settings-form-line"));
    click(cx, "settings-form-name-field");
    cx.simulate_input("GitHub Recovery Codes");
    click(cx, "settings-form-text-field");
    cx.simulate_input("8a4c-91f0");
    click(cx, "settings-form-onlyHere-switch");
    click(cx, "settings-form-submit");
    let sent = vault_sends(&stand_in);
    assert_eq!((sent[0].1.as_str(), sent[0].2["text"].as_str(), sent[0].2["onlyHere"].as_bool()), ("add-note", Some("8a4c-91f0"), Some(true)));
}

/// A click outside a sheet with something typed in it doesn't throw it away; one with nothing
/// typed goes.
#[gpui::test]
fn a_click_outside_a_sheet_keeps_what_was_typed(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, _view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    cx.simulate_click(gpui::point(px(1240.), px(1500.)), Modifiers::default());
    park(cx);
    assert!(!shown(cx, "settings-form"), "nothing typed: it goes");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    click(cx, "settings-form-name-field");
    cx.simulate_input("OPENAI_API_KEY");
    cx.simulate_click(gpui::point(px(1240.), px(1500.)), Modifiers::default());
    park(cx);
    assert!(shown(cx, "settings-form"), "something typed: it stays");
}

#[gpui::test]
fn an_import_picks_sign_ins_adds_them_for_who_was_chosen_and_says_what_couldnt_be(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    click(cx, "row-items-heading-more");
    click(cx, "menu-item-Import from a Password Manager…");
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).expect("the import sheet");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "choose");
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/1Password-export.1pux".into(), cx));
    park(cx);
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "pick");
    // Nothing ticked; one already in the Vault can't be.
    sheet.update(cx, |sheet, cx| {
        sheet.tick("i_github", cx);
        for id in ["i_cloudflare", "i_figma", "i_linear", "i_namecheap", "i_oldstaging", "i_posthog", "i_stripe"] {
            sheet.tick(id, cx);
        }
        sheet.pick_who("bot_mira", cx);
    });
    park(cx);
    assert!(shown(cx, "vault-import-add"));
    click(cx, "vault-import-add");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "imported");
    let calls = stand_in.with_vault(|vault| vault.calls.clone());
    let add = calls.iter().find(|(route, _)| route == "POST kuvo/vault/import/add").expect("added");
    assert_eq!(add.1["ids"].as_array().unwrap().len(), 7, "GitHub is in the Vault already");
    assert_eq!(add.1["who"], json!([{ "bot": "bot_mira" }]), "who may use them goes with the add");
    // Some failed and most weren't picked: the file isn't offered to the Trash.
    assert!(shown(cx, "vault-import-failed") && !shown(cx, "vault-import-trash") && shown(cx, "vault-import-show"));
    assert_eq!(view.read_with(cx, |view, cx| view.vault_sheet().map(|sheet| sheet.read(cx).step_name())), Some("imported"));
}

/// Kuvo's own export read back (Bitwarden's JSON): each item says what it becomes here (an API or
/// SSH key, a note, a card kept as a note), what it keeps of its rules, and what's like one in the
/// Vault; what isn't brought in is said, and a file not wholly in the Vault isn't offered to the Trash.
#[gpui::test]
fn an_import_of_bitwarden_json_says_each_kind_and_what_it_leaves_out(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    view.update(cx, |view, cx| view.open_vault_sheet("vault-import", cx));
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).unwrap();
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/bitwarden-export.json".into(), cx));
    park(cx);
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "pick");
    let listed = |id: &str, cx: &mut VisualTestContext| sheet.read_with(cx, |sheet, _| sheet.listed(id)).unwrap_or_else(|| panic!("{id} listed"));
    assert_eq!(listed("i_openai", cx), ("API key".to_owned(), Some("Added with a number")));
    assert_eq!(listed("i_deploy", cx), ("SSH key".to_owned(), None));
    assert_eq!(listed("i_contact", cx), ("Note · Bots may read it".to_owned(), None));
    assert_eq!(listed("i_card", cx), ("Card, as a note".to_owned(), None));
    assert_eq!(listed("i_gitlab", cx), ("Not only for signing in · gitlab.com · octo@example.com".to_owned(), None));
    assert_eq!(listed("i_github2", cx).1, Some("Same sign-in as another"));
    assert_eq!(listed("i_github", cx).1, Some("Already in your Vault"));
    assert!(shown(cx, "vault-import-item-i_card") && shown(cx, "vault-import-left-out"));
    // All of it ticked and added: still two details weren't brought in, so the file is kept.
    sheet.update(cx, |sheet, cx| {
        for id in ["i_gitlab", "i_github2", "i_openai", "i_deploy", "i_recovery", "i_contact", "i_card"] {
            sheet.tick(id, cx);
        }
    });
    park(cx);
    click(cx, "vault-import-add");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "imported");
    let calls = stand_in.with_vault(|vault| vault.calls.clone());
    assert_eq!(calls.iter().find(|(route, _)| route == "POST kuvo/vault/import/add").unwrap().1["ids"].as_array().unwrap().len(), 7);
    assert!(!shown(cx, "vault-import-trash") && shown(cx, "vault-import-show"));
}

#[gpui::test]
fn closing_an_import_forgets_what_was_read_and_an_encrypted_export_says_how_to_export_one(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    view.update(cx, |view, cx| view.open_vault_sheet("vault-import", cx));
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).unwrap();
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/bitwarden-encrypted.json".into(), cx));
    park(cx);
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "encrypted");
    assert!(shown(cx, "vault-import-help"));
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/1Password-export.1pux".into(), cx));
    park(cx);
    click(cx, "vault-sheet-cancel");
    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()));
    assert!(stand_in.with_vault(|vault| vault.calls.iter().any(|(route, body)| route == "POST kuvo/vault/import/forget" && body["token"] == json!("t_import0001"))));
}

/// Export…: asked of you first (Touch ID), then a sheet that says plainly the file holds the
/// passwords readable and leaves files out; the box writes it, and what it left out is said. A
/// file already there is refused in the box's words, and the sheet stays to choose another.
#[gpui::test]
fn an_export_asks_its_you_first_warns_the_file_is_readable_and_says_what_it_left_out(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let asked = seeing(cx, kuvo::confirm_you::Answer::No);
    click(cx, "row-items-heading-more");
    click(cx, "menu-item-Export…");
    assert_eq!(asked.lock().unwrap().as_slice(), ["export the Vault"]);
    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()), "not you: no sheet");
    seeing(cx, kuvo::confirm_you::Answer::Yes);
    click(cx, "row-items-heading-more");
    click(cx, "menu-item-Export…");
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).expect("the export sheet");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "export");
    assert!(shown(cx, "vault-export-readable") && shown(cx, "vault-export-files") && shown(cx, "vault-export-save"));
    // A name already taken: the box's words, and the sheet stays.
    sheet.update(cx, |sheet, cx| sheet.export_to("/made-up/Documents/exists.json".into(), cx));
    park(cx);
    assert_eq!(sheet.read_with(cx, |sheet, _| (sheet.step_name(), sheet.problem())), ("export", Some("That file already exists. Choose a new name.".to_owned())));
    assert!(shown(cx, "vault-export-problem"));
    sheet.update(cx, |sheet, cx| sheet.export_to("/made-up/Documents/kuvo-vault-2026-12-11.json".into(), cx));
    park(cx);
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "exported");
    let calls = stand_in.with_vault(|vault| vault.calls.clone());
    let exported = calls.iter().filter(|(route, _)| route == "POST kuvo/vault/export").map(|(_, body)| body.clone()).collect::<Vec<_>>();
    assert_eq!(exported.last(), Some(&json!({ "path": "/made-up/Documents/kuvo-vault-2026-12-11.json" })), "only where to write it goes");
    assert!(shown(cx, "vault-export-file") && shown(cx, "vault-export-show"));
    assert!(!shown(cx, "vault-export-excluded-list"));
    click(cx, "vault-export-excluded");
    assert!(shown(cx, "vault-export-excluded-list"), "what it left out, and why, opened");
    click(cx, "vault-sheet-done");
    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()));
}

#[gpui::test]
fn show_logs_saves_the_selected_computers_snapshot_here(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-advanced");
    click(cx, "row-logs-folder-show-logs");
    assert!(shown(cx, "settings-logs-save"), "Show Logs should open the viewer");
    let action = "kuvo/settings/advanced/logs-folder/show";
    assert_eq!(devbox.seen_at("POST", action).len(), 1);
    assert!(stand_in.seen_at("POST", action).is_empty());

    let folder = tempfile::tempdir().unwrap();
    devbox.set_down(true);
    let copy = folder.path().join("Saved logs.txt");
    click(cx, "settings-logs-save");
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();
    let saved = std::fs::read_to_string(copy).unwrap();
    assert!(saved.contains("devbox connected") && saved.contains("keeper-updates.log"), "{saved}");
    assert_eq!(devbox.seen_at("POST", action).len(), 1, "save the snapshot already shown");
    click(cx, "settings-logs-done");
    assert!(!shown(cx, "settings-logs-save"));
    click(cx, "row-logs-folder-show-logs");
    assert!(!shown(cx, "settings-logs-save"), "an offline read must not reopen an old snapshot");
    assert!(settings(&workspace, cx).read_with(cx, |view, _| view.problem().is_some()));
    assert!(stand_in.seen_at("POST", action).is_empty());
}

#[gpui::test]
fn settings_model_choices_keep_the_providers_heading(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_offered_answer(json!({
        "known":{"engine":true,"agents":true},
        "providers":[{"id":"openai","name":"OpenAI","group":{"id":"opencode","name":"OpenCode","heading":"OpenAI · through OpenCode"}}],
        "models":[{"providerID":"openai","id":"gpt-6","name":"GPT-6","side":"engine","aliases":[],"efforts":[]}]
    }));
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "new-sessions");
    click(cx, "row-new-model-menu");
    click(cx, "model-rail-openai");
    let heading = bounds(cx, "model-heading-OpenAI · through OpenCode").unwrap();
    // (What's no provider's stands over the provider's name.)
    assert!(bounds(cx, "model-row-unset").unwrap().bottom() <= heading.top());
    assert!(bounds(cx, "model-row-openai/gpt-6").unwrap().top() >= heading.bottom());
}

#[gpui::test]
fn the_default_model_picker_offers_every_agents_models_with_their_marks(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.offers_codex();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-new-model")).as_deref(), Some("Model"));
    click(cx, "row-new-model-menu");
    assert!(shown(cx, "model-rail-anthropic") && shown(cx, "model-rail-claude") && shown(cx, "model-rail-codex"));
    click(cx, "model-rail-claude");
    assert!(shown(cx, "model-row-claude-code/opus"));
    click(cx, "model-rail-codex");
    assert!(shown(cx, "model-row-codex-cli/gpt-6.2-sol"));
    click(cx, "model-row-codex-cli/gpt-6.2-sol");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("new-model"), json!("codex-cli/gpt-6.2-sol")));
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-new-model")).as_deref(), Some("Model"));
}

#[gpui::test]
fn flow_new_session_picker_saves_model_and_thinking(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand.clone());
    section(&workspace, cx, "permissions");
    click(cx, "row-start-acceptEdits");
    let view = section(&workspace, cx, "new-sessions");
    let model = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.row_shown("row-new-model")).unwrap_or_default();
    assert!(!shown(cx, "row-thinking") && !shown(cx, "row-agent"));
    assert_eq!(model(cx), "Claude Sonnet 5.5");
    click(cx, "row-new-model-menu");
    assert!(!shown(cx, "row-agent-menu") && !shown(cx, "model-permissions"));
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    click(cx, "model-effort-high");
    assert!(!shown(cx, "model-picker"));
    assert_eq!(model(cx), "GPT-6 · High");
    section(&workspace, cx, "permissions");
    section(&workspace, cx, "new-sessions");
    assert_eq!(model(cx), "GPT-6 · High");
    let saved = bodies(&stand, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!(saved.iter().map(|change| change["value"].clone()).collect::<Vec<_>>(), [json!("openai/gpt-6"), json!("high")]);
}

/// When sessions nobody used are archived is one choice, and whether bots are suggested another: both
/// for all your computers, and one that couldn't be read says so with nothing to pick.
#[gpui::test]
fn archiving_and_suggesting_bots_are_chosen_on_sessions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "models");
    let cards = view.read_with(cx, |view, _| view.page_cards());
    assert_eq!(cards.last(), Some(&("While You Work".into(), ["row-subagent-model", "row-suggestion-model", "row-suggest-bots", "row-archive", "row-subagents"].map(str::to_owned).to_vec())));
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-archive")).as_deref(), Some("Never"));
    let height = bounds(cx, "row-archive").unwrap().size.height;
    click(cx, "row-archive-menu");
    click(cx, "menu-item-After 30 days");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-archive")).as_deref(), Some(""));
    assert_eq!(bounds(cx, "row-archive").unwrap().size.height, height);
    click(cx, "row-suggest-bots-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/models");
    assert_eq!(sent.iter().map(|sent| (sent["row"].clone(), sent["value"].clone())).collect::<Vec<_>>(), [(json!("archive"), json!("30")), (json!("suggest-bots"), json!(false))]);
    stand_in.set_archive_unread(true);
    section(&workspace, cx, "permissions");
    section(&workspace, cx, "models");
    assert!(shown(cx, "row-archive") && !shown(cx, "row-archive-menu"));
}

/// A change the box refuses is said under its own row, with what's saved shown again: over nothing,
/// and gone with the next press.
#[gpui::test]
fn a_refused_change_is_said_under_its_own_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let why = "Can’t reach studio-mini, so this wasn’t changed. Try again when studio-mini is on.";
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "models");
    stand_in.refuse_archive(Some(why));
    let next = bounds(cx, "row-subagents").unwrap();
    click(cx, "row-archive-menu");
    click(cx, "menu-item-After 30 days");
    assert_eq!(view.read_with(cx, |view, _| (view.problem().map(str::to_owned), view.row_shown("row-archive"))), (Some(why.to_owned()), Some("Never".into())));
    assert!(!shown(cx, "settings-problem"), "nothing lies over the page");
    let (row, said) = (bounds(cx, "row-archive").unwrap(), bounds(cx, "row-archive-problem").expect("said on its row"));
    assert!(row.contains(&said.origin) && said.bottom() <= row.bottom(), "{said:?} in {row:?}");
    let after = bounds(cx, "row-subagents").unwrap();
    assert!(after.top() >= row.bottom() && after.top() > next.top(), "the row below makes room: {after:?} under {row:?}");
    stand_in.refuse_archive(None);
    click(cx, "row-archive-menu");
    click(cx, "menu-item-After 30 days");
    assert!(!shown(cx, "row-archive-problem"));
    assert_eq!(view.read_with(cx, |view, _| (view.problem().map(str::to_owned), view.row_shown("row-archive"))), (None, Some("After 30 days".into())));
}

/// Suggest what to write next: Off until a model is picked, which its computer is told; signed out, the
/// row says so with Sign In, the model still picked; and a computer from before has no such row.
#[gpui::test]
fn next_prompt_suggestions_take_a_model_and_say_why_they_stopped(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    let picked_for = |cx: &mut VisualTestContext, row: &str| view.read_with(cx, |view, _| view.row_shown(row));
    let picked = |cx: &mut VisualTestContext| picked_for(cx, "row-suggestion-model");
    assert_eq!(picked(cx).as_deref(), Some("Off"));
    assert!(!shown(cx, "row-suggestion-model-notice"));
    click(cx, "row-suggestion-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/models");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("suggestion-model"), json!("openai/gpt-6")));
    // How hard it thinks is in its picker, the least until another is picked, and never a row of its own.
    let model = picked(cx).unwrap();
    let (name, least) = model.rsplit_once(" · ").expect("the level it runs at");
    assert_eq!(least, "Low");
    assert!(!shown(cx, "row-suggestion-thinking"));
    click(cx, "row-suggestion-model-menu");
    assert!(!shown(cx, "model-effort-automatic"));
    click(cx, "model-effort-high");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/models");
    assert_eq!((sent[1]["row"].clone(), sent[1]["value"].clone()), (json!("suggestion-thinking"), json!("high")));
    assert_eq!(picked(cx).unwrap(), format!("{name} · High"));
    // And it can be turned off again.
    click(cx, "row-suggestion-model-menu");
    click(cx, "model-row-unset-1");
    assert_eq!(picked(cx).as_deref(), Some("Off"));
    cx.simulate_keystrokes("escape");
    click(cx, "row-suggestion-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    let model = picked(cx);
    // Subagents': their agent's own until one is picked.
    click(cx, "row-subagent-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert_eq!(picked_for(cx, "row-subagent-model").as_deref(), Some(name));
    click(cx, "row-subagent-model-menu");
    assert!(shown(cx, "model-effort-automatic"));
    click(cx, "model-effort-high");
    assert_eq!(picked_for(cx, "row-subagent-model").unwrap(), format!("{name} · High"));

    stand_in.stop_suggestions("Codex isn’t signed in on this Mac, so Kuvo picks the model here.", Some(("codex-cli", "Codex")));
    section(&workspace, cx, "browser");
    section(&workspace, cx, "new-sessions");
    assert!(shown(cx, "row-suggestion-model-notice"));
    assert_eq!(picked(cx), model, "the model stays picked");
    // Its Sign In leads to that account in Accounts.
    click(cx, "row-suggestion-model-sign-in");
    assert_eq!(view.read_with(cx, |view, _| view.place()), kuvo::settings::ACCOUNTS);
}

#[gpui::test]
fn an_older_computer_has_no_row_for_suggestions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.without_suggestions();
    let (workspace, cx) = open(cx, stand_in);
    let view = section(&workspace, cx, "new-sessions");
    let cards = view.read_with(cx, |view, _| view.page_cards());
    assert!(cards.last().is_some_and(|(_, rows)| rows.contains(&"row-subagent-model".to_owned()) && !rows.contains(&"row-suggestion-model".to_owned())));
}

/// The switch belongs to the window's computer, even after looking at a peer.
#[gpui::test]
fn general_shows_and_hides_the_local_icon(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    side(&workspace, cx, Side::Computer);
    pick(&workspace, cx, "devbox");
    click(cx, "setting-general");
    click(cx, "row-tray-switch");
    click(cx, "setting-notifications");
    click(cx, "setting-general");
    click(cx, "row-tray-switch");
    assert_eq!(bodies(&stand_in, "PUT", "kuvo/box/tray"), vec![json!({"enabled":false}), json!({"enabled":true})]);
    assert!(stand_in.peer_box("key_devbox").unwrap().seen_at("PUT", "kuvo/box/tray").is_empty());
}

/// The page says each bot once: an item's sheet still offers every one, by its name or computer, also
/// one heard of while it's open, and the import sheet says whose bots may be missing.
#[gpui::test]
fn an_items_sheet_offers_the_pages_bots_and_those_heard_of_since(cx: &mut TestAppContext) {
    let _asked = confirming(cx, true);
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    stand_in.with_vault(|vault| {
        vault.access_list(2, false);
        vault.bots_on_three(6, true);
    });
    view.update(cx, |view, cx| view.try_again_tab(cx));
    park(cx);
    click(cx, "row-items-heading-more");
    click(cx, "menu-item-Import from a Password Manager…");
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).expect("the import sheet");
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/1Password-export.1pux".into(), cx));
    park(cx);
    assert!(shown(cx, "vault-import-bots-missing"));
    cx.simulate_keystrokes("escape");
    park(cx);

    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()));
    let page: kuvo_box::settings_pages::Page = serde_json::from_value(stand_in.with_vault(|vault| vault.page())).unwrap();
    let (row, who) = page.action("item-v_github0001", "who").expect("Who Can Use It…");
    let form = who.form.clone().expect("its form");
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", row), action: "who".into(), form: form.into() }, cx));
    park(cx);
    click(cx, "access-add");
    cx.simulate_input("hetzner");
    park(cx);
    assert!(shown(cx, "access-pick-bot-bot_5") && !shown(cx, "access-pick-bot-bot_0"), "found by its computer");
    cx.simulate_keystrokes("escape");
    // All of them now.
    stand_in.with_vault(|vault| vault.bots_on_three(32, false));
    view.update(cx, |view, cx| view.try_again_tab(cx));
    park(cx);
    click(cx, "access-add");
    cx.simulate_input("Watchman");
    park(cx);
    click(cx, "access-pick-bot-bot_31");
    click(cx, "access-accept");
    click(cx, "settings-form-submit");
    stand_in.with_vault(|vault| assert_eq!(vault.sent.last().expect("saved").2["bot-bot_31"], "ask"));
}

/// Access changed from another computer while an item's sheet is open: a row nobody touched here is
/// as it is now, so saving never gives back what was just taken; one picked here keeps its pick.
#[gpui::test]
fn an_open_access_sheet_follows_what_changed_elsewhere(cx: &mut TestAppContext) {
    let _asked = confirming(cx, true);
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    stand_in.with_vault(|vault| {
        vault.access_list(2, false);
        vault.bots_on_three(6, false);
    });
    view.update(cx, |view, cx| view.try_again_tab(cx));
    park(cx);
    let page: kuvo_box::settings_pages::Page = serde_json::from_value(stand_in.with_vault(|vault| vault.page())).unwrap();
    let (row, who) = page.action("item-v_github0001", "who").expect("Who Can Use It…");
    let form = who.form.clone().expect("its form");
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", row), action: "who".into(), form: form.into() }, cx));
    park(cx);
    let values = |cx: &mut VisualTestContext| {
        let values = view.read_with(cx, |view, cx| view.form().expect("still open").read(cx).values(cx));
        ["bot-bot_1", "bot-bot_3", "bot-bot_5"].map(|id| values[id].as_str().unwrap().to_owned())
    };
    assert_eq!(values(cx), ["own", "ask", "no"]);
    let sheet = view.read_with(cx, |view, _| view.form().cloned()).unwrap();
    sheet.update(cx, |sheet, cx| sheet.pick("bot-bot_5", json!("ask"), cx));
    let change = |cx: &mut VisualTestContext, bot: &str, how: &str| {
        stand_in.with_vault(|vault| vault.access_changed("item-v_github0001", bot, how));
        view.update(cx, |view, cx| view.try_again_tab(cx));
        park(cx);
    };
    change(cx, "bot_1", "ask");
    assert_eq!(values(cx), ["ask", "ask", "ask"]);
    // Taken away there: gone here too, and still among those that can be added.
    change(cx, "bot_3", "no");
    assert_eq!(values(cx), ["ask", "no", "ask"]);
    assert!(shown(cx, "access-mode-bot-bot_1") && !shown(cx, "access-mode-bot-bot_3"));
    click(cx, "settings-form-submit");
    let sent = stand_in.with_vault(|vault| vault.sent.last().expect("saved").2.clone());
    assert_eq!((&sent["bot-bot_1"], &sent["bot-bot_3"], &sent["bot-bot_5"]), (&json!("ask"), &json!("no"), &json!("ask")));
}

#[gpui::test]
fn vault_access_list_adds_edits_and_removes_before_saving(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_vault(|vault| vault.access_list(0, false));
    let asked = confirming(cx, true);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "vault");
    click(cx, &format!("row-{}-menu", vault_item("GitHub")));
    click(cx, "menu-item-Who Can Use It…");
    assert!(shown(cx, "access-empty"));
    click(cx, "access-add");
    cx.simulate_input("Watch");
    park(cx);
    assert!(!shown(cx, "access-pick-bot-bot_0"));
    click(cx, "access-pick-bot-bot_2");
    click(cx, "access-accept");
    click(cx, "access-mode-bot-bot_2");
    click(cx, "menu-item-Without asking");
    // (The next with the keyboard alone, from the search.)
    click(cx, "access-add");
    cx.simulate_keystrokes("down enter");
    park(cx);
    click(cx, "access-mode-bot-bot_0");
    click(cx, "menu-item-Remove");
    assert!(!shown(cx, "access-mode-bot-bot_0"));
    click(cx, "access-pause");
    assert!(shown(cx, "access-paused"));
    assert!(vault_sent(&stand_in).is_empty());
    click(cx, "settings-form-submit");
    assert_eq!(asked.lock().unwrap().len(), 1);
    stand_in.with_vault(|vault| {
        assert_eq!(vault.sent.len(), 1);
        let values = &vault.sent[0].2;
        assert_eq!(values["bot-bot_2"], "own");
        assert_eq!(values["bot-bot_0"], "no");
        assert_eq!(values["paused"], true);
    });
}

#[gpui::test]
fn vault_access_list_keeps_actions_visible_in_short_windows(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollEvent, point};
    for appearance in [Appearance::Light, Appearance::Dark] {
        for (count, paused) in [(0, false), (12, false), (2, true)] {
            let stand_in = StandIn::at(Replies::Never, NOW);
            stand_in.with_vault(|vault| vault.access_list(count, paused));
            let (workspace, cx) = open(cx, stand_in.clone());
            section(&workspace, cx, "vault");
            click(cx, &format!("row-{}-menu", vault_item("GitHub")));
            click(cx, "menu-item-Who Can Use It…");
            cx.update(|_, cx| Theme::set_appearance(appearance, cx));
            cx.simulate_resize(size(px(760.), px(420.)));
            park(cx);
            let dialog = bounds(cx, "settings-form").unwrap();
            let save = bounds(cx, "settings-form-submit").unwrap();
            assert!(dialog.top() >= px(0.) && dialog.bottom() <= px(420.));
            assert!(save.bottom() <= dialog.bottom());
            assert_eq!(shown(cx, "access-empty"), count == 0);
            assert_eq!(shown(cx, "access-paused"), paused);
            if count == 12 {
                let area = bounds(cx, "settings-form-body").unwrap();
                cx.simulate_event(ScrollEvent { position: area.center(),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-1500.))), ..Default::default() });
                park(cx);
                let last = bounds(cx, "access-mode-bot-bot_11").unwrap();
                assert!(last.top() >= area.top() && last.bottom() <= area.bottom());
                assert_eq!(bounds(cx, "settings-form-submit").unwrap(),save);
            }
            if paused {
                click(cx, "access-pause");
                click(cx, "settings-form-submit");
                assert_eq!(stand_in.with_vault(|v| v.sent[0].2["paused"].clone()), false);
            }
        }
    }
}

#[gpui::test]
fn vault_access_list_changes_groups_and_project_separately(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_vault(|vault| vault.access_list(2, false));
    let asked = confirming(cx, true);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "vault");
    click(cx, &format!("row-{}-menu", vault_item("GitHub")));
    click(cx, "menu-item-Who Can Use It…");
    click(cx, "access-add");
    click(cx, "access-pick-bot-bot_2");
    click(cx, "access-back");
    assert!(!shown(cx, "access-mode-bot-bot_2"));
    for (search, id) in [("my bots", "bots"), ("every agent", "everyone")] {
        click(cx, "access-add");
        cx.simulate_input(search);
        park(cx);
        click(cx, &format!("access-pick-{id}"));
        if id == "bots" {
            click(cx, "access-mode-bots");
            click(cx, "menu-item-Without asking");
        }
        click(cx, "access-accept");
    }
    click(cx, "access-mode-project-/work/kuvo-web");
    click(cx, "menu-item-Without asking");
    click(cx, "settings-form-submit");
    assert_eq!(asked.lock().unwrap().len(), 1);
    stand_in.with_vault(|v| {
        let saved = &v.sent[0].2;
        assert_eq!(saved["bots"], "own");
        assert_eq!(saved["everyone"], "ask");
        assert_eq!(saved["project-/work/kuvo-web"], "own");
        assert_eq!(saved["bot-bot_0"], "own");
        assert_eq!(saved["bot-bot_1"], "ask");
        assert_eq!(saved["bot-bot_2"], "no");
    });
}

fn sandbox_reach(stand_in: &StandIn, reach: &str) {
    match reach {
        "away" => sandbox_stands(stand_in, json!({"standby":{"words":"Standby"}, "botStatus":{"asleep":true,"words":"Asleep on devbox"}}), json!({"reach":reach})),
        _ => sandbox_stands(stand_in, json!({}), json!({"reach":reach})),
    }
}

/// devbox is a rented sandbox: what its box says of it, and of its row among your computers. Whether
/// your other computers can start work there is known here.
fn sandbox_stands(stand_in: &StandIn, said: Value, row: Value) {
    use kuvo::stand_in::{cloud::{Cloud, Licence, Sandbox}, settings::Away};
    let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some("key_devbox".into());
    (sandbox.said, sandbox.row) = (said, row);
    stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    stand_in.set_everywhere(|said| if said.aways.is_empty() {
        said.aways = vec![Away { key: "key_devbox".into(), name: "devbox".into(), keeps_awake: None, other_computers: true, waiting: Vec::new() }];
    });
}

const WAKE: &str = "kuvo/computers/key_devbox/connect";

#[gpui::test]
fn sleeping_sandbox_keeps_the_tab_and_wakes_only_on_edit(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    let peer = home.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    pick(&workspace, cx, "This Mac");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-fetches")), Some(true));
    assert!(home.seen_at("POST", WAKE).is_empty());
    click(cx, "row-fetches-switch");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    assert!(peer.seen_at("PATCH", "kuvo/settings/worktrees").is_empty());
    assert!(shown(cx, "row-fetches-busy-label"));
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let edits = bodies(&peer, "PATCH", "kuvo/settings/worktrees");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["value"], false);
    assert!(edits[0]["was"].is_string());
    assert!(home.seen_at("PATCH", "kuvo/settings/worktrees").is_empty());
}

#[gpui::test]
fn sleeping_sandbox_keeps_a_change_when_waking_fails(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    let peer = home.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let view = settings(&workspace, cx);
    let before = view.read_with(cx, |view, _| view.row_detail("row-fetches"));
    home.refuse_wakes(Some("Couldn’t wake devbox."));
    click(cx, "row-fetches-switch");
    let pending = view.read_with(cx, |view, _| view.row_detail("row-fetches"));
    assert_ne!(pending, before);
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    cx.executor().advance_clock(std::time::Duration::from_secs(600));
    park(cx);
    assert_eq!(home.seen_at("POST", WAKE).len(), 1, "never again by itself");
    assert!(peer.seen_at("PATCH", "kuvo/settings/worktrees").is_empty());
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-fetches")), pending);
    click(cx, "settings-stale-retry");
    assert_eq!(home.seen_at("POST", WAKE).len(), 2);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-fetches")), pending);
    assert!(peer.seen_at("PATCH", "kuvo/settings/worktrees").is_empty());
    home.refuse_wakes(None);
    click(cx, "settings-stale-retry");
    assert_eq!(home.seen_at("POST", WAKE).len(), 3);
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let edits = bodies(&peer, "PATCH", "kuvo/settings/worktrees");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["value"], false);
}

/// Asleep, waking, slow to wake, not woken, being reached: one page, where only the line under the
/// name changes, and what was never read is a quiet line in its place. Read, it fills in there.
#[gpui::test]
fn a_sandboxs_page_is_the_same_one_however_it_stands(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    let peer = home.peer_box("key_devbox").unwrap();
    for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
        peer.add_settings_section(section, page);
    }
    sandbox_reach(&home, "away");
    let (workspace, cx) = open(cx, home.clone());
    let update = |cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
        park(cx);
    };
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    let line = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.head_said(cx)).expect("its head").words;
    let (switch, last) = ("row-other-computers:key_devbox", "row-other-computers");
    let places = |cx: &mut VisualTestContext, switch: &str| ["settings-tabs", "settings-tab-overview", "settings-tab-projects", "settings-tab-storage", "row-storage", switch]
        .map(|part| bounds(cx, part).unwrap_or_else(|| panic!("{part} isn't on the page")));
    let first = places(cx, switch);
    // (The switch follows what's over it: no hole, no words in the middle.)
    assert_eq!(first[4].bottom(), first[5].top());
    let status = |words: &str| json!({"botStatus":{"asleep":false,"words":words}});
    for (said, row, words) in [
        (status("Waking devbox…"), json!({"reach":"connecting"}), "Waking devbox…"),
        (status("Taking longer than usual…"), json!({"reach":"connecting"}), "Taking longer than usual…"),
        (json!({}), json!({"reach":"connecting"}), "Connecting…"),
    ] {
        sandbox_stands(&home, said, row);
        update(cx);
        assert_eq!(line(cx), words);
        assert_eq!(places(cx, switch), first, "{words}");
        assert!(!shown(cx, "settings-stale") && !shown(cx, "page-loading"), "{words}");
        assert!(!shown(cx, "row-storage-wake"), "{words}: nothing to press meanwhile");
    }
    // Another tab says the same, with its tabs still there.
    click(cx, "settings-tab-storage");
    assert!(shown(cx, "row-unread") && shown(cx, "settings-tabs") && !shown(cx, "page-loading"));
    click(cx, "settings-tab-overview");
    // Just awake, not read yet: nothing goes meanwhile.
    peer.hold_settings_tabs(true);
    sandbox_reach(&home, "connected");
    update(cx);
    assert_eq!(places(cx, switch), first, "just awake");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-storage")).as_deref(), Some("Reading…"));
    peer.hold_settings_tabs(false);
    park(cx);
    assert_eq!(places(cx, last), first, "it fills in where it was");
    assert_ne!(view.read_with(cx, |view, _| view.row_detail("row-storage")).as_deref(), Some("Reading…"));
}

/// A sandbox updates by itself: that it's behind is said only where its update failed.
#[gpui::test]
fn a_sandbox_says_its_behind_only_where_its_update_failed(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    home.setup_update(json!({ "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_devbox", "name": "devbox" }], "behindReasons": { "key_devbox": "Updates when it’s back." } }));
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    for reach in ["away", "connecting", "connected"] {
        sandbox_reach(&home, reach);
        workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
        park(cx);
        assert!(shown(cx, "settings-tabs") && !shown(cx, "notice-behind"), "{reach}");
    }
    let why = "There isn’t enough room there for the new version.";
    home.fleet_update(
        json!({ "target": "0.9.0", "stage": "failed", "phase": "done", "done": 1, "updating": 0, "behind": 1, "failed": 1, "dismissed": false, "failures": [], "shown": false }),
        vec![("key_devbox", json!({ "current": "0.8.0", "target": "0.9.0", "state": "failed", "canRetry": true, "reason": why, "rolledBackTo": null, "nextRetryAt": null, "failedAt": (NOW - 600_000.) as u64, "line": { "words": why, "brief": "Couldn’t update", "tone": "warning" } }))],
    );
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(shown(cx, "notice-behind") && shown(cx, "notice-behind-action"));
}

/// Looking at a sleeping sandbox's page never wakes it, whichever tab and however often it's
/// opened: what was never read says so, with the one button that wakes it.
#[gpui::test]
fn opening_a_sleeping_sandboxs_page_wakes_nothing(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    sandbox_reach(&home, "away");
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-unread") && !shown(cx, "page-loading"));
    for tab in ["overview", "storage", "advanced", "projects"] {
        click(cx, &format!("settings-tab-{tab}"));
    }
    pick(&workspace, cx, "This Mac");
    pick(&workspace, cx, "devbox");
    cx.executor().advance_clock(std::time::Duration::from_secs(600));
    park(cx);
    assert!(home.seen_at("POST", WAKE).is_empty(), "looking wakes nothing");
    let view = settings(&workspace, cx);
    let line = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.head_said(cx)).expect("its head").words;
    assert_eq!(line(cx), "Asleep");
    click(cx, "row-unread-wake");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    assert_eq!(line(cx), "Waking devbox…");
    assert!(!shown(cx, "row-unread-wake"));
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(shown(cx, "row-fetches-switch"));
}

#[gpui::test]
fn sleeping_sandbox_edit_follows_its_computer_when_the_user_moves_on(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    let peer = home.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Worktrees");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-projects");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    click(cx, "row-fetches-switch");
    pick(&workspace, cx, "This Mac");
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    pick(&workspace, cx, "devbox");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    assert_eq!(peer.seen_at("PATCH", "kuvo/settings/worktrees").len(), 1);
    assert!(home.seen_at("PATCH", "kuvo/settings/worktrees").is_empty());
}

#[gpui::test]
fn sleeping_sandbox_overview_keeps_its_tabs_until_an_unread_one_needs_it(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-other-computers"));
    pick(&workspace, cx, "This Mac");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    pick(&workspace, cx, "devbox");
    // (Changed from here while it sleeps: it's kept, and wakes nothing.)
    assert!(shown(cx, "row-other-computers:key_devbox") && shown(cx, "settings-tabs"));
    click(cx, "row-other-computers:key_devbox-switch");
    assert_eq!(home.seen_at("PATCH", "kuvo/settings/away").len(), 1);
    assert!(home.seen_at("POST", WAKE).is_empty());
    click(cx, "settings-tab-projects");
    assert!(shown(cx, "row-unread") && !shown(cx, "page-loading"));
    assert!(home.seen_at("POST", WAKE).is_empty());
    click(cx, "row-unread-wake");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(shown(cx, "row-fetches-switch"));
}

/// A sandbox that was awake once shows its page while it sleeps, also after the app restarts: read
/// here before or not, from what's kept on this device. Nothing is asked of it, and nothing that
/// was read is read again as it wakes.
#[gpui::test]
fn a_sleeping_sandboxs_page_is_there_after_a_restart(cx: &mut TestAppContext) {
    use kuvo::settings::copies;
    let folder = tempfile::tempdir().unwrap();
    let kept = folder.path().join(copies::FOLDER);
    cx.update(|cx| copies::init(Some(kept.clone()), cx));
    let home = StandIn::at(Replies::Never, NOW).with_projects();
    let peer = home.peer_box("key_devbox").unwrap();
    let asked = |peer: &StandIn| peer.seen().iter().filter(|seen| seen.path.starts_with("kuvo/settings")).count();
    sandbox_reach(&home, "connected");
    {
        // Awake while the app is open, and its page never opened.
        let (workspace, cx) = open(cx, home.clone());
        workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
        park(cx);
        let once = asked(&peer);
        assert!((1..=4).contains(&once), "its list and three tabs: {once}");
        // Asleep and awake again: it's asked nothing more.
        for reach in ["away", "connected", "away"] {
            sandbox_reach(&home, reach);
            workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
            park(cx);
        }
        assert_eq!(asked(&peer), once);
        cx.update(|window, _| window.remove_window());
        park(cx);
    }
    let bytes: u64 = std::fs::read_dir(kept.join("key_devbox")).unwrap().map(|file| file.unwrap().metadata().unwrap().len()).sum();
    assert!((500..16_000).contains(&bytes), "what's read once of a sandbox: {bytes} bytes");
    let before = asked(&peer);
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    assert!(shown(cx, "row-storage") && shown(cx, "row-other-computers:key_devbox") && !shown(cx, "row-storage-wake"));
    assert!(view.read_with(cx, |view, _| view.row_detail("row-storage")).is_some_and(|words| words.contains("free")));
    assert_eq!(view.read_with(cx, |view, cx| view.head_said(cx)).unwrap().words, "Asleep · Showing last known settings");
    click(cx, "settings-tab-projects");
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-fetches")), Some(true));
    assert_eq!(asked(&peer), before, "nothing is asked of it");
    assert!(home.seen_at("POST", WAKE).is_empty());
    // Changed as it sleeps: shown as made, and it's woken once to take it.
    click(cx, "row-fetches-switch");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert_eq!(bodies(&peer, "PATCH", "kuvo/settings/worktrees").len(), 1);
}

/// The settings file can't be read: every page read from it says so once, in one card, with what
/// helps, and Try Again reads it anew.
#[gpui::test]
fn a_damaged_settings_file_is_said_once_and_try_again_reads_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.damaged = true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = settings(&workspace, cx);
    let card = (String::new(), vec!["row-settings-unread".to_owned()]);
    section(&workspace, cx, "permissions");
    assert_eq!(view.read_with(cx, |view, _| view.page_cards()), std::slice::from_ref(&card));
    assert!(shown(cx, "row-settings-unread-show-file"));
    // Two of this page's sections are read from it.
    section(&workspace, cx, "new-sessions");
    let cards = view.read_with(cx, |view, _| view.page_cards());
    assert_eq!(cards.iter().filter(|each| **each == card).count(), 1, "{cards:?}");
    section(&workspace, cx, "permissions");
    stand_in.settings(|settings| settings.damaged = false);
    click(cx, "row-settings-unread-try-again");
    park(cx);
    assert!(shown(cx, "row-start") && !shown(cx, "row-settings-unread"));
    assert!(stand_in.seen().iter().all(|seen| seen.method != "POST" || !seen.path.contains("read-again")), "nothing is changed for it");
}
