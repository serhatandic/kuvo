//! Settings as someone uses it, against the stand-in box (nothing real is reached, no key is
//! real): your own settings and a computer's, each with its sidebar; the computer picker (a
//! machine, one that's away); pages drawn from the box's description, each change going to the
//! box from the row's revision; the search, on its side and across; and
//! signing in each way the box offers (in the browser, with a device code, a code pasted back, a
//! key, credentials with a form, an agent installed first), failing, giving up, and signing out.
//! Clicks and keys go through the window; a sign-in is followed on the test's own clock.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::{SettingsView, Side};
use kuvo::settings::sign_in::{CHOICES_SHOWN, CODE_CONFIRMATION, POLL, SignIn, Step};
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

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
    // (Active, as the app's window is when you use it: a field is only left in an active one.)
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(1800.)));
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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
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
        click(cx, "rail-settings");
    }
}

/// The computer shown's settings, on the tab that draws the section `name` (one that's the same
/// on all your computers, on its topic).
fn section(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) -> Entity<SettingsView> {
    let id = name.to_lowercase().replace(' ', "-");
    if let Some((topic, _)) = kuvo::settings::layout::SHARED.iter().find(|(_, shared)| *shared == id) {
        let view = side(workspace, cx, Side::Yours);
        click(cx, &format!("setting-{topic}"));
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

fn step(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Option<Step> {
    view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).step().clone()))
}

/// The sign-in's clock moves on: the box is asked how it goes.
fn tick(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(POLL);
    cx.run_until_parked();
}

/// Signs in to another of OpenCode's accounts from its row, as to any agent's: its sign-in sheet,
/// searched for `typed`, the first one found.
fn choose_opencode_provider(cx: &mut VisualTestContext, typed: &str) {
    click(cx, "account-opencode-agent-add-another-account");
    assert!(shown(cx, "sign-in-search"), "searched first");
    cx.simulate_input(typed);
    cx.run_until_parked();
    click(cx, "sign-in-choice-0");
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
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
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
    assert!(shown(cx, "settings-tabs") && shown(cx, "row-state"), "its Overview");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Overview"));
    // Only the tab on screen asks the box anything.
    assert!(stand_in.seen_at("GET", "kuvo/settings/browser").is_empty());
    for (tab, row) in [("accounts", "account-claude-code"), ("agents", "model-0"), ("permissions", "row-default-mode"), ("browser", "row-search-engine")] {
        click(cx, &format!("settings-tab-{tab}"));
        assert!(shown(cx, row), "{tab} shows {row}");
    }
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Browser"));
    // Archived sessions are the sessions list's filter, skills Marketplace's.
    for gone in ["archived", "skills", "clock"] {
        assert!(!shown(cx, &format!("settings-tab-{gone}")), "no {gone} tab");
    }
    // Back goes to the tab before; the Settings button keeps where it was.
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert!(shown(cx, "row-default-mode"));
    click(cx, "rail-sessions");
    click(cx, "rail-settings");
    assert!(shown(cx, "row-default-mode"), "Permissions, as it was left");
}

/// The user's (#997): "the settings view is reset when I switch to another tab and get back."
/// Settings comes back as it was left, to the page and where it was scrolled: your own, or a
/// computer's (under Computers, at its section). A computer's Settings row opens the section
/// last open in its settings; Settings' "Computer settings" row goes to the computer's
/// settings as Computers has them.
#[gpui::test]
fn settings_comes_back_as_it_was_left_after_another_area(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    // A computer's settings, at Browser; then Sessions; then the Settings button: where it was.
    section(&workspace, cx, "Browser");
    click(cx, "rail-sessions");
    click(cx, "rail-settings");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert!(shown(cx, "row-search-engine"), "its Browser, as it was left");
    // A topic, then the computer again: the tab last open there, not its first.
    click(cx, "setting-appearance");
    click(cx, "settings-computer-here");
    assert!(shown(cx, "row-search-engine"), "its last tab");
    // Another computer's page in Computers opens its settings, at the tab open here.
    click(cx, "rail-computers");
    click(cx, "computer-key_devbox");
    click(cx, "computer-settings");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert_eq!(title(&workspace, cx).as_deref(), Some("devbox · Browser"));
}

/// A computer's settings are its own (#997): a flaky connection to it doesn't reset its page
/// (what was read stays, and isn't asked for all over again), and its sections are kept while
/// another computer's settings are shown.
#[gpui::test]
fn a_computers_settings_stay_through_a_flaky_connection_and_another_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    assert!(shown(cx, "row-never-staging.example"));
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
        cx.run_until_parked();
    }
    assert!(shown(cx, "row-never-staging.example"), "devbox's page, as it was");
    assert_eq!(devbox.seen_at("GET", "kuvo/settings").len(), sections_read, "its sections kept, not read all over again");
    // This Mac's settings, then devbox's again: devbox's sections as they were left.
    pick(&workspace, cx, "This Mac");
    assert!(shown(cx, "row-never-bank.example"));
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-never-staging.example"));
    assert_eq!(devbox.seen_at("GET", "kuvo/settings").len(), sections_read, "kept while This Mac's were shown");
}

/// A page's scroll comes back with it: each page opens where it was scrolled as it was left.
#[gpui::test]
fn each_settings_page_opens_where_it_was_scrolled(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Permissions");
    // (A short window, so the page scrolls.)
    cx.simulate_resize(size(px(1280.), px(560.)));
    cx.run_until_parked();
    view.update(cx, |view, _| view.scroll_page_to(3));
    cx.run_until_parked();
    section(&workspace, cx, "Browser");
    assert_eq!(view.read_with(cx, |view, _| view.page_scrolled_to()), 0, "another page opens at its top");
    section(&workspace, cx, "Permissions");
    assert_eq!(view.read_with(cx, |view, _| view.page_scrolled_to()), 3, "where it was left");
}

#[gpui::test]
fn the_picker_shows_another_computers_settings_and_leaves_the_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Permissions");
    let devbox_line = Some("Their bots and agents can start sessions on devbox.".to_owned());
    let own_line = Some(format!("Their bots and agents can start sessions on {}.", kuvo::stand_in::NAME));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-other-computers")), own_line);
    pick(&workspace, cx, "devbox");
    // The same section, read from the machine's own box: its name in its words.
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    assert_eq!(devbox.seen_at("GET", "kuvo/settings/permissions").len(), 1);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-other-computers")), devbox_line);
    // Only Settings changed: the window still shows this Mac.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.box_name().to_string()), "This Mac");
    // A change there goes to the machine's box, never this Mac's.
    click(cx, "row-other-computers-switch");
    assert_eq!(bodies(&devbox, "PATCH", "kuvo/settings/permissions").len(), 1);
    assert!(stand_in.seen_at("PATCH", "kuvo/settings/permissions").is_empty());
    // Its own pages (Accounts) are that box's too.
    section(&workspace, cx, "Accounts");
    assert_eq!(devbox.seen_at("GET", "kuvo/accounts/catalog").len(), 1, "one catalog from devbox");
    assert!(devbox.seen_at("GET", "kuvo/sign-in/accounts").is_empty());
    // Back goes to this Mac's settings again.
    section(&workspace, cx, "Permissions");
    pick(&workspace, cx, "This Mac");
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-other-computers")), own_line);
}

#[gpui::test]
fn a_computer_thats_away_or_not_reached_says_so_and_is_asked_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "studio-mini");
    // Nothing was ever read from it: the box's quiet empty state, with Try Again (#994).
    assert!(shown(cx, "settings-unreached") && shown(cx, "settings-unreached-retry") && !shown(cx, "row-search-engine"));
    assert_eq!(title(&workspace, cx).as_deref(), Some("studio-mini"));
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.stale_line()).map(|(words, _)| words).as_deref(), Some("Can’t reach studio-mini yet"));
    assert!(!shown(cx, "settings-tabs") && !shown(cx, "row-search-engine"), "none of its tabs are listed");
    // Try Again asks the window's box to reach it again: Refreshing… while it's being reached,
    // never "tried" before that's over.
    click(cx, "settings-unreached-retry");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_studio/connect").len(), 1);
    assert!(shown(cx, "settings-unreached-refreshing") && !shown(cx, "settings-unreached-tried"));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.stale_retrying()), "still being reached");
    // One on an older Kuvo says what brings it up to date.
    pick(&workspace, cx, "old-mini");
    assert!(shown(cx, "settings-away"));
    // One this app can't reach from here yet says that plainly, and nothing is read through this Mac.
    stand_in.forget_peers();
    let before = stand_in.seen().len();
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "settings-away"));
    assert_eq!(stand_in.seen().len(), before);
    // Add a Machine… goes to the Computers area's.
    click(cx, "settings-add-machine");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Computers);
    assert!(shown(cx, "add-machine-page"));
}

#[gpui::test]
fn the_rails_accounts_and_usage_are_the_windows_computers_whichever_settings_shows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "studio-mini");
    assert!(shown(cx, "settings-unreached"));
    click(cx, "rail-sessions");
    // Accounts, from anywhere in the window, is this window's computer's.
    cx.dispatch_action(kuvo::area::ShowAccounts);
    cx.run_until_parked();
    assert!(shown(cx, "account-claude-code") && !shown(cx, "settings-away") && !shown(cx, "settings-unreached"));
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.computer_name()), "This Mac");
}

#[gpui::test]
fn a_computer_removed_while_its_settings_show_gives_way_to_the_windows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-never-staging.example"));
    // Removed (from another of your computers, say): the list comes back without it.
    stand_in.computers_alone();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert!(shown(cx, "row-never-bank.example") && !shown(cx, "row-never-staging.example"), "this Mac's own page, read afresh");
    // A change now is this Mac's, never the one that left's.
    click(cx, "row-tidies-switch");
    assert_eq!(stand_in.seen_at("PATCH", "kuvo/settings/browser").len(), 1);
    assert!(stand_in.peer_box("key_devbox").expect("devbox").seen_at("PATCH", "kuvo/settings/browser").is_empty());
    // Back, to the place kept from when it was there, is the window's too: nothing waits forever.
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert!(!shown(cx, "settings-away") && !shown(cx, "note-sections"));
}

/// Accounts is the computer's accounts and their notices: no link to Insights (it's in the rail),
/// and nothing about a service Kuvo hasn't (#5175, #5210).
#[gpui::test]
fn accounts_has_no_insights_link_and_says_nothing_of_devin(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    assert!(shown(cx, "account-claude-code") && shown(cx, "notice-almost-out"));
    assert!(!shown(cx, "settings-open-insights"));
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Devin"));
}

#[gpui::test]
fn sections_that_couldnt_be_read_say_so_and_are_asked_for_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings_readable(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    side(&workspace, cx, Side::Computer);
    assert!(shown(cx, "note-sections") && shown(cx, "settings-sections-problem"));
    // What the desktop app draws itself still opens.
    click(cx, "settings-tab-accounts");
    assert!(shown(cx, "account-claude-code"));
    // The box answers again: coming back to its settings reads them.
    stand_in.settings_readable(true);
    click(cx, "setting-general");
    click(cx, "settings-computer-here");
    assert!(shown(cx, "settings-tab-permissions") && !shown(cx, "settings-sections-problem"));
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

/// Permissions' first row is where new sessions' mode is changed, of the modes it can start in here
/// (Full Access once it's confirmed in a conversation), and there's no row of its own for Full
/// Access (#5210).
#[gpui::test]
fn new_sessions_mode_is_changed_on_permissions_first_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Permissions");
    assert!(!shown(cx, "row-full-access"));
    assert!(shown(cx, "row-default-mode-segment-1") && !shown(cx, "row-default-mode-segment-2"));
    click(cx, "row-default-mode-segment-1");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/permissions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("default-mode"), json!("acceptEdits")));
    assert!(!shown(cx, "settings-problem"));
    // Not again on the Agents tab.
    section(&workspace, cx, "new-sessions");
    assert!(shown(cx, "row-agent") && !shown(cx, "row-mode"));
}

#[gpui::test]
fn new_sessions_agent_menu_is_short_choices_with_bare_marks_and_the_check_at_the_end(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    // The row says what Automatic is; the choices are names alone, never cut short.
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-agent")).as_deref(), Some("The coding agent a new session starts on. Automatic: the one your model for new sessions runs on."));
    click(cx, "row-agent-menu");
    for agent in ["Automatic", "OpenCode", "Claude Code", "Codex", "Cursor", "Grok"] {
        assert!(shown(cx, &format!("menu-item-{agent}")) && !shown(cx, &format!("menu-item-{agent}-description")), "{agent}");
    }
    // Each agent's mark, bare; Automatic has none.
    assert!(shown(cx, "menu-item-Claude Code-mark") && shown(cx, "menu-item-Codex-mark") && !shown(cx, "menu-item-Automatic-mark"));
    // The check is at the end of the chosen row, after its name; the names start together.
    let (row, check) = (bounds(cx, "menu-item-Automatic").unwrap(), bounds(cx, "menu-item-Automatic-check").unwrap());
    assert!(check.left() > row.center().x && check.right() <= row.right(), "{check:?} in {row:?}");
    assert!(!shown(cx, "menu-item-Codex-check"));
    click(cx, "menu-item-Codex");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("agent"), json!("codex-cli")));
}

#[gpui::test]
fn every_settings_menu_has_its_check_at_the_end(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "new-sessions");
    click(cx, "row-thinking-menu");
    let (row, check) = (bounds(cx, "menu-item-The Model’s Own").unwrap(), bounds(cx, "menu-item-The Model’s Own-check").unwrap());
    assert!(check.left() > row.center().x, "{check:?} in {row:?}");
}

#[gpui::test]
fn a_row_changed_since_it_was_read_is_turned_down_and_the_page_shows_what_it_is_now(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Browser");
    // Another app turned it off meanwhile.
    stand_in.set_browser_setting("tidiesAgentTabs", json!(false));
    click(cx, "row-tidies-switch");
    assert!(shown(cx, "settings-problem"));
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("It changed since you read it."));
    // The page is the box's now: the next flip is from its revision, and turns it on.
    click(cx, "row-tidies-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/browser");
    assert_eq!(sent.len(), 2);
    assert_eq!((sent[0]["value"].clone(), sent[1]["value"].clone()), (json!(false), json!(true)));
    assert_ne!(sent[0]["was"], sent[1]["was"]);
    assert!(!shown(cx, "settings-problem"));
    // A change to one row never turns down another's.
    stand_in.set_browser_setting("offersToSave", json!(false));
    click(cx, "row-search-engine-menu");
    click(cx, "menu-item-Kagi");
    assert!(!shown(cx, "settings-problem"));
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
    for row in ["row-proxy", "row-keep", "row-projects", "row-token", "row-key", "row-reads", "row-rules", "row-docs", "row-pair", "row-background", "row-later", "row-cache", "row-hosts", "row-hosts-empty"] {
        assert!(shown(cx, row), "{row}");
    }
    let last = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/settings/samples").last().cloned().unwrap_or_default();
    // A field: typed, and saved with Return, from the row's revision.
    click(cx, "row-proxy-field");
    cx.simulate_input("  http://proxy.example:8080  ");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!((last(&stand_in)["row"].clone(), last(&stand_in)["value"].clone()), (json!("proxy"), json!("http://proxy.example:8080")));
    assert!(last(&stand_in)["was"].as_str().is_some_and(|was| !was.is_empty()));
    // A number's field takes a number: words that aren't one are said, and not sent.
    click(cx, "row-keep-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("soon");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("Keep sessions for takes a number."));
    click(cx, "row-keep-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("14");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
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
    cx.run_until_parked();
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
    assert_eq!(view.read_with(cx, |view, _| view.row_why("row-cache")).as_deref(), Some("A build is using it now."));
    // What only an installed app does says the box's why; a page opens; a section opens in Settings.
    assert_eq!(view.read_with(cx, |view, _| view.row_why("row-background")).as_deref(), Some("Only a Mac keeps working with the app closed."));
    click(cx, "row-docs");
    assert_eq!(cx.opened_url().as_deref(), Some("https://www.kuvo.run/code/docs/settings/?utm_source=kuvo&utm_medium=app&utm_content=settings"));
    click(cx, "row-rules");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Permissions"));
}


/// One search for all of Settings (#5285): your own topics, and every computer's tabs, each
/// computer's found by its own box (`kuvo/settings?q=`). One page of results, grouped by where each
/// lives; a computer that couldn't be asked says it didn't answer, rather than being left out.
#[gpui::test]
fn the_search_asks_every_computer_and_groups_what_it_finds_by_where_it_lives(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    // On This Mac's Permissions: what's elsewhere is found as well.
    section(&workspace, cx, "Permissions");
    click(cx, "settings-search");
    cx.simulate_input("search engine");
    cx.run_until_parked();
    let view = settings(&workspace, cx);
    assert_eq!(title(&workspace, cx).as_deref(), Some("Search"));
    // Each computer's own box was asked, the search's words with it.
    for each in [&stand_in, &devbox] {
        assert!(each.seen_at("GET", "kuvo/settings").iter().any(|seen| seen.path.contains("q=search%20engine")), "{:?}", each.seen_at("GET", "kuvo/settings"));
    }
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["This Mac › Browser".to_owned(), "devbox › Browser".to_owned()]);
    assert!(shown(cx, "found-here-browser-search-engine") && shown(cx, "found-key_devbox-browser-search-engine"));
    assert!(shown(cx, "found-here-browser-browser"), "the section, by the words its box gave it");
    assert!(!shown(cx, "row-default-mode") && !shown(cx, "settings-tabs"), "the page open gives way to the results");
    // Away, and on an older Kuvo: asked nothing, and each says so.
    for (key, name) in [("key_studio", "studio-mini"), ("key_old", "old-mini")] {
        assert!(shown(cx, &format!("search-no-answer-{key}")), "{name}");
        assert!(view.read_with(cx, |view, _| view.page_words()).contains(&format!("{name} didn’t answer.")));
    }
    // Your own topics are found here, each under its own name, before the computers.
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("dark");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()).first().map(String::as_str), Some("Appearance"));
    assert!(shown(cx, "found-row-theme"));
    // A computer that couldn't answer says so; the others still show what they found.
    devbox.settings_readable(false);
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("full access");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["This Mac › Permissions".to_owned()]);
    assert!(shown(cx, "search-no-answer-key_devbox"));
    devbox.settings_readable(true);
    // Nothing anywhere says so.
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("zzzz");
    cx.run_until_parked();
    assert!(shown(cx, "settings-nothing-found"));
    // Escape clears it: the page open again.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "row-default-mode") && !shown(cx, "settings-nothing-found"));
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
    cx.simulate_input("full access");
    cx.run_until_parked();
    assert!(shown(cx, "search-no-answer-key_devbox"));
    assert_eq!(asked(&devbox), 0);
    // Reached: asked, and what it finds shows.
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.reach = "connected".into()), cx));
    cx.run_until_parked();
    assert_eq!(asked(&devbox), 1);
    assert!(shown(cx, "found-key_devbox-permissions-permissions") && !shown(cx, "search-no-answer-key_devbox"));
    // Asked and not answering: what's at work there changing asks nobody again.
    devbox.settings_readable(false);
    cx.simulate_input(" ask");
    cx.run_until_parked();
    assert!(shown(cx, "search-no-answer-key_devbox"));
    let (here, there) = (asked(&stand_in), asked(&devbox));
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.working_title = Some("Nightly test run".into())), cx));
    cx.run_until_parked();
    assert_eq!((asked(&stand_in), asked(&devbox)), (here, there));
}

#[gpui::test]
fn a_result_opens_its_page_at_its_row_on_its_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    // (A short window, so the row is down the page.)
    cx.simulate_resize(size(px(1280.), px(560.)));
    side(&workspace, cx, Side::Yours);
    click(cx, "settings-search");
    // (A row last on devbox's Permissions, below the fold.)
    cx.simulate_input("use skills");
    cx.run_until_parked();
    click(cx, "found-key_devbox-permissions-when-skill");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.place()), "box/key_devbox/permissions");
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert!(!view.read_with(cx, |view, _| view.is_searching()), "the search is left");
    // Scrolled to its row (not the page's top), drawn.
    assert!(view.read_with(cx, |view, _| view.page_scrolled_to()) > 0);
    assert!(shown(cx, "row-when-skill"), "landed on the row");
    // One of your own: its topic, at its row.
    click(cx, "settings-search");
    cx.simulate_input("dark");
    cx.run_until_parked();
    click(cx, "found-row-theme");
    assert_eq!(view.read_with(cx, |view, _| view.place()), "yours/appearance");
    assert!(shown(cx, "row-theme"));
    // Picking from the sidebar leaves the search too.
    click(cx, "settings-search");
    cx.simulate_input("full access");
    cx.run_until_parked();
    click(cx, "setting-general");
    assert!(!view.read_with(cx, |view, _| view.is_searching()) && shown(cx, "row-editor"));
}

// MARK: Accounts

#[gpui::test]
fn accounts_lists_the_agents_and_their_accounts_as_the_box_says_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    assert!(shown(cx, "settings-title") && !shown(cx, "settings-whose"));
    // One list: each agent, its accounts right under it. OpenCode's are the providers it's
    // signed in to; the others are chosen in the sign-in sheet, never rows of their own.
    let rows = ["account-claude-code", "account-claude-code@w0rk1a2b", "account-codex-cli", "account-antigravity", "account-cursor", "account-grok-cli", "account-opencode-agent", "account-github-copilot", "account-openrouter", "account-gitlab"];
    let listed: Vec<String> = view.read_with(cx, |view, _| view.page_rows()).into_iter().filter(|key| key.starts_with("account-")).collect();
    assert_eq!(listed, rows, "in the box's order");
    for left_out in ["account-anthropic", "account-groq", "account-openai", "account-amazon-bedrock"] {
        assert!(!shown(cx, left_out), "{left_out}: not signed in, it's the sign-in sheet's");
    }
    let page = view.read_with(cx, |view, _| view.page_words());
    assert!(!page.contains("Add a Provider") && !page.contains("Providers"), "no sections apart: {page}");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("account-github-copilot")).as_deref(), Some("OpenCode · GitHub Copilot"));
    // Only those the box says Accounts lists (`listed`): a web search service, an MCP server's
    // sign-in and the engine's own way to Claude's plan are left out, as it says.
    for left_out in ["account-tavily", "account-linear", "account-claude-agent"] {
        assert!(!shown(cx, left_out), "{left_out}");
    }
    // Each one's mark is the box's `service`; one it names none for shows its letter.
    for marked in ["account-claude-code", "account-codex-cli", "account-opencode-agent", "account-github-copilot", "account-openrouter"] {
        assert!(shown(cx, &format!("{marked}-mark")), "{marked}");
    }
    assert!(shown(cx, "account-gitlab-initial") && !shown(cx, "account-gitlab-mark"));
    // Signed in, ended, never: each says so, with the box's ways.
    assert!(shown(cx, "account-antigravity-sign-in-again"), "an agent whose sign-in ended");
    assert!(shown(cx, "account-gitlab-sign-in-again") && shown(cx, "account-gitlab-disconnect"), "an engine plan the box says ended");
    // One that ended says so inside its own row, as the one notice (#339): its warning glyph and
    // the box's line, not amber words.
    assert!(shown(cx, "account-gitlab-needs-you") && shown(cx, "account-gitlab-needs-you-icon"), "the ended sign-in's notice in its row");
    assert!(!shown(cx, "account-codex-cli-needs-you"), "none on one that's fine");
    assert!(shown(cx, "account-cursor-sign-in"));
    assert!(shown(cx, "account-grok-cli-install"));
    assert!(shown(cx, "account-opencode-agent-add-another-account"));
    // What each offers is the box's `actions`, no more: the agent's own sign-in has no Remove
    // Account (only one you added does), and one signed in from where nothing's kept, no Disconnect.
    click(cx, "account-claude-code-menu");
    assert!(shown(cx, "menu-item-Sign In Again…") && !shown(cx, "menu-item-Remove Account…"));
    cx.simulate_keystrokes("escape");
    click(cx, "account-github-copilot-menu");
    // An active plan offers both refreshing the current sign-in and disconnecting it.
    assert!(shown(cx, "menu-item-Disconnect…") && shown(cx, "menu-item-Sign In Again…"));
    cx.simulate_keystrokes("escape");
    // The coding agents not running: the box's words, and OpenCode's accounts still.
    stand_in.agents_running(false);
    section(&workspace, cx, "Usage");
    section(&workspace, cx, "Accounts");
    assert!(shown(cx, "agents-down"));
    assert!(shown(cx, "account-github-copilot"));
}

/// No agent has a row or a sheet of its own: OpenCode's row is built as Codex's (its mark, its line
/// with its version, the box's buttons, which open the one sign-in sheet), and its accounts, the
/// providers it's signed in to, are rows under it offering what any signed-in account does, as
/// Claude Code's added account under Claude Code's.
#[gpui::test]
fn opencodes_row_has_the_same_structure_as_codexs(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    for (row, name, version) in [("account-codex-cli", "Codex", "0.98.0"), ("account-opencode-agent", "OpenCode", "2.4.4")] {
        assert!(shown(cx, &format!("{row}-mark")), "{row}");
        assert_eq!(view.read_with(cx, |view, _| view.row_title(row)).as_deref(), Some(name));
        let detail = view.read_with(cx, |view, _| view.row_detail(row)).unwrap();
        assert!(detail.ends_with(&format!(" · {version}")), "{row}: {detail}");
    }
    // Its accounts: each a row with a menu of the box's actions, as an added account's.
    for account in ["account-claude-code@w0rk1a2b", "account-github-copilot", "account-openrouter"] {
        assert!(shown(cx, &format!("{account}-menu")), "{account}");
    }
    // One sheet for both: the box's title, nothing else of OpenCode's.
    click(cx, "account-codex-cli-menu");
    click(cx, "menu-item-Sign In Again…");
    assert!(shown(cx, "sign-in"));
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Sign In to Codex".into()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "account-opencode-agent-add-another-account");
    assert!(shown(cx, "sign-in"));
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Sign In to OpenCode".into()));
}

/// The sign-in sheet of an account signed in to through others (OpenCode, through its providers)
/// searches first: a few to choose from, the rest found by typing; one chosen is signed in to by
/// its own ways, and Back returns to choosing.
#[gpui::test]
fn the_sign_in_sheet_searches_the_accounts_to_choose_from_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-opencode-agent-add-another-account");
    assert_eq!(step(&view, cx), Some(Step::Choose));
    assert!(shown(cx, "sign-in-search") && shown(cx, "sign-in-choice-0"));
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().unwrap());
    let found = |cx: &mut VisualTestContext| sheet.read_with(cx, |sheet, cx| sheet.found(cx).into_iter().map(|choice| choice.name).collect::<Vec<_>>());
    assert!(found(cx).len() > CHOICES_SHOWN, "more than are shown at once");
    assert!(shown(cx, &format!("sign-in-choice-{}", CHOICES_SHOWN - 1)) && !shown(cx, &format!("sign-in-choice-{}", CHOICES_SHOWN)));
    // Typed: what it finds, by name; Return takes the first.
    cx.simulate_input("deep");
    cx.run_until_parked();
    assert_eq!(found(cx), ["DeepSeek"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(matches!(step(&view, cx), Some(Step::Key(_))), "its only way is a key");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.title()), "Add Key · DeepSeek");
    // Back: choosing again, as it was.
    click(cx, "sign-in-back");
    assert_eq!(step(&view, cx), Some(Step::Choose));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.title()), "Sign In to OpenCode");
    // One with several ways: its ways, then Back to them, then to choosing.
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("anthropic");
    cx.run_until_parked();
    click(cx, "sign-in-choice-0");
    assert_eq!(step(&view, cx), Some(Step::Choose));
    assert!(shown(cx, "sign-in-way-0") && !shown(cx, "sign-in-search"));
    click(cx, "sign-in-way-2");
    assert!(matches!(step(&view, cx), Some(Step::Key(_))));
    click(cx, "sign-in-back");
    assert!(shown(cx, "sign-in-way-0"));
    click(cx, "sign-in-back");
    assert!(shown(cx, "sign-in-search") && !shown(cx, "sign-in-way-0"));
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/action").is_empty(), "nothing sent while choosing");
    // One that didn't go through: Back to choosing another.
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("poe");
    cx.run_until_parked();
    click(cx, "sign-in-choice-0");
    tick(cx);
    assert!(matches!(step(&view, cx), Some(Step::Failed(_))));
    click(cx, "sign-in-back");
    assert!(shown(cx, "sign-in-search"));
}

/// The coding agents not running on a computer (PROTOCOL.md, "The coding agents' state"): Accounts
/// and Usage say the box's one sentence, once, with no words of the app's in front of it; Try
/// Again posts the box's route and reads the page again. Restarting is a quiet line, not a warning.
/// While the box says the coding agents restart, Accounts reads again a moment on by itself, and
/// lists them once they're back: the restarting line never stays after they are.
#[gpui::test]
fn accounts_read_again_while_the_agents_restart_and_list_them_once_back(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.agents_restarting();
    let client = BoxClient::new(stand_in.clone());
    // Live: read on threads of their own, as the app reads, with its timers.
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.executor().allow_parking();
    cx.simulate_resize(size(px(1280.), px(1800.)));
    cx.run_until_parked();
    side(&workspace, cx, Side::Computer);
    cx.run_until_parked();
    click(cx, "settings-tab-accounts");
    cx.run_until_parked();
    assert!(shown(cx, "note-agents-restarting") && !shown(cx, "account-claude-code"));
    // Back: read again a moment on, by itself.
    stand_in.agents_running(true);
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    assert!(shown(cx, "account-claude-code") && !shown(cx, "note-agents-restarting"));
}

/// While the box says it's still reading its providers, Accounts says the box's sentence and asks
/// again a second on, then more slowly up to every four seconds, and lists them once they come;
/// then it stops asking soon.
#[gpui::test]
fn accounts_ask_again_soon_while_the_providers_are_read_and_list_them_once_read(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.providers_reading(true);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.executor().allow_parking();
    cx.simulate_resize(size(px(1280.), px(1800.)));
    cx.run_until_parked();
    side(&workspace, cx, Side::Computer);
    cx.run_until_parked();
    click(cx, "settings-tab-accounts");
    cx.run_until_parked();
    let reads = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/accounts/catalog").len();
    assert!(shown(cx, "note-engine-down") && !shown(cx, "account-openrouter"));
    let first = reads(&stand_in);
    // A second on, asked again; still reading, two seconds after that.
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 1, "asked again a second on");
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 1, "then more slowly");
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 2, "two seconds on");
    // Then every four seconds, no slower.
    for n in 3..5 {
        cx.executor().advance_clock(std::time::Duration::from_millis(3900));
        cx.run_until_parked();
        assert_eq!(reads(&stand_in), first + n - 1, "not before four seconds");
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(reads(&stand_in), first + n, "every four seconds");
    }
    // Read: the list comes on the next ask, and the asking slows to its usual pace.
    stand_in.providers_reading(false);
    cx.executor().advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 5);
    assert!(shown(cx, "account-openrouter") && !shown(cx, "note-engine-down"));
    cx.executor().advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 5, "no more asking soon once listed");
}

#[gpui::test]
fn the_coding_agents_down_say_the_boxs_sentence_once_with_try_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let words = "The coding agents keep stopping. Kuvo tries again in about 5 minutes.";
    stand_in.agents_down(words, true);
    stand_in.agents_start_works(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let page = view.read_with(cx, |view, _| view.page_words());
    assert_eq!(page.matches(words).count(), 1, "said once: {page}");
    assert!(!page.contains("aren’t running on") && !page.contains("isn’t running on"), "no words of the app's own: {page}");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("agents-down")).as_deref(), Some(words));
    // The engine's accounts are still there.
    assert!(shown(cx, "account-github-copilot") && !shown(cx, "account-claude-code"));

    // Try Again goes to the box's route; still down, its sentence as the box says it now.
    let later = "The coding agents didn't finish starting.";
    stand_in.agents_down(later, true);
    click(cx, "agents-down-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/start").len(), 1);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("agents-down")).as_deref(), Some(later));
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)), None, "its state is the page's, not a problem over it");

    // Usage says the same in the limits' place, with its Try Again, and no notices' error.
    let usage = section(&workspace, cx, "Usage");
    let page = usage.read_with(cx, |view, _| view.page_words());
    assert_eq!(page.matches(later).count(), 1, "said once: {page}");
    assert!(!page.contains("couldn’t be read"), "{page}");
    assert!(shown(cx, "agents-down-try-again"));

    // This time it starts them: the page is read again, the coding agents' accounts listed.
    stand_in.agents_start_works(true);
    let view = section(&workspace, cx, "Accounts");
    click(cx, "agents-down-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/start").len(), 2);
    assert!(!shown(cx, "agents-down") && shown(cx, "account-claude-code"));

    // Down with nothing to try: the sentence alone, no button.
    stand_in.agents_down("The coding agents aren't installed here yet. Kuvo's next update brings them.", false);
    section(&workspace, cx, "Usage");
    section(&workspace, cx, "Accounts");
    assert!(shown(cx, "agents-down") && !shown(cx, "agents-down-try-again"));

    // Restarting: a quiet line in the box's words, not a warning, with no Try Again.
    stand_in.agents_restarting();
    section(&workspace, cx, "Usage");
    section(&workspace, cx, "Accounts");
    assert!(shown(cx, "note-agents-restarting") && !shown(cx, "agents-down"));
    assert_eq!(view.read_with(cx, |view, _| view.page_words()).matches("The coding agents are restarting. This takes a few seconds.").count(), 1);
}

#[gpui::test]
fn signing_in_in_the_browser_follows_the_box_until_it_goes_through(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-gitlab-sign-in-again");
    // Its one way starts at once: the page opens, and it waits.
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    // Started through the box, which starts it on its engine.
    let started = stand_in.seen_at("POST", "kuvo/sign-in/start");
    assert_eq!(started.iter().map(|seen| (seen.path.as_str(), seen.body.clone())).collect::<Vec<_>>(), vec![("kuvo/sign-in/start?integration=gitlab", Some(json!({ "methodID": "browser" })))]);
    assert!(stand_in.seen_at("POST", "api/integration/gitlab/connect/oauth").is_empty());
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("https://sign-in.stand-in.invalid/gitlab")));
    assert!(shown(cx, "sign-in-waiting"));
    tick(cx);
    assert!(stand_in.seen_at("GET", "kuvo/sign-in/status").len() == 1, "asked how it goes");
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    click(cx, "sign-in-done");
    assert!(!shown(cx, "sign-in"));
    // Read again: signed in, no longer ended, and its notice gone by itself.
    assert!(!shown(cx, "account-gitlab-sign-in-again"));
    assert!(!shown(cx, "account-gitlab-needs-you"));
    click(cx, "account-gitlab-menu");
    assert!(shown(cx, "menu-item-Disconnect…"));
}

#[gpui::test]
fn a_device_code_is_shown_and_copied_after_disconnecting(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Accounts");
    // Disconnect is asked first, then goes to the box's route.
    click(cx, "account-github-copilot-menu");
    click(cx, "menu-item-Disconnect…");
    assert!(shown(cx, "settings-confirm"));
    assert!(stand_in.seen_at("POST", "kuvo/accounts/github-copilot/forget").is_empty());
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/accounts/github-copilot/forget").len(), 1);
    // Signed out, it's no row: signed in to again from OpenCode's, with its device code, as the
    // box says it apart when it starts the sign-in (the engine leaves it in its page's address,
    // which this never reads).
    assert!(!shown(cx, "account-github-copilot"));
    let view = settings(&workspace, cx);
    choose_opencode_provider(cx, "copilot");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    assert!(matches!(step(&view, cx), Some(Step::Waiting { attempt, .. }) if attempt.user_code.as_deref() == Some("WDJB-MJHT")));
    assert!(shown(cx, "sign-in-user-code"));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("WDJB-MJHT"), "copied for the page");
}

/// One sign-in for every agent (#968): where the box says it ends on a code to paste back
/// (Claude Code's), the field is there at once, focused, with Continue, and nothing to open first;
/// where it comes back by itself (Codex), there's no field, only a quiet wait; either way one
/// thing to do if the page didn't open, and the ×.
#[gpui::test]
fn a_code_sign_in_shows_a_focused_field_at_once_and_one_without_shows_none(cx: &mut TestAppContext) {
    use gpui::Focusable as _;
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-claude-code-menu");
    click(cx, "menu-item-Sign In Again…");
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code"), "the field and Continue, at once");
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().expect("the sign-in"));
    assert!(cx.update(|window, cx| sheet.read(cx).code_field().focus_handle(cx).is_focused(window)), "focused, to paste straight in");
    assert!(!shown(cx, "sign-in-waiting"));
    assert!(shown(cx, "sign-in-open") && shown(cx, "sign-in-x"));
    // Typed straight in, as it was focused: it goes to the box.
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    click(cx, "sign-in-done");

    click(cx, "account-codex-cli-menu");
    click(cx, "menu-item-Sign In Again…");
    click(cx, "sign-in-way-0");
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    assert!(!shown(cx, "sign-in-code") && !shown(cx, "sign-in-send-code"), "nothing to paste");
    assert!(shown(cx, "sign-in-waiting") && shown(cx, "sign-in-open"));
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

/// Codex's sign-in, started from Accounts: the attempt it waits on.
fn sign_in_to_codex(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> kuvo_box::accounts::Attempt {
    click(cx, "account-codex-cli-menu");
    click(cx, "menu-item-Sign In Again…");
    click(cx, "sign-in-way-0");
    let Some(Step::Waiting { attempt, .. }) = step(view, cx) else { panic!("the sign-in should be waiting") };
    attempt
}

/// A sign-in on another computer whose page this computer passes back (#923, #5362): only the
/// wait, with pasting a quiet choice, and it finishes by itself when the browser comes back.
#[gpui::test]
fn a_sign_in_on_another_computer_finishes_by_itself_when_its_page_is_passed_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let port = free_port();
    stand_in.set_sign_in_return_port(port);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let attempt = sign_in_to_codex(&view, cx);
    assert_eq!(bodies(&stand_in, "POST", "kuvo/sign-in/start").last().map(|body| body["browserReturn"].clone()), Some(json!(true)), "asked to pass its page back");
    assert_eq!(attempt.browser_return, Some(kuvo_box::accounts::BrowserReturn::Waiting));
    assert!(!shown(cx, "sign-in-code") && !shown(cx, "sign-in-send-code") && !shown(cx, "sign-in-reason"), "no field: it finishes by itself");
    assert!(shown(cx, "sign-in-line") && shown(cx, "sign-in-waiting") && shown(cx, "sign-in-paste-instead") && shown(cx, "sign-in-open"));
    tick(cx);
    assert!(!shown(cx, "sign-in-code") && shown(cx, "sign-in-paste-instead"), "still waiting, as its status says");
    // Paste the Address Instead opens the field, focused; this computer still waits meanwhile.
    click(cx, "sign-in-paste-instead");
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code") && !shown(cx, "sign-in-paste-instead"));
    assert!(!shown(cx, "sign-in-reason"), "nothing went wrong");
    let state = format!("stand-in-{}", attempt.id);
    assert!(browser_comes_back(port, &format!("/callback?state={state}&code=synthetic")).starts_with("HTTP/1.1 200"), "the page loads");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/sign-in/return").len(), 1, "passed to the computer being signed in");
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(), "the port is let go");
}

/// Where this computer can't pass the page back (another app holds its port), the field is there
/// at once, focused, saying why; the pasted address finishes it.
#[gpui::test]
fn a_sign_in_on_another_computer_opens_the_field_with_why_when_its_page_cant_be_passed_back(cx: &mut TestAppContext) {
    use gpui::Focusable as _;
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let busy = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = busy.local_addr().unwrap().port();
    stand_in.set_sign_in_return_port(port);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let attempt = sign_in_to_codex(&view, cx);
    assert_eq!(attempt.browser_return, Some(kuvo_box::accounts::BrowserReturn::PortBusy(port)));
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code") && shown(cx, "sign-in-reason"), "the field at once, with why");
    assert!(!shown(cx, "sign-in-paste-instead") && !shown(cx, "sign-in-waiting"));
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().expect("the sign-in"));
    assert!(cx.update(|window, cx| sheet.read(cx).code_field().focus_handle(cx).is_focused(window)), "focused, to paste straight in");
    assert_eq!(sheet.read_with(cx, |sheet, cx| sheet.code_field().read(cx).placeholder_text().to_owned()), "Paste the address");
    tick(cx);
    assert!(shown(cx, "sign-in-reason"), "still said after its status");
    cx.simulate_input(&format!("http://127.0.0.1:{port}/callback?state=stand-in-{}&code=synthetic", attempt.id));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    drop(busy);
}

/// The page came back, but the computer being signed in turned it down: the field opens by
/// itself, focused, saying why.
#[gpui::test]
fn a_page_return_the_other_computer_turns_down_opens_the_field_with_why(cx: &mut TestAppContext) {
    use gpui::Focusable as _;
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let port = free_port();
    stand_in.set_sign_in_return_port(port);
    stand_in.refuse_sign_in_returns();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let attempt = sign_in_to_codex(&view, cx);
    assert!(!shown(cx, "sign-in-code") && shown(cx, "sign-in-paste-instead"), "waiting first");
    assert!(browser_comes_back(port, &format!("/callback?state=stand-in-{}&code=synthetic", attempt.id)).starts_with("HTTP/1.1 400"));
    tick(cx);
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-reason") && !shown(cx, "sign-in-paste-instead") && !shown(cx, "sign-in-waiting"), "the field, with why");
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().expect("the sign-in"));
    assert!(cx.update(|window, cx| sheet.read(cx).code_field().focus_handle(cx).is_focused(window)), "focused, to paste straight in");
}

/// An agent whose sign-in always ends on a code its page prints (Antigravity's, on another
/// computer) keeps its field at once, with nothing to say why and no waiting on a page; Claude
/// Code's, whose own page comes back to this computer there, waits like any other.
#[gpui::test]
fn a_code_sign_in_on_another_computer_keeps_its_field_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.set_sign_in_return_port(free_port());
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-antigravity-sign-in-again");
    let Some(Step::Waiting { attempt, .. }) = step(&view, cx) else { panic!("the sign-in should be waiting") };
    assert_eq!(attempt.mode, "code");
    assert_eq!(attempt.browser_return, None, "its page doesn't come back to this computer");
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code"));
    assert!(!shown(cx, "sign-in-reason") && !shown(cx, "sign-in-paste-instead") && !shown(cx, "sign-in-waiting"));
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    click(cx, "sign-in-done");

    click(cx, "account-claude-code-menu");
    click(cx, "menu-item-Sign In Again…");
    let Some(Step::Waiting { attempt, .. }) = step(&view, cx) else { panic!("the sign-in should be waiting") };
    assert_eq!(attempt.browser_return, Some(kuvo_box::accounts::BrowserReturn::Waiting));
    assert!(!shown(cx, "sign-in-code") && shown(cx, "sign-in-paste-instead"), "Claude Code's own page comes back here");
}

#[gpui::test]
fn a_code_pasted_back_finishes_an_agents_sign_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-claude-code-menu");
    click(cx, "menu-item-Sign In Again…");
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    let started: Vec<String> = stand_in.seen_at("POST", "kuvo/sign-in/start").into_iter().map(|seen| seen.path).collect();
    assert_eq!(started, vec!["kuvo/sign-in/start?integration=claude-code&agents=1".to_owned()], "through the box, on the agents' bridge");
    cx.simulate_input("wrong-code");
    click(cx, "sign-in-send-code");
    assert!(shown(cx, "sign-in-code-error"), "turned down, in the box's words");
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    click(cx, "sign-in-code");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
}

#[gpui::test]
fn claude_continue_uses_legacy_completion_when_the_box_lacks_sign_in_action(cx: &mut TestAppContext) {
    use gpui::AppContext as _;

    for rolled_back in [false, true] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let missing = &[kuvo_box::accounts::SIGN_IN_ACTION, kuvo_box::accounts::ACCOUNT_CATALOG];
        if !rolled_back {
            stand_in.set_lacks(missing);
        }
        let client = BoxClient::new(stand_in.clone());
        let account = "claude-code@w0rk1a2b";
        let sheet = cx.new(|cx| SignIn::new(client, false, kuvo_box::accounts::Side::Agents, account, "Claude Code", cx));
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let Step::Waiting { attempt, .. } = sheet.read_with(cx, |sheet, _| sheet.step().clone()) else {
            panic!("the old box should let Claude start signing in");
        };
        if rolled_back {
            stand_in.set_lacks(missing);
        }
        sheet.update(cx, |sheet, cx| {
            sheet.paste_code("stand-in-code", cx);
            sheet.submit_code(cx);
        });
        let legacy = format!("kuvo/agents/api/integration/{}/connect/oauth/{}/complete", kuvo_box::paths::segment(account), attempt.id);
        let requests = stand_in.seen_at("POST", &legacy);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].body, Some(json!({ "code": "stand-in-code" })));
        assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/action").len(), usize::from(rolled_back));
        sheet.update(cx, |sheet, cx| sheet.ask_now(cx));
        assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step().clone()), Step::Done);
    }
}

#[gpui::test]
fn claude_continue_explains_when_an_older_box_acknowledges_but_never_confirms(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::accounts::SIGN_IN_ACTION, kuvo_box::accounts::ACCOUNT_CATALOG]);
    stand_in.defer_pasted_codes();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-claude-code-menu");
    click(cx, "menu-item-Sign In Again…");
    cx.simulate_input("stand-in-code");
    click(cx, "sign-in-send-code");

    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    assert!(!shown(cx, "sign-in-waiting"), "the code was sent");
    cx.executor().advance_clock(CODE_CONFIRMATION);
    cx.run_until_parked();
    assert!(shown(cx, "sign-in-code-error"));
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
}

#[gpui::test]
fn an_acknowledged_code_waits_for_the_boxes_final_status(cx: &mut TestAppContext) {
    use gpui::AppContext as _;

    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.defer_pasted_codes();
    let tick = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(POLL);
        cx.run_until_parked();
    };
    for ending in [None, Some(Ending::Failed), Some(Ending::Complete)] {
        let client = BoxClient::new(stand_in.clone());
        let sheet = cx.new(|cx| SignIn::new(client, false, kuvo_box::accounts::Side::Agents, "claude-code", "Claude Code", cx));
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let step = |cx: &TestAppContext| sheet.read_with(cx, |sheet, _| sheet.step().clone());
        let Step::Waiting { attempt, .. } = step(cx) else { panic!("the sign-in should be waiting") };
        let route = "kuvo/sign-in/action?integration=claude-code&agents=1";
        let before = stand_in.seen_at("POST", "kuvo/sign-in/action").len();
        let actions = || stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter()
            .skip(before).map(|seen| (seen.path, seen.body)).collect::<Vec<_>>();
        let complete = (route.to_owned(), Some(json!({ "action": "complete", "attempt": attempt.id, "code": "stand-in-code" })));
        sheet.update(cx, |sheet, cx| {
            sheet.paste_code("stand-in-code", cx);
            sheet.submit_code(cx);
        });
        assert_eq!(actions().as_slice(), std::slice::from_ref(&complete));
        assert!(matches!(step(cx), Step::Waiting { .. }));
        cx.run_until_parked();
        tick(cx);
        assert!(matches!(step(cx), Step::Waiting { status: Some(status), .. } if status.is_pending()));
        let Some(ending) = ending else {
            sheet.update(cx, |sheet, cx| sheet.close(cx));
            let cancel = (route.to_owned(), Some(json!({ "action": "cancel", "attempt": attempt.id })));
            assert_eq!(actions(), [complete, cancel]);
            continue;
        };
        stand_in.end_sign_ins(ending, Some("Claude turned the code down."));
        tick(cx);
        let expected = if ending == Ending::Failed { Step::Failed("Claude turned the code down.".into()) } else { Step::Done };
        assert_eq!(step(cx), expected);
    }
}

#[gpui::test]
fn a_key_turned_down_stays_with_why_and_a_good_one_connects(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    choose_opencode_provider(cx, "openai");
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Add Key · OpenAI".into()), "the box's title, with the account's own name");
    assert!(matches!(step(&view, cx), Some(Step::Key(_))), "its only way is a key");
    cx.simulate_input("not-a-real-key");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(matches!(step(&view, cx), Some(Step::Key(_))));
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().unwrap());
    let error = sheet.read_with(cx, |sheet, cx| sheet.key_field().read(cx).error().map(|error| error.to_string()));
    assert_eq!(error.as_deref(), Some("That key wasn’t accepted (401 Unauthorized)."));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("sk-stand-in-key");
    click(cx, "sign-in-connect");
    assert_eq!(step(&view, cx), Some(Step::Done));
    let actions = stand_in.seen_at("POST", "kuvo/sign-in/action");
    assert_eq!(actions.last().map(|seen| (seen.path.as_str(), seen.body.as_ref())), Some(("kuvo/sign-in/action?integration=openai", Some(&json!({ "action": "addKey", "key": "sk-stand-in-key" })))));
}

#[gpui::test]
fn credentials_on_the_computer_take_their_forms_answer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    choose_opencode_provider(cx, "bedrock");
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Connect · Amazon Bedrock".into()), "the box's title, with the account's own name");
    assert_eq!(step(&view, cx), Some(Step::Choose), "two ways: chosen");
    assert!(shown(cx, "sign-in-way-0") && shown(cx, "sign-in-way-1"));
    click(cx, "sign-in-way-0");
    assert!(matches!(step(&view, cx), Some(Step::Form(_))), "its region first");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("eu-west-1");
    click(cx, "sign-in-continue");
    assert_eq!(step(&view, cx), Some(Step::Done));
    let actions = stand_in.seen_at("POST", "kuvo/sign-in/action");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].path, "kuvo/sign-in/action?integration=amazon-bedrock");
    assert_eq!(actions[0].body, Some(json!({ "action": "external", "methodID": "aws", "answer": { "region": "eu-west-1" } })));
}

#[gpui::test]
fn the_ways_in_come_in_the_boxs_order_with_legacy_ones_apart(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let view = section(&workspace, cx, "Accounts");
    choose_opencode_provider(cx, "anthropic");
    let labels = view.read_with(cx, |view, cx| view.sign_in().unwrap().read(cx).ways().primary().map(|way| way.label.clone()).collect::<Vec<_>>());
    assert_eq!(labels, ["Claude Pro/Max", "Create an API Key", "Manually enter API Key"]);
    assert!(!shown(cx, "sign-in-way-3"), "the legacy way waits under Other ways");
    click(cx, "sign-in-others");
    assert!(shown(cx, "sign-in-way-3"));
}

#[gpui::test]
fn a_sign_in_turned_down_says_why_in_the_boxs_words(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let view = section(&workspace, cx, "Accounts");
    choose_opencode_provider(cx, "poe");
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Failed("The sign-in was turned down on its page. Try again to sign in.".into())));
    assert!(shown(cx, "sign-in-failure"));
    // Try Again starts over from its ways.
    click(cx, "sign-in-again");
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
}

#[gpui::test]
fn cancelling_a_sign_in_gives_it_up_on_the_engine(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-cursor-sign-in");
    click(cx, "sign-in-way-0");
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })));
    // (Close is the one way out of a sign-in under way.)
    click(cx, "sign-in-x");
    let actions = stand_in.seen_at("POST", "kuvo/sign-in/action");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].path, "kuvo/sign-in/action?integration=cursor&agents=1");
    assert_eq!(actions[0].body, Some(json!({ "action": "cancel", "attempt": "att_1" })));
    // Closed: no more asking.
    let asked = stand_in.seen_at("GET", "kuvo/sign-in/status").len();
    tick(cx);
    assert_eq!(stand_in.seen_at("GET", "kuvo/sign-in/status").len(), asked);
}

#[gpui::test]
fn an_agent_not_installed_is_installed_then_signed_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-grok-cli-install");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/grok-cli/install").len(), 1);
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })), "on to signing in");
}

#[gpui::test]
fn an_agent_signs_out_and_an_added_account_is_removed_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    // The agent's own sign-in: Sign Out, asked first in the box's words. Codex shares that
    // sign-in across apps. Nothing is sent until it's confirmed.
    click(cx, "account-codex-cli-menu");
    click(cx, "menu-item-Sign Out…");
    let (title, message, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("Sign Out asks first");
    assert_eq!((title.as_str(), button.as_str()), ("Sign out of Codex?", "Sign Out"));
    assert!(message.contains("in other apps that use the same sign-in"), "{message}");
    assert!(stand_in.seen_at("POST", "kuvo/agents/api/integration/codex-cli/disconnect").is_empty());
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/codex-cli/disconnect").len(), 1);
    assert!(shown(cx, "account-codex-cli-sign-in"));
    // One you added: no Sign Out of its own, only Remove Account, which says it's forgotten.
    click(cx, "account-claude-code@w0rk1a2b-menu");
    assert!(!shown(cx, "menu-item-Sign Out…"));
    click(cx, "menu-item-Remove Account…");
    assert!(shown(cx, "settings-confirm"));
    let (title, message, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("Remove asks first");
    assert_eq!((title.as_str(), button.as_str()), ("Remove Claude Code · Work?", "Remove Account"));
    assert!(message.contains("signed out and forgotten"), "{message}");
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/agents/api/kuvo/accounts/claude-code%40w0rk1a2b").len(), 1);
    assert!(!shown(cx, "account-claude-code@w0rk1a2b"));
}

/// Remove takes a coding agent out of Kuvo Code on its computer (#993): always in its ⋯ menu,
/// signed in or not; asked first in the box's words, one line (#5569) saying its program and its
/// own sign-in stay (#5626), wherever it was installed from; then it's listed apart, under Add a
/// Coding Agent, still installed, until Add brings it back.
#[gpui::test]
fn a_coding_agent_is_removed_from_its_menu_asked_first_and_added_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_agent_metadata("cursor", json!({ "removable": true }));
    // (Signed in with the sign-in it shares with the terminal, as a box says of Claude Code's own.)
    stand_in.set_agent_metadata("claude-code", json!({ "removable": true, "signOutShared": true, "program": { "path": "/opt/homebrew/bin/claude" } }));
    stand_in.set_agent_metadata("codex-cli", json!({ "removable": true, "program": { "path": "~/.local/bin/codex" } }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let deleted = |path: &str| stand_in.seen_at("DELETE", path).len();
    // Not signed in: Sign In stays a button beside its menu, which has Remove.
    assert!(shown(cx, "account-cursor-sign-in") && shown(cx, "account-cursor-add-another-account"));
    click(cx, "account-cursor-menu");
    assert!(shown(cx, "menu-item-Remove…"));
    cx.simulate_keystrokes("escape");
    let words = |name: &str| format!("{name} leaves Accounts and the model picker on {}; your sessions stay, to read. {name} itself stays installed and signed in, for use outside Kuvo Code.", kuvo::stand_in::NAME);
    click(cx, "account-claude-code-menu");
    click(cx, "menu-item-Remove…");
    let (title, message, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("Remove asks first");
    assert_eq!((title.as_str(), button.as_str()), (format!("Remove Claude Code from Kuvo Code on {}?", kuvo::stand_in::NAME).as_str(), "Remove"));
    assert_eq!(message, words("Claude Code"));
    click(cx, "confirm-cancel");
    assert_eq!(deleted("kuvo/agents/api/kuvo/accounts/claude-code"), 0, "nothing until it's confirmed");
    // Installed by Kuvo Code's Install: the same words, for every agent.
    click(cx, "account-codex-cli-menu");
    click(cx, "menu-item-Remove…");
    let (title, message, _) = view.read_with(cx, |view, _| view.confirm_words()).expect("Remove asks first");
    assert_eq!(title, format!("Remove Codex from Kuvo Code on {}?", kuvo::stand_in::NAME));
    assert_eq!(message, words("Codex"));
    click(cx, "confirm-go");
    assert_eq!(deleted("kuvo/agents/api/kuvo/accounts/codex-cli"), 1);
    // Off the coding agents: last, under Add a Coding Agent, still installed where it was.
    let listed: Vec<String> = view.read_with(cx, |view, _| view.page_rows()).into_iter().filter(|key| key.starts_with("account-") && !key.contains("github") && !key.contains("openrouter") && !key.contains("gitlab")).collect();
    assert_eq!(listed.last().map(String::as_str), Some("account-codex-cli"));
    assert!(view.read_with(cx, |view, _| view.page_words()).contains("Add a Coding Agent"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("account-codex-cli")).as_deref(), Some("Removed · still installed at ~/.local/bin/codex · 0.98.0"), "its program and its version stay");
    assert!(!shown(cx, "account-codex-cli-menu"), "nothing else to do with it but Add");
    // Add brings it back, then on to signing in.
    click(cx, "account-codex-cli-add");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/codex-cli/install").len(), 1);
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Add a Coding Agent"));
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. } | Step::Choose)), "on to signing in: {:?}", step(&view, cx));
}

// MARK: The other sections

#[gpui::test]
fn models_are_set_in_this_computers_settings_from_what_was_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Models");
    click(cx, "model-2-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/config"), vec![json!({ "changes": [{ "path": ["subagent_model"], "value": "openai/gpt-6", "was": null }] })]);
    // The box's answer is shown: the menu names it.
    click(cx, "model-2-menu");
    click(cx, "model-row-unset");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/config").last(), Some(&json!({ "changes": [{ "path": ["subagent_model"], "value": null, "was": "openai/gpt-6" }] })));
}

#[gpui::test]
fn permissions_are_the_boxs_page_and_change_through_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Permissions");
    assert!(shown(cx, "row-default-mode") && !shown(cx, "row-full-access"));
    click(cx, "row-other-computers-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/permissions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("other-computers"), json!(true)));
    // A choice, by the box's ids.
    click(cx, "row-when-shell-menu");
    click(cx, "menu-item-Ask First");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/permissions");
    assert_eq!((sent[1]["row"].clone(), sent[1]["value"].clone()), (json!("when-shell"), json!("ask")));
}

/// An action row's button is the box's alone: it asks the box, or opens what the box names (a web
/// page at any box's word; anything else only at the word of the box on this computer).
#[gpui::test]
fn an_actions_button_asks_the_box_or_opens_what_it_names(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let page = |opens: &str| json!({ "id": "checks", "title": "Checks", "groups": [{ "id": "checks", "rows": [
        { "id": "engine", "title": "Engine", "line": "Its check failed.", "tone": "warning", "kind": "actions", "actions": [{ "id": "retry", "title": "Try Again" }] },
        { "id": "help", "title": "Help", "kind": "actions", "actions": [{ "id": "help", "title": "How to Check…", "opens": opens }] },
    ] }] });
    stand_in.add_settings_section(json!({ "id": "checks", "title": "Checks", "group": "System", "icon": "shield" }), page("https://docs.stand-in.invalid/check"));
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "checks");
    click(cx, "row-engine-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/checks/engine/retry").len(), 1, "asked of the box");

    // A page the box names: opened here, nothing sent.
    click(cx, "row-help-how-to-check");
    assert_eq!(cx.opened_url().as_deref(), Some("https://docs.stand-in.invalid/check?utm_source=kuvo&utm_medium=app&utm_content=settings"), "the address the box named, none of this app's own, marked as opened from Settings");
    assert!(stand_in.seen_at("POST", "kuvo/settings/checks/help/help").is_empty());

    // The computer's own Software Update: opened where this app runs beside its box.
    stand_in.add_settings_section(json!({ "id": "checks", "title": "Checks", "group": "System", "icon": "shield" }), page("x-apple.systempreferences:stand-in"));
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "checks");
    click(cx, "row-help-how-to-check");
    assert_eq!(cx.opened_url().as_deref(), Some("x-apple.systempreferences:stand-in"));
    // Nothing but a web page is opened at the word of a box on another computer.
    stand_in.set_elsewhere(true);
    for address in ["file:///Users/sam/run.command", "x-apple.systempreferences:elsewhere"] {
        stand_in.add_settings_section(json!({ "id": "checks", "title": "Checks", "group": "System", "icon": "shield" }), page(address));
        section(&workspace, cx, "Browser");
        section(&workspace, cx, "checks");
        let opened = cx.opened_url();
        click(cx, "row-help-how-to-check");
        assert_eq!(cx.opened_url(), opened, "{address}");
    }
}

#[gpui::test]
fn usage_notices_change_as_one_part_from_the_version_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    // (A tall window: Usage is under Accounts on its tab.)
    cx.simulate_resize(size(px(1280.), px(2400.)));
    cx.run_until_parked();
    section(&workspace, cx, "Usage");
    click(cx, "notice-close-switch");
    assert_eq!(
        bodies(&stand_in, "PUT", "kuvo/agents/api/kuvo/usage/settings"),
        vec![json!({ "notifications": { "underTenPercent": true, "healthyToClose": true, "closeToRunningOut": true }, "based": { "notifications": "3/mac" } })]
    );
    // The next change is based on the version the box answered.
    click(cx, "notice-almost-out-switch");
    assert_eq!(bodies(&stand_in, "PUT", "kuvo/agents/api/kuvo/usage/settings").last().and_then(|body| body.pointer("/based/notifications").cloned()), Some(json!("4/mac")));
}

/// #5509: sessions archive by themselves after N days without activity, or once their PR is merged,
/// both off until chosen, each sent on its own to the box's usage settings. They're among the
/// settings of sessions (Your settings › Agents), not on the Usage tab where their route is.
#[gpui::test]
fn auto_archive_is_two_rows_off_by_default_each_sent_alone(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(2400.)));
    cx.run_until_parked();
    section(&workspace, cx, "Usage");
    assert!(shown(cx, "notice-close-switch") && !shown(cx, "auto-archive-days") && !shown(cx, "auto-archive-merged-switch"), "not on Usage");
    side(&workspace, cx, Side::Yours);
    click(cx, "setting-agents");
    assert!(shown(cx, "auto-archive-days") && shown(cx, "auto-archive-merged-switch"));
    assert!(shown(cx, "auto-archive-days-menu"), "a menu of the days, showing Off");
    click(cx, "auto-archive-days-menu");
    for choice in ["Off", "7 days", "14 days", "30 days", "90 days"] {
        assert!(shown(cx, &format!("menu-item-{choice}")), "{choice}");
    }
    click(cx, "menu-item-30 days");
    click(cx, "auto-archive-merged-switch");
    assert_eq!(
        bodies(&stand_in, "PUT", "kuvo/agents/api/kuvo/usage/settings"),
        vec![json!({ "autoArchiveDays": 30 }), json!({ "autoArchiveMerged": true })]
    );
    // What the box answered is what's shown.
    click(cx, "auto-archive-days-menu");
    click(cx, "menu-item-Off");
    assert_eq!(bodies(&stand_in, "PUT", "kuvo/agents/api/kuvo/usage/settings").last(), Some(&json!({ "autoArchiveDays": null })));
}

#[gpui::test]
fn the_browsers_settings_change_through_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    click(cx, "row-search-engine-menu");
    click(cx, "menu-item-Kagi");
    click(cx, "row-tidies-switch");
    let sent: Vec<(serde_json::Value, serde_json::Value)> = bodies(&stand_in, "PATCH", "kuvo/settings/browser").into_iter().map(|body| (body["row"].clone(), body["value"].clone())).collect();
    assert_eq!(sent, vec![(json!("search-engine"), json!("kagi")), (json!("tidies"), json!(false))]);
    click(cx, "row-never-bank.example-offer-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/browser/never-bank.example/offer-again").len(), 1);
    assert!(!shown(cx, "row-never-bank.example") && shown(cx, "row-never-intranet.example"));
}

#[gpui::test]
fn the_theme_row_switches_light_and_dark(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    side(&workspace, cx, Side::Yours);
    click(cx, "setting-appearance");
    click(cx, "row-theme-segment-1");
    assert!(cx.update(|_, cx| kuvo_ui::ActiveTheme::theme(cx).appearance.is_dark()));
}

#[gpui::test]
fn usage_keeps_notices(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    section(&workspace, cx, "Usage");
    assert!(shown(cx, "notice-almost-out-switch"));
    assert!(!shown(cx, "usage-0"));
}

#[gpui::test]
fn a_change_the_box_turns_down_is_said_over_the_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Models");
    // Changed on its computer meanwhile: refused, and read again.
    stand_in.set_config_value(&["model"], json!("google/gemini-3-pro"));
    click(cx, "model-0-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "settings-problem"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/config").len(), 2);
    click(cx, "settings-problem-close");
    assert!(!shown(cx, "settings-problem"));
}

#[gpui::test]
fn the_page_keeps_its_place_when_a_row_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(700.)));
    cx.run_until_parked();
    section(&workspace, cx, "Accounts");
    // Scrolled down to the providers.
    let page = bounds(cx, "settings-page").unwrap();
    cx.simulate_event(gpui::ScrollEvent { position: page.center(), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-700.))), ..Default::default() });
    cx.run_until_parked();
    let before = bounds(cx, "account-openrouter").expect("scrolled to it");
    click(cx, "account-github-copilot-menu");
    click(cx, "menu-item-Disconnect…");
    click(cx, "confirm-go");
    let after = bounds(cx, "account-openrouter").expect("still on screen");
    assert!(after.origin.y < px(400.), "not back at the top: {after:?} (was {before:?})");
}

#[gpui::test]
fn closing_a_sign_in_under_way_gives_it_up_and_reads_accounts_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Accounts");
    click(cx, "account-gitlab-sign-in-again");
    let reads = stand_in.seen_at("GET", "kuvo/accounts/catalog").len();
    click(cx, "sign-in-x");
    let actions = stand_in.seen_at("POST", "kuvo/sign-in/action");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].path, "kuvo/sign-in/action?integration=gitlab");
    assert_eq!(actions[0].body, Some(json!({ "action": "cancel", "attempt": "att_1" })));
    assert!(stand_in.seen_at("GET", "kuvo/accounts/catalog").len() > reads, "read again however it closed");
    let asked = stand_in.seen_at("GET", "kuvo/sign-in/status").len();
    tick(cx);
    assert_eq!(stand_in.seen_at("GET", "kuvo/sign-in/status").len(), asked, "no more asking");
}

#[test]
fn an_older_box_without_the_account_catalog_keeps_its_accounts() {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let expected = client.sign_in_accounts().unwrap();
    assert_eq!(client.sign_in_accounts().unwrap(), expected);
    assert_eq!(stand_in.seen_at("GET", "kuvo/info").len(), 1);
    stand_in.set_lacks(&[kuvo_box::accounts::ACCOUNT_CATALOG]);
    let legacy = BoxClient::new(stand_in.clone()).sign_in_accounts().unwrap();
    assert!(!expected.agents.is_empty() && !expected.engine.is_empty());
    assert_eq!(
        legacy.engine.iter().chain(&legacy.agents).map(|row| (&row.integration.id, row.side, row.state)).collect::<Vec<_>>(),
        expected.engine.iter().chain(&expected.agents).map(|row| (&row.integration.id, row.side, row.state)).collect::<Vec<_>>(),
    );
    assert_eq!(stand_in.seen_at("GET", "kuvo/accounts/catalog").len(), 2);
    assert_eq!(stand_in.seen_at("GET", "kuvo/sign-in/accounts").len(), 2);
    // Accounts' rows from it: as it lists them, OpenCode's providers apart, each with its own
    // Sign In (it offers none from OpenCode's row).
    let rows = BoxClient::new(stand_in.clone()).account_rows().unwrap();
    assert_eq!(rows, legacy);
    assert!(rows.engine.iter().any(|row| row.state == kuvo_box::accounts::State::SignedOut && row.actions.iter().any(|action| action.signs_in())));
}

#[gpui::test]
fn escape_closes_the_sign_in_and_the_confirm(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    section(&workspace, cx, "Accounts");
    click(cx, "account-opencode-agent-add-another-account");
    assert!(shown(cx, "sign-in"));
    // The sidebar waits under the dimming, which covers the whole window: a section clicked there
    // isn't opened. (The press dismisses the sheet, as Escape does, and goes no further: #5475.)
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(bounds(cx, "settings-sheet").map(|dim| (dim.origin, dim.size)), Some((gpui::Point::default(), window)));
    click(cx, "setting-appearance");
    assert!(!shown(cx, "sign-in") && !shown(cx, "row-theme"));
    click(cx, "account-opencode-agent-add-another-account");
    assert!(shown(cx, "sign-in"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "sign-in"));
    click(cx, "account-github-copilot-menu");
    click(cx, "menu-item-Disconnect…");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "settings-confirm"));
}

#[gpui::test]
fn a_sign_in_the_engine_forgot_is_given_up_after_a_while(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "account-gitlab-sign-in-again");
    stand_in.forget_sign_ins();
    for _ in 0..9 {
        tick(cx);
    }
    assert!(matches!(step(&view, cx), Some(Step::Waiting { .. })), "a few not heard is waited through");
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Failed("The engine started over while you were signing in. Try again.".into())));
}

/// What an account says and offers is the box's answer, drawn as it comes: its line, its buttons'
/// words, and a confirm in the box's words. An action that needs this computer is offered only
/// here.
#[gpui::test]
fn an_account_is_drawn_from_the_boxs_state_line_and_actions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let again = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        section(workspace, cx, "Usage");
        section(workspace, cx, "Accounts")
    };
    let asks = json!({ "id": "disconnect", "label": "Forget This Plan", "confirm": { "title": "Forget it?", "message": "The box’s own words.", "label": "Forget" } });
    // A plan that isn't signed in, said by the box to have ended, with words of its own.
    stand_in.set_account_said("anthropic", json!({ "state": "ended", "line": "The box’s line", "actions": [{ "id": "signInAgain", "label": "Sign In Once More", "sheetTitle": "Continue with Anthropic" }, asks] }));
    let view = again(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("account-anthropic")).as_deref(), Some("The box’s line"));
    assert!(shown(cx, "account-anthropic-sign-in-once-more") && shown(cx, "account-anthropic-forget-this-plan"));
    click(cx, "account-anthropic-forget-this-plan");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Forget it?".into(), "The box’s own words.".into(), "Forget".into())));
    assert!(stand_in.seen_at("POST", "kuvo/accounts/anthropic/forget").is_empty(), "nothing sent until it's confirmed");
    cx.simulate_keystrokes("escape");

    click(cx, "account-anthropic-sign-in-once-more");
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Continue with Anthropic".into()));
    cx.simulate_keystrokes("escape");

    // Signed in with several: a menu, the one that asks first marked by this app, not in its label.
    stand_in.set_account_said("anthropic", json!({ "state": "signedIn", "line": "Signed in", "actions": [{ "id": "signInAgain", "label": "Sign In Again", "sheetTitle": "Sign In to Anthropic" }, asks] }));
    again(&workspace, cx);
    click(cx, "account-anthropic-menu");
    assert!(shown(cx, "menu-item-Sign In Again…") && shown(cx, "menu-item-Forget This Plan…"));
    cx.simulate_keystrokes("escape");

    stand_in.set_account_said("github-copilot", json!({ "actions": [
        { "id": "addAnother", "label": "Add Another Account", "sheetTitle": "Add a Copilot Account" }
    ] }));
    again(&workspace, cx);
    click(cx, "account-github-copilot-menu");
    assert!(!shown(cx, "menu-item-Disconnect…"));
    click(cx, "menu-item-Add Another Account…");
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Add a Copilot Account".into()));
    let started = stand_in.seen_at("POST", "kuvo/sign-in/start");
    assert_eq!(started.last().map(|seen| seen.path.as_str()), Some("kuvo/sign-in/start?integration=github-copilot"));
    cx.simulate_keystrokes("escape");

    // A sign-in whose page comes back to the box's computer: only where this app runs there.
    stand_in.set_account_said("cursor", json!({ "actions": [{ "id": "signIn", "label": "Sign In", "sheetTitle": "Sign In to Cursor", "here": true }] }));
    again(&workspace, cx);
    assert!(shown(cx, "account-cursor-sign-in"));
    stand_in.set_elsewhere(true);
    again(&workspace, cx);
    assert!(shown(cx, "account-cursor") && !shown(cx, "account-cursor-sign-in"));
}

/// An action a newer box offers, that this app doesn't know, keeps the box's label.
#[gpui::test]
fn a_newer_boxs_account_action_keeps_its_label(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.newer_than_today();
    stand_in.set_account_said("github-copilot", json!({ "actions": [
        { "id": "somethingNew", "label": "A Newer Thing" },
        { "id": "addAnother", "label": "Add Another Account", "sheetTitle": "Add a Copilot Account" }
    ] }));
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Accounts");
    click(cx, "account-github-copilot-menu");
    assert!(shown(cx, "menu-item-A Newer Thing") && shown(cx, "menu-item-Add Another Account…"));
}

#[gpui::test]
fn an_added_account_can_be_renamed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let route = "kuvo/agents/api/kuvo/accounts/claude-code%40w0rk1a2b";
    click(cx, "account-claude-code@w0rk1a2b-menu");
    click(cx, "menu-item-Rename…");
    assert!(shown(cx, "account-rename"));
    cx.simulate_keystrokes("escape");
    assert!(bodies(&stand_in, "PATCH", route).is_empty());
    assert!(!shown(cx, "account-rename"));
    click(cx, "account-claude-code@w0rk1a2b-menu");
    click(cx, "menu-item-Rename…");
    click(cx, "account-rename-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("Studio");
    click(cx, "account-rename-save");
    assert_eq!(bodies(&stand_in, "PATCH", route), [json!({ "label": "Studio" })]);
    assert!(!shown(cx, "account-rename"));
    assert!(view.read_with(cx, |view, _| view.page_words()).contains("Claude Code · Studio"));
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

    struct Host {
        settings: Entity<SettingsView>,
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
        cx.run_until_parked();
        click(cx, "settings-search");
        cx.simulate_input("full");
        cx.run_until_parked();
        cx.simulate_input(" access");
        cx.run_until_parked();
        let asked = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/settings").into_iter().filter(|seen| seen.path.contains("q=")).map(|seen| seen.path).collect::<Vec<_>>();
        assert!(asked(&stand_in).is_empty(), "nothing asked while typing");
        let words = host.read_with(cx, |host, cx| host.settings.read(cx).page_words());
        assert!(words.contains("Searching…") && !shown(cx, "settings-nothing-found"), "{words}");
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        assert_eq!(asked(&stand_in), vec!["kuvo/settings?q=full%20access".to_owned()]);
        assert!(shown(cx, "found-here-permissions-permissions"));
        let _ = host;
    }

    fn open_accounts(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Host>, &mut VisualTestContext) {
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
        cx.run_until_parked();
        (host, cx)
    }

    fn outdated_agent(stand_in: &StandIn) {
        stand_in.set_agent_metadata("claude-code", json!({ "latestVersion": "2.4.2", "outdated": true, "updates": true }));
    }

    fn program_update(stand_in: &StandIn, state: serde_json::Value) {
        stand_in.set_agent_metadata("claude-code", json!({ "programUpdate": state }));
    }

    fn advance(cx: &mut VisualTestContext, seconds: u64) {
        cx.executor().advance_clock(std::time::Duration::from_secs(seconds));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn an_agent_update_shows_progress_until_the_new_version_is_reported(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        assert!(shown(cx, "account-claude-code-menu"));
        assert!(shown(cx, "account-claude-code-update-to-2.4.2"));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        let update = view.read_with(cx, |view, _| view.account_act("claude-code", "update")).unwrap();
        let route = "kuvo/agents/api/kuvo/updates/claude-code";
        view.update(cx, |view, cx| view.act(update.clone(), cx));
        // Run through the first POST, leaving its completion on the UI scheduler.
        while stand_in.seen_at("POST", route).is_empty() {
            assert!(cx.executor().tick(), "the first click should send a request");
        }
        assert!(view.read_with(cx, |view, _| view.account_act("claude-code", "update").is_some()));
        view.update(cx, |view, cx| view.act(update, cx));
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("POST", route).len(), 1);
        assert!(shown(cx, "account-claude-code-busy-label"));
        assert!(!shown(cx, "account-claude-code-update-to-2.4.2"));

        stand_in.set_agent_metadata("claude-code", json!({
            "outdated": false, "programUpdate": { "state": "updated", "version": "2.4.2", "at": 2 }
        }));
        advance(cx, 1);
        assert!(!shown(cx, "account-claude-code-busy-label"));
        let detail = view.read_with(cx, |view, _| view.row_detail("account-claude-code")).unwrap();
        assert!(detail.ends_with("2.4.2"), "{detail}");
    }

    #[gpui::test]
    fn accounts_poll_for_updates_that_started_elsewhere_and_back_off_on_a_failed_progress_read(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(shown(cx, "account-claude-code-update-to-2.4.2"));
        program_update(&stand_in, json!({ "state": "updating", "at": 1 }));
        advance(cx, 30);
        assert!(shown(cx, "account-claude-code-busy-label"));
        assert!(!shown(cx, "account-claude-code-update-to-2.4.2"));

        stand_in.agents_running(false);
        advance(cx, 1);
        assert!(!shown(cx, "account-claude-code-busy-label"));
        assert!(view.read_with(cx, |view, _| view.page_words()).contains("Can’t check update progress"));
        let route = "kuvo/accounts/catalog";
        let reads = stand_in.seen_at("GET", route).len();
        advance(cx, 1);
        assert_eq!(stand_in.seen_at("GET", route).len(), reads, "no retry after one second");
        stand_in.agents_running(true);
        advance(cx, 14);
        assert!(shown(cx, "account-claude-code-busy-label"));
        assert!(!shown(cx, "account-claude-code-notice"));

        let reads = stand_in.seen_at("GET", route).len();
        view.update(cx, |view, cx| view.set_place("Clock", cx));
        advance(cx, 30);
        assert_eq!(stand_in.seen_at("GET", route).len(), reads);
    }

    #[gpui::test]
    fn a_failed_agent_update_names_the_agent_and_keeps_its_installed_version(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        program_update(&stand_in, json!({ "state": "failed", "message": "spawn npm ENOENT", "at": 2 }));
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in)));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(!shown(cx, "account-claude-code-busy-label"));
        assert!(shown(cx, "account-claude-code-notice"));
        assert!(view.read_with(cx, |view, _| view.page_words()).contains("Couldn’t update Claude Code\nspawn npm ENOENT"));
        assert!(view.read_with(cx, |view, _| view.row_detail("account-claude-code")).unwrap().ends_with("2.4.1"));
    }

    #[cfg(unix)]
    mod live_events {
        use super::RequestBox;
        use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
        use std::{io::{self, BufReader, Read}, os::unix::net::UnixStream, sync::mpsc};

        pub(super) struct Events {
            pub(super) requests: RequestBox,
            pub(super) writers: mpsc::Sender<(String, UnixStream)>,
        }

        struct Listening {
            read: UnixStream,
            ready: Option<(mpsc::Sender<(String, UnixStream)>, String, UnixStream)>,
        }

        impl Read for Listening {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if let Some((ready, route, write)) = self.ready.take() {
                    let _ = ready.send((route, write));
                }
                self.read.read(buf)
            }
        }

        impl Transport for Events {
            fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
                self.requests.send(request)
            }

            fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
                let writers = self.writers.clone();
                let stream = move |request: &Request, hold: &dyn Fn(Closer) -> bool| -> kuvo_box::Result<Stream> {
                    let (read, write) = UnixStream::pair().unwrap();
                    let shutdown = read.try_clone().unwrap();
                    let closer = Closer::new(move || { let _ = shutdown.shutdown(std::net::Shutdown::Both); });
                    let ready = hold(closer.clone()).then(|| (writers.clone(), request.path.clone(), write));
                    let reader = Box::new(BufReader::new(Listening { read, ready }));
                    let content_type = if request.path.ends_with("/events") { "application/x-ndjson" } else { "text/event-stream" };
                    Ok(Stream { status: 200, content_type: Some(content_type.into()), reader, closer })
                };
                // The one line (`kuvo/line`) carries each event stream, as a box's does.
                let stream = std::sync::Arc::new(stream);
                if let Some(line) = kuvo_box::line::by_routes::open(request, hold, stream.clone()) {
                    return line;
                }
                stream(request, hold)
            }

            fn streams(&self) -> bool { true }
            fn here(&self) -> bool { true }
            fn describe(&self) -> String { self.requests.describe() }
        }
    }

    #[cfg(unix)]
    #[gpui::test]
    fn an_integration_event_refreshes_visible_accounts_before_the_poll(cx: &mut TestAppContext) {
        use live_events::Events;
        use std::{io::Write, sync::mpsc};
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        let (writers, streams) = mpsc::channel();
        let (_, cx) = open_accounts(cx, BoxClient::new(Events { requests: RequestBox(stand_in.clone()), writers }));
        cx.executor().allow_parking();
        let mut streams: std::collections::HashMap<_, _> = (0..2)
            .map(|_| streams.recv_timeout(std::time::Duration::from_secs(5)).unwrap()).collect();
        // Both followers have queued their initial refresh before they begin reading.
        cx.run_until_parked();
        assert!(shown(cx, "account-claude-code-update-to-2.4.2"));
        program_update(&stand_in, json!({ "state": "updating", "at": 1 }));
        streams.get_mut("kuvo/agents/api/event").unwrap().write_all(b"data: {\"type\":\"integration.updated\",\"data\":{}}\n\n").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !shown(cx, "account-claude-code-busy-label") {
            assert!(std::time::Instant::now() < deadline, "the event should refresh Accounts without advancing its clock");
            std::thread::yield_now();
            cx.run_until_parked();
        }
    }

    /// Install in the app's own way, its answers coming in later: installed, the sign-in opens,
    /// from what the box says of the account after the install (before it, only Install was offered).
    #[gpui::test]
    fn an_agent_installed_goes_on_to_signing_in_once_its_box_offers_it(cx: &mut TestAppContext) {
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
        host.update(cx, |host, cx| host.settings.update(cx, |settings, cx| settings.set_place("Accounts", cx)));
        cx.run_until_parked();
        click(cx, "account-grok-cli-install");
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/grok-cli/install").len(), 1);
        assert!(shown(cx, "sign-in"), "on to signing in");
        assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1, "its sign-in started");
    }
}

#[gpui::test]
fn lowering_a_budget_asks_before_sending_and_cancel_sends_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"storage", "title":"Storage", "group":"System", "icon":"drive"}), json!({
        "id":"storage","title":"Storage","groups":[{"id":"copies","rows":[{
            "id":"budget","title":"Budget","kind":"number","value":2000000000,"can":true,"unit":{"name":"GiB","factor":1073741824,"decimals":2,"rounding":"nearest"},
            "confirm":{"title":"Ordinary question","body":"Generic words.","button":"Save"},
            "confirmBelow":{"value":1500000000,"confirm":{"title":"Keep less?","body":"Old copies go.","button":"Keep"}}
        }]}]
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "storage");
    click(cx, "row-budget-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("0.5");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Keep less?".into(), "Old copies go.".into(), "Keep 0.5 GiB".into())));
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/storage").is_empty());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/storage").is_empty());
    click(cx, "row-budget-field");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    click(cx,"confirm-go");
    let sent = bodies(&stand_in,"PATCH","kuvo/settings/storage");
    assert_eq!(sent.len(),1);
    assert_eq!(sent[0]["value"],json!(536870912.0));
    assert_eq!(sent[0]["confirmed"],json!(true));
}

#[gpui::test]
fn a_described_list_search_filters_items_without_sending_a_change(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_settings_section(json!({"id":"listed","title":"Listed","group":"System","icon":"archive"}), json!({
        "id":"listed","title":"Listed","groups":[{"id":"sessions","title":"Kuvo Code","rows":[{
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
    cx.run_until_parked();
    assert!(!shown(cx,"row-alpha") && shown(cx,"row-beta"));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("archived");
    cx.run_until_parked();
    assert!(shown(cx,"row-alpha") && shown(cx,"row-beta"));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("missing");
    cx.run_until_parked();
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
    cx.run_until_parked();
    click(cx,"settings-title");
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.confirm_words()).is_none());
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/storage").is_empty());
    click(cx,"row-budget-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("2");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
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
    cx.run_until_parked();
    assert!(problem(cx) && shown(cx,"settings-folder-picker"), "said in place, the chooser still open");
    cx.simulate_keystrokes("cmd-a backspace");
    assert!(!problem(cx), "gone as the name changes");
    cx.simulate_input("api");
    click(cx,"settings-new-folder-make");
    assert!(problem(cx));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("trees");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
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
    stand_in.add_settings_section(json!({"id":"git","title":"Git","group":"Projects","icon":"branch"}),json!({
        "id":"git","title":"Git","groups":[{"id":"instructions","rows":[{"id":"instructions","title":"Instructions","kind":"text","can":true,"value":"","lines":{"min":3,"max":8}}]}]
    }));
    let (workspace,cx)=open(cx,stand_in.clone());
    section(&workspace,cx,"git");
    click(cx,"row-instructions-field");
    cx.simulate_input("  First");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Second  ");
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/git").is_empty());
    // Saved as it's left: a press anywhere else on the page.
    click(cx,"settings-title");
    cx.run_until_parked();
    let sent=bodies(&stand_in,"PATCH","kuvo/settings/git");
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
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("  release/  ");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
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
        "id":"listed","title":"Listed","groups":[{"id":"project-kuvo","title":"Kuvo Code","rows":[{
            "id":"sessions","title":"Kuvo Code","kind":"list",
            "search":{"placeholder":"Search archived sessions","empty":"No archived session matches “{query}”."},
            "items":[{"id":"alpha","title":"Alpha","line":"Kuvo Code","kind":"status","value":3}]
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
    cx.run_until_parked();
    assert!(settings(&workspace, cx).read_with(cx, |view, _| view.found_groups()).contains(&"This Mac › Overview".to_owned()));
    click(cx, "found-here-computer-keep-awake");
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.place()), "box//overview", "landed on the tab that has it");
    assert!(shown(cx, "row-keep-awake-switch"));
    click(cx, "row-keep-awake-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/computer");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["row"].as_str(), sent[0]["value"].as_bool()), (Some("keep-awake"), Some(false)));
}

#[gpui::test]
fn this_mac_says_how_kuvo_stands_here_and_what_macos_allows_its_helper(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { accessibility: true, later: vec!["screenRecording".into()], ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    stand_in.set_computer(|computer| computer.at_login = false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Overview"));
    assert!(shown(cx, "row-state") && shown(cx, "row-version") && shown(cx, "row-devices-switch"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-state")).as_deref(), Some("Kuvo Helper keeps it running."));
    // What needs you is there to look up, each with its way to it, though "Not Now" put the
    // heads-up off: Login Items off, and a permission that isn't allowed.
    assert!(!shown(cx, "permission-heads-up"));
    assert!(shown(cx, "row-login-items-open-login-items") && shown(cx, "row-allows-screenRecording-open-system-settings"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-screenRecording")).as_deref(), Some("Not allowed. Agents can’t look at the screen."));
    // Accessibility is allowed. Files explains what may be blocked and opens its pane.
    assert!(shown(cx, "row-allows-accessibility") && !shown(cx, "row-allows-accessibility-open-system-settings") && shown(cx, "row-allows-fullDiskAccess-open-system-settings"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-fullDiskAccess")).as_deref(), Some("Not allowed. Agents may be blocked from opening protected files."));
    // Login Items opens its own pane in System Settings.
    click(cx, "row-login-items-open-login-items");
    assert_eq!(cx.opened_url().as_deref(), Some("x-apple.systempreferences:com.apple.LoginItems-Settings.extension"));
}

#[gpui::test]
fn let_my_devices_connect_is_asked_first_as_its_turned_off_and_restart_says_what_stops(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer(|computer| computer.working = true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    // On for a new Mac. Turning it off is asked first, in the box's words; Cancel sends nothing.
    assert!(stand_in.computer().devices);
    click(cx, "row-devices-switch");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()).map(|(title, _, button)| (title, button)), Some(("Stop letting your devices connect?".into(), "Turn Off".into())));
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/computer").is_empty());
    click(cx, "confirm-go");
    assert!(!stand_in.computer().devices);
    // Back on, with nothing to ask.
    click(cx, "row-devices-switch");
    assert!(stand_in.computer().devices && !shown(cx, "settings-confirm"));

    // Restart says agents are at work before it stops them.
    click(cx, "row-state-restart");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Restart Kuvo on this Mac?".into(), "Agents are at work on this Mac now: what they’re doing stops. Kuvo is back in a moment.".into(), "Restart".into())));
    assert_eq!(stand_in.computer().restarted, 0);
    click(cx, "confirm-go");
    assert_eq!(stand_in.computer().restarted, 1);
}

#[gpui::test]
fn a_newer_version_is_said_in_the_rows_title_and_update_now_takes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer(|computer| computer.ready = Some("1.0.1".into()));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-version")).as_deref(), Some("It installs when nothing’s at work, or now."));
    // (Nothing at work: nothing to ask first.)
    click(cx, "row-version-update-now");
    assert_eq!(stand_in.computer().asked_to_update, 1);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-version")).as_deref(), Some("Up to date. It updates itself when nothing’s at work."));
}

/// From another computer's app, This Mac's page reads the same under that Mac's name, and what
/// opens only on that Mac says so instead of offering it.
#[gpui::test]
fn another_computers_page_is_named_for_it_and_opens_nothing_of_its_own_here(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions::nothing_allowed());
    let (workspace, cx) = open(cx, stand_in);
    let view = section(&workspace, cx, "Computer");
    assert_ne!(title(&workspace, cx).as_deref(), Some("This Mac"));
    assert!(view.read_with(cx, |view, _| view.row_why("row-allows-screenRecording")).is_some_and(|why| why.starts_with("Open it on ")));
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
    click(cx, "row-agent-reviewer-menu");
    click(cx, "menu-item-Edit…");
    click(cx, "settings-form-mode-menu");
    for (width, height) in [(1000., 800.), (1700., 1150.), (1100., 780.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let window = cx.update(|window, _| gpui::Bounds { origin: gpui::Point::default(), size: window.viewport_size() });
        assert_eq!(bounds(cx, "settings-sheet"), Some(window), "the sheet dims the whole {width}×{height} window");
        let form = bounds(cx, "settings-form").expect("its form");
        assert!((form.center().x - window.center().x).abs() < px(0.5) && (form.center().y - window.center().y).abs() <= px(4.), "the form is centred in the {width}×{height} window");
        let field = bounds(cx, "settings-form-mode-menu").expect("its field");
        let menu = bounds(cx, "menu").expect("its menu stays open");
        // Under its field, lined up with its leading edge, as it opened.
        assert_eq!(menu.left(), field.left(), "lined up with its field at {width}×{height}");
        // (Its motion in starts it 4 px higher.)
        let under = menu.top() - field.bottom();
        assert!(under >= kuvo_ui::anchor::GAP - px(4.) && under <= kuvo_ui::anchor::GAP, "just under its field at {width}×{height}: {under:?} below it");
    }
    // Still the menu's: a pick goes into the form it opened from.
    click(cx, "menu-item-Subagent");
    assert!(!shown(cx, "menu") && shown(cx, "settings-form"));
}

#[gpui::test]
fn agents_are_listed_as_the_box_says_and_edited_in_its_form(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Agents"));
    // The built-in ones, then yours; a built-in one you changed says so beside its name.
    for row in ["row-agent-build", "row-agent-plan", "row-agent-general", "row-agent-explore", "row-agent-reviewer", "row-agent-docs-writer"] {
        assert!(shown(cx, row), "{row}");
    }
    assert!(shown(cx, "row-agent-plan-badge") && !shown(cx, "row-agent-build-badge"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-agent-reviewer")).as_deref(), Some("A mode and a subagent · Reviews a change and says what's wrong, without fixing it."));
    // Turned on from its switch, from the row's revision.
    click(cx, "row-agent-docs-writer-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/agents");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("agent-docs-writer"), json!(true)));

    // Edit…: its form, with how it's used and its model each from a menu (how it's used: its
    // choices have lines, which side-by-side buttons can't show).
    click(cx, "row-agent-reviewer-menu");
    click(cx, "menu-item-Edit…");
    assert!(shown(cx, "settings-form"));
    assert!(view.read_with(cx, |view, cx| view.form().unwrap().read(cx).is_ready()));
    assert!(shown(cx, "settings-form-mode-menu") && shown(cx, "settings-form-may-edit-deny"));
    assert!(form_words(&view, cx).contains(&("mode".into(), "New sessions can start in it, and it works when you name it or another agent hands it part of the work.".into())));
    click(cx, "settings-form-mode-menu");
    click(cx, "menu-item-Subagent");
    // Its model from the model picker, as everywhere a model is picked.
    click(cx, "settings-form-model-menu");
    click(cx, "model-rail-anthropic");
    click(cx, "model-row-anthropic/claude-sonnet-4-5");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/settings/agents/agent-reviewer/edit");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["values"]["mode"], json!("subagent"));
    assert_eq!(sent[0]["values"]["model"], json!("anthropic/claude-sonnet-4-5"));
    // What it didn't change goes back as it opened: its rules, one a line.
    assert_eq!(sent[0]["values"]["allowed"], json!("Run commands: git diff *\nRun commands: git log *"));
    assert!(!shown(cx, "settings-form"), "done: the sheet closes");
}

#[gpui::test]
fn a_new_agent_is_made_from_its_form_and_one_of_yours_is_deleted_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    // A built-in one offers Reset to Built-In, not Delete.
    click(cx, "row-agent-plan-menu");
    assert!(shown(cx, "menu-item-Reset to Built-In…") && !shown(cx, "menu-item-Delete Agent…"));
    cx.simulate_keystrokes("escape");
    click(cx, "row-agents-add-new-agent");
    assert!(shown(cx, "settings-form"));
    click(cx, "settings-form-name-field");
    cx.simulate_input("Bug Hunter");
    click(cx, "settings-form-system-field");
    cx.simulate_input("Look for bugs; change nothing.");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/settings/agents/agents/add");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["values"]["name"].clone(), sent[0]["values"]["mode"].clone(), sent[0]["values"]["system"].clone()), (json!("Bug Hunter"), json!("subagent"), json!("Look for bugs; change nothing.")));

    // Delete, asked first in the box's words.
    click(cx, "row-agent-docs-writer-menu");
    click(cx, "menu-item-Delete Agent…");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Delete docs-writer?".into(), "It's removed from this Mac's settings.".into(), "Delete".into())));
    click(cx, "confirm-go");
    assert!(!shown(cx, "row-agent-docs-writer"));
    assert!(shown(cx, "row-agent-plan") && shown(cx, "row-agent-reviewer"), "the rest stay");
}

#[gpui::test]
fn claude_codes_agents_not_imported_yet_are_offered_and_one_imported_leaves_the_list(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    assert!(!shown(cx, "row-claude-security-auditor"), "one imported is among your agents, not listed again with nothing to do");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-claude-test-writer")).as_deref(), Some("Writes the tests a change is missing."));
    click(cx, "row-claude-test-writer-import");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/agents/claude-test-writer/import").len(), 1);
    assert!(!shown(cx, "row-claude-test-writer"), "imported: it leaves the list");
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
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Vault"));
    // What an agent waits for, its answers as buttons. Always Allow lets it use the item from now
    // on, which asks Touch ID or the computer's password first: where this app can't (as in this
    // test, with no way to ask), it's there, can't be pressed, and says why.
    let asks = view.read_with(cx, |view, _| view.page_rows().into_iter().filter(|key| key.starts_with("row-ask-")).collect::<Vec<_>>());
    assert_eq!(asks.len(), 2);
    assert!(shown(cx, &format!("{}-allow-once", asks[0])) && shown(cx, &format!("{}-always-allow", asks[0])));
    assert!(view.read_with(cx, |view, _| view.row_why(&asks[0])).is_some_and(|why| why.starts_with("Always Allow needs Touch ID") && !why.contains("iPhone")));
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

/// The Vault lists each integration's token on each computer that keeps it, in the box's words: the
/// integration's name and picture, the computer's name, the value hidden, and nothing to change or
/// delete it there. Its row opens that integration's sheet in Integrations, where it's managed (#5638).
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
    cx.run_until_parked();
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
fn the_sheet_opened_from_a_vault_row_scrolls_to_its_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.marketplace_sample(kuvo::stand_in::marketplace::Sample::InUse);
    stand_in.marketplace_fleet(kuvo::stand_in::marketplace::Layout::Eight);
    // (Refused, each row says why on a second line: more than the sheet shows.)
    for computer in ["mini-local-key", "lokum-tailscale-key", "hetzner-key", "studio-key", "build-1-key", "build-2-key", "air-key"] {
        stand_in.marketplace_sign_in_refused("sentry", computer);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    // (As its row in the Vault opens it: the first test clicks one.)
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.marketplace().update(cx, |view, cx| view.open_integration("sentry", Some("air-key"), window, cx));
        workspace.show_area(Area::Marketplace, window, cx);
    });
    cx.run_until_parked();
    let body = bounds(cx, "market-app-sheet-body").expect("Sentry's sheet");
    let first = bounds(cx, "market-signins-row-here-key").expect("this computer's row");
    let row = bounds(cx, "market-signins-row-air-key").expect("air's row");
    assert!(first.top() < body.top(), "the sheet is scrolled: its first row {first:?} is above its view {body:?}");
    assert!(row.top() >= body.top() && row.bottom() <= body.bottom(), "air's row {row:?} in the sheet's view {body:?}");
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
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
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
    cx.run_until_parked();
    assert_eq!(form.read_with(cx, |form, _| form.key_words()), ["This key has a passphrase: Kuvo Code's agent uses keys without one (ssh-keygen -p takes it off a copy)."]);
    assert!(!form.read_with(cx, |form, _| form.is_ready()));
    click(cx, "settings-form-submit");
    assert!(stand_in.with_vault(|vault| vault.sent.is_empty()), "refused: nothing added");
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ\nAAAAMwAAAAtzc2gtZWQyNTUxOQ\n-----END OPENSSH PRIVATE KEY-----\n";
    form.update(cx, |form, cx| form.set_text("private_key", key, cx));
    cx.run_until_parked();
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
    cx.run_until_parked();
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
    cx.run_until_parked();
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
/// not on a computer's Agents tab (#5210); a switch goes to the box.
#[gpui::test]
fn the_activity_card_is_on_appearance_not_on_a_computers_agents_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "agents");
    assert!(!shown(cx, "row-activity-outputs"));
    click(cx, "setting-appearance");
    assert!(shown(cx, "row-theme") && shown(cx, "row-activity-outputs"));
    click(cx, "row-activity-side-chats-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/activity");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("activity-side-chats"), json!(true)));
}

/// Your instructions for every session are on the Agents topic (with nothing else there: what's
/// each computer's own is on its Agents tab): written full width, and saved to the box as they're
/// left.
#[gpui::test]
fn instructions_for_every_session_are_on_agents_for_all_your_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "setting-agents");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Agents"));
    assert!(shown(cx, "row-instructions-field") && !shown(cx, "settings-shared") && !shown(cx, "row-agents-each"));
    // Not again on a computer's tabs.
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-agents");
    assert!(!shown(cx, "row-instructions-field"));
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
    assert!(!shown(cx, "settings-problem"));
}

/// A computer's own defaults for new sessions (agent, thinking) are on its Agents tab, and each is
/// sent to its box as picked.
#[gpui::test]
fn new_sessions_defaults_are_each_computers_own_on_its_agents_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "new-sessions");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Agents"));
    assert!(shown(cx, "row-agent") && shown(cx, "row-thinking"));
    let last = |stand_in: &StandIn| bodies(stand_in, "PATCH", "kuvo/settings/new-sessions").last().map(|sent| (sent["row"].clone(), sent["value"].clone()));
    for (row, item, value) in [("agent", "Codex", "codex-cli"), ("thinking", "High", "high")] {
        click(cx, &format!("row-{row}-menu"));
        click(cx, &format!("menu-item-{item}"));
        assert_eq!(last(&stand_in), Some((json!(row), json!(value))));
    }
    assert!(!shown(cx, "settings-problem"));
}

/// The model for new sessions' picker in Settings offers how hard it thinks, as the composer's does:
/// the box's levels for it (New Sessions' Thinking), the one held checked, a pick sent there and
/// shown beside the model (#5208).
#[gpui::test]
fn the_model_for_new_sessions_picker_offers_its_thinking_levels(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "new-sessions");
    click(cx, "model-0-menu");
    assert!(shown(cx, "model-reasoning"), "Reasoning on the right, as in the composer's");
    assert!(shown(cx, "model-effort-automatic") && shown(cx, "model-effort-high"));
    click(cx, "model-effort-high");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("thinking"), json!("high")));
    assert!(!shown(cx, "model-reasoning"), "picked: the picker goes");
    // (The other models' pickers have none: their settings keep no level.)
    click(cx, "model-1-menu");
    assert!(!shown(cx, "model-reasoning"));
}

/// Stop Kuvo Here… on This Mac's Overview says what stops and what stays before it's done, in the
/// box's words, and asks the box only once confirmed.
#[gpui::test]
fn stop_kuvo_here_says_what_stops_and_what_stays_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "computer");
    click(cx, "row-state-stop-kuvo-here");
    let (title, body, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("asked first");
    assert_eq!((title.as_str(), button.as_str()), ("Stop Kuvo on this Mac?", "Stop Kuvo"));
    assert!(body.ends_with("Your sessions, settings and files stay."), "{body}");
    assert!(stand_in.seen_at("POST", "kuvo/settings/computer/state/stop").is_empty());
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/computer/state/stop").len(), 1);
}

/// A computer's Advanced tab, as its box describes it: Diagnostics' Copy puts the box's words on
/// the clipboard and sends nothing; Reset to Defaults asks first. A section is drawn on the tab
/// its box names, over this app's own table; one naming a tab this app hasn't, on Advanced.
#[gpui::test]
fn advanced_copies_diagnostics_and_a_section_goes_on_the_tab_its_box_names(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let page = |id: &str, row: &str| json!({ "id": id, "title": id, "groups": [{ "id": "g", "rows": [{ "id": row, "title": row, "kind": "status", "value": "Kept" }] }] });
    stand_in.add_settings_section(json!({ "id": "conversations", "title": "Conversations", "group": "Agents & Tools", "icon": "message", "line": "", "keywords": [], "tab": "storage" }), page("conversations", "moved-here"));
    stand_in.add_settings_section(json!({ "id": "tomorrow", "title": "Tomorrow", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "tomorrow" }), page("tomorrow", "from-tomorrow"));
    let (_workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-storage");
    assert!(shown(cx, "row-moved-here"), "on the tab its box names");
    click(cx, "settings-tab-agents");
    assert!(!shown(cx, "row-moved-here"), "not where this app's table had it");
    click(cx, "settings-tab-advanced");
    assert!(shown(cx, "row-from-tomorrow") && shown(cx, "row-logs-folder") && shown(cx, "row-reset"));
    assert!(!shown(cx, "row-settings-file"), "Kuvo's settings aren't a file to edit (#5211)");
    click(cx, "row-diagnostics-copy");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.starts_with("Kuvo Code 1.4.0\n"), "{copied}");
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
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-advanced");
    let titled = bounds(cx, "row-titled-row").expect("the titled group's row");
    let untitled = bounds(cx, "row-untitled-row").expect("the untitled group's row");
    assert_eq!(untitled.origin.y, titled.origin.y + titled.size.height, "in the same card, right under it");
}

/// Appearance › Show in Sidebar: each area's row has its icon before its name, the one the rail
/// draws it with (both from `Area::icon`, #5805).
#[gpui::test]
fn show_in_sidebar_draws_each_area_with_its_rail_icon(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand_in);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(1400.)));
    click(cx, "rail-settings");
    click(cx, "setting-appearance");
    for area in Area::HIDEABLE {
        let row = format!("row-show-{}", area.slug());
        assert!(shown(cx, &format!("{row}-icon")), "{row} has its icon");
    }
}

/// Diagnostics' Copy says Copied, with a check, for two seconds after each click (as a message's
/// Copy does), and stays the same button to click again meanwhile.
#[gpui::test]
fn copy_diagnostics_says_copied_for_two_seconds(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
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
    cx.run_until_parked();
    assert!(copied(cx).is_some(), "a second click starts its two seconds again");
    cx.executor().advance_clock(std::time::Duration::from_millis(1100));
    cx.run_until_parked();
    assert_eq!(copied(cx), None, "back to Copy");
    assert_eq!(width(cx), at_rest, "drawn as Copy again");
}

/// Git as the box describes it: no Save buttons; a field is saved as it's left (or on Return),
/// with its row's revision, and leaving one unchanged sends nothing. The instructions are written
/// full width under their group's heading, not titled again.
#[gpui::test]
fn fields_save_as_theyre_left_and_instructions_are_full_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(false) {
        stand_in.add_settings_section(section, page);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "git");
    assert!(!shown(cx, "row-branch-prefix-save") && !shown(cx, "row-commit-instructions-save"));
    // The instructions' own title isn't drawn: the group's heading says it.
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-commit-instructions")).as_deref(), Some(""));
    let prefix = bounds(cx, "row-branch-prefix-field").unwrap();
    let area = bounds(cx, "row-commit-instructions-field").unwrap();
    assert!(area.size.width > prefix.size.width * 2., "full width");
    // Left unchanged: nothing.
    click(cx, "row-branch-prefix-field");
    click(cx, "settings-title");
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/git").is_empty());
    // Typed and left: saved, from the row's revision.
    click(cx, "row-branch-prefix-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("sam/");
    click(cx, "row-commit-instructions-field");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/git");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("branch-prefix"), json!("sam/")));
    assert!(sent[0]["was"].as_str().is_some_and(|was| !was.is_empty()));
    // Return adds a line in the instructions; leaving saves them.
    cx.simulate_input("Say why");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Keep it short");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/settings/git").len(), 1);
    click(cx, "settings-title");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/git");
    assert_eq!((sent[1]["row"].clone(), sent[1]["value"].clone()), (json!("commit-instructions"), json!("Say why\nKeep it short")));
    // Escape puts back what the box has.
    click(cx, "row-branch-prefix-field");
    cx.simulate_input("oops");
    cx.simulate_keystrokes("escape");
    let text = view.read_with(cx, |view, cx| view.field("row-branch-prefix").unwrap().read(cx).text().to_owned());
    let shown_value = view.read_with(cx, |view, _| view.row_value("row-branch-prefix"));
    assert_eq!(Some(text), shown_value);
}

/// Storage as the box describes it: the whole as one bar with each part's name and size, a
/// breakdown that opens, Refresh; an Outputs card; and Clean Up removing worktrees safe to remove
/// and deleting archived sessions right there, each asking first in the box's words.
#[gpui::test]
fn storage_shows_its_parts_and_cleans_up_worktrees_and_archived_sessions_in_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(false) {
        stand_in.add_settings_section(section, page);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "storage");
    assert!(shown(cx, "row-used-bar"));
    // Sessions, Worktrees, Outputs, Browser, the Library's copies (with their limit), Logs, Other.
    for ix in 0..7 {
        assert!(shown(cx, &format!("row-used-part-{ix}")), "part {ix}");
    }
    assert!(!shown(cx, "row-used-breakdown-list"));
    click(cx, "row-used-breakdown");
    assert!(shown(cx, "row-used-breakdown-list"));
    click(cx, "row-used-breakdown");
    assert!(!shown(cx, "row-used-breakdown-list"));
    click(cx, "row-used-refresh");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/storage/used/refresh").len(), 1);
    // The size beside Kuvo's folder; the budget's common values in its field's menu.
    assert!(shown(cx, "row-home-folder-aside"));
    assert!(shown(cx, "row-older-budget-picks-menu"));
    // Outputs: Older versions with their size and Clear…, and how much of them to keep.
    let (older, budget) = view.read_with(cx, |view, _| (view.row_title("row-older-copies"), view.row_title("row-older-budget")));
    assert_eq!((older.as_deref(), budget.as_deref()), (Some("Older versions"), Some("Keep older versions up to")));
    assert_eq!(view.read_with(cx, |view, _| view.row_aside("row-older-copies")).as_deref(), Some("805.3 MB"));
    assert!(!shown(cx, "row-copies"), "no row that only says a size");
    // No row that only sends you to another page.
    assert!(!shown(cx, "row-manage-worktrees") && !shown(cx, "row-manage-archived"));
    // Worktrees safe to remove, with what they take, and how many others stay.
    let trees = view.read_with(cx, |view, _| (view.row_title("row-worktrees-safe"), view.row_aside("row-worktrees-safe"), view.row_detail("row-worktrees-safe")));
    assert_eq!((trees.0.as_deref(), trees.1.as_deref()), (Some("9 worktrees safe to remove"), Some("3.8 GB")));
    assert!(trees.2.unwrap_or_default().ends_with("The other 5 (1.8 GB) are in use or have work not merged yet."));
    // (A tall window, so Clean Up is on screen.)
    cx.simulate_resize(size(px(1280.), px(2400.)));
    click(cx, "row-worktrees-safe-remove");
    let (title, body, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("Remove… asks first");
    assert_eq!((title.as_str(), button.as_str()), ("Remove 9 worktrees?", "Remove"));
    assert!(body.starts_with("Their folders go from this Mac (3.8 GB)."), "{body}");
    assert!(stand_in.seen_at("POST", "kuvo/settings/storage/worktrees-safe/remove-safe").is_empty(), "nothing until it's confirmed");
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/storage/worktrees-safe/remove-safe").len(), 1);
    // Archived sessions, with what they take, deleted from here.
    let archived = view.read_with(cx, |view, _| (view.row_title("row-archived-sessions"), view.row_aside("row-archived-sessions")));
    assert_eq!((archived.0.as_deref(), archived.1.as_deref()), (Some("23 archived sessions"), Some("310 MB")));
    click(cx, "row-archived-sessions-delete");
    let (title, _, button) = view.read_with(cx, |view, _| view.confirm_words()).expect("Delete… asks first");
    assert_eq!((title.as_str(), button.as_str()), ("Delete 23 archived sessions?", "Delete"));
    click(cx, "confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/storage/archived-sessions/delete-archived").len(), 1);
}

/// Storage as it's first measured: the sizes Clean Up would free say they're being measured,
/// never 0.
#[gpui::test]
fn storage_being_measured_says_so_beside_what_it_would_free(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(true) {
        stand_in.add_settings_section(section, page);
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "storage");
    for row in ["row-worktrees-safe", "row-archived-sessions"] {
        assert_eq!(view.read_with(cx, |view, _| view.row_aside(row)).as_deref(), Some("Measuring…"), "{row}");
    }
    let line = view.read_with(cx, |view, _| view.row_detail("row-worktrees-safe")).unwrap_or_default();
    assert!(line.ends_with("The other 5 are in use or have work not merged yet."), "{line}");
    // The meter has no title meanwhile, nor a space for one: Measuring… and Refresh over its bar.
    assert!(!shown(cx, "row-used-title"), "no title while it's measured");
    assert!(shown(cx, "row-used-busy") && shown(cx, "row-used-refresh") && shown(cx, "row-used-bar"));
    let (busy, bar) = (bounds(cx, "row-used-busy").expect("Measuring…"), bounds(cx, "row-used-bar").expect("its bar"));
    assert!(busy.bottom() <= bar.top(), "Measuring… over the bar");
}

/// No Settings row opens a section Settings doesn't show (one drawn elsewhere in the app, or none
/// at all): it would land on a page with nothing about it.
#[test]
fn no_settings_row_names_a_section_settings_does_not_show() {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(false) {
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
    for id in &listed {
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
    let view = section(&workspace, cx, "accounts");
    assert!(view.read_with(cx, |view, _| view.account_act("codex-cli", "addAnother").is_some()));
    click(cx, "account-codex-cli-menu");
    click(cx, "menu-item-Add Another Account…");
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.sign_in().is_some()));
    // Codex offers two ways (its browser sign-in and an API key): the browser's is picked.
    click(cx, "sign-in-way-0");
    let starts = stand_in.seen_at("POST", "kuvo/sign-in/start");
    let start = starts.last().expect("new account sign-in");
    assert!(start.path.contains("integration=codex-cli%40added"), "{}", start.path);
    if completed { stand_in.end_sign_ins(Ending::Complete, None); }
    let sheet = view.read_with(cx, |view, _| view.sign_in().unwrap().clone());
    sheet.update(cx, |sheet, cx| sheet.close(cx));
    cx.run_until_parked();
    assert!(stand_in.seen().iter().any(|seen| seen.method == "DELETE" && seen.path.starts_with("kuvo/agents/api/kuvo/accounts/codex-cli")));
    let accounts = BoxClient::new(stand_in).sign_in_accounts().unwrap();
    assert_eq!(accounts.agents.iter().any(|entry| entry.integration.id.starts_with("codex-cli@added")), completed);
}

#[gpui::test]
fn a_mac_added_as_a_machine_shows_macos_in_settings(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // devbox is kind: "machine", but when its box reports macOS in `system`, Settings must show
    // "macOS", not assume "Linux".
    stand_in.set_computer_system("key_devbox", Some("macOS 15.1"));
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Permissions");
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_kind()), "macOS");
    assert!(shown(cx, "settings-computer-kind"));

    // A machine without a reported system omits the OS label instead of guessing Linux.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer_system("key_devbox", None);
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "Permissions");
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_kind()), "");
    assert!(!shown(cx, "settings-computer-kind"));
}

/// A computer that stops answering while its settings are open (#994): its page keeps what was
/// read, with one quiet line in the box's words and Try Again; Try Again failing says it was tried
/// just now; and the line goes as soon as it answers again. Its changes stay on (it isn't known
/// to be offline: the revision guard keeps an edit on old data safe).
#[gpui::test]
fn a_computer_that_stops_answering_keeps_its_page_with_one_quiet_line_until_it_answers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    assert!(shown(cx, "row-never-staging.example") && !shown(cx, "settings-stale"));
    let view = settings(&workspace, cx);

    // It stops answering; the page is read again (its tab picked again).
    devbox.set_down(true);
    click(cx, "settings-tab-browser");
    assert!(shown(cx, "row-never-staging.example"), "what was read stays");
    assert!(shown(cx, "settings-stale") && shown(cx, "settings-stale-retry"));
    let (words, writes) = view.read_with(cx, |view, _| view.stale_line()).expect("the line");
    assert!(words.starts_with("Couldn’t refresh from devbox · showing data from "), "{words}");
    assert!(writes, "changes stay on");
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("couldn’t be read"), "no technical line");
    // The line is the window's box's (it knows whether devbox is away), never devbox's.
    assert!(!stand_in.seen_at("GET", "kuvo/computers/stale").is_empty());

    // Try Again, still not answering: the line comes back, tried just now.
    click(cx, "settings-stale-retry");
    assert!(shown(cx, "settings-stale-tried") && shown(cx, "row-never-staging.example"));
    assert!(!view.read_with(cx, |view, _| view.stale_retrying()));

    // It answers again: Try Again reads it, and the line goes.
    devbox.set_down(false);
    click(cx, "settings-stale-retry");
    assert!(!shown(cx, "settings-stale") && shown(cx, "row-never-staging.example"));
    assert_eq!(view.read_with(cx, |view, _| view.stale_line()), None);
}

/// A computer the box says is away keeps its page as last read, saying it's offline; its changes
/// are off, quietly (nothing is sent to it), and come back with it.
#[gpui::test]
fn a_computer_known_offline_keeps_its_page_with_its_changes_off(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    assert!(shown(cx, "row-never-staging.example"));
    let view = settings(&workspace, cx);

    stand_in.set_away("key_devbox", true);
    devbox.set_down(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "row-never-staging.example") && shown(cx, "settings-tabs"), "its page, as last read");
    let (words, writes) = view.read_with(cx, |view, _| view.stale_line()).expect("the line");
    assert!(words.starts_with("devbox is offline · showing data from ") && words.ends_with(" · changes aren’t available while it’s offline"), "{words}");
    assert!(!writes);
    assert!(!shown(cx, "settings-away"));
    // Its switch and menu are drawn off; Offer Again too.
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-tidies")), Some(false));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-search-engine")), Some(false));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-never-staging.example")), Some(false));
    click(cx, "row-tidies-switch");
    assert!(devbox.seen_at("PATCH", "kuvo/settings/browser").is_empty());

    // Back: read again, the line gone, its changes on.
    stand_in.set_away("key_devbox", false);
    devbox.set_down(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "settings-stale") && shown(cx, "row-never-staging.example"));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-tidies")), Some(true));
    click(cx, "row-tidies-switch");
    assert_eq!(devbox.seen_at("PATCH", "kuvo/settings/browser").len(), 1);
}

/// Try Again under way when the box says the computer went away: the reads it waited on are gone,
/// so it's over: the line says offline, and Try Again can be pressed again (never stuck on
/// Refreshing…).
#[gpui::test]
fn try_again_under_way_ends_when_the_computer_goes_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    let view = settings(&workspace, cx);
    devbox.set_down(true);
    click(cx, "settings-tab-browser");
    assert!(shown(cx, "settings-stale-retry"));
    // (Pressed, its reads still on their way.)
    view.update(cx, |view, cx| view.show_retrying(cx));
    cx.run_until_parked();
    assert!(shown(cx, "settings-stale-refreshing"));
    stand_in.set_away("key_devbox", true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.stale_retrying()));
    assert!(shown(cx, "settings-stale-retry") && !shown(cx, "settings-stale-refreshing"));
    assert!(view.read_with(cx, |view, _| view.stale_line()).is_some_and(|(words, writes)| words.starts_with("devbox is offline") && !writes));
}

/// A change on another computer made on data that's since changed there is turned down by its box,
/// the page comes back as it is now, and it says where it was updated from (#994).
#[gpui::test]
fn an_edit_on_another_computers_old_data_is_refused_and_the_page_refreshes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    let view = settings(&workspace, cx);
    // Changed on devbox meanwhile.
    devbox.set_browser_setting("tidiesAgentTabs", json!(false));
    click(cx, "row-tidies-switch");
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("Updated from devbox — check and try again"));
    // The page is devbox's now: the next flip is from its revision.
    click(cx, "row-tidies-switch");
    let sent = bodies(&devbox, "PATCH", "kuvo/settings/browser");
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["was"], sent[1]["was"]);
    assert_eq!(sent[1]["value"], json!(true));
}

// MARK: The Vault page (#5656): one list of items, Add… for each kind with who may use it chosen
// as it's added, and import, backup and restore in sheets of their own on the computer whose Vault
// it is. The box says what each row shows; these tests look at what the app draws and sends.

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
    assert!(!shown(cx, "row-item-v_github0001-tags") && shown(cx, "row-item-v_openai0001-tags"));
    // Three items: neither a search nor filters, and no count.
    assert!(!shown(cx, "row-items-field") && !shown(cx, "row-items-chip-0") && !shown(cx, "row-items-heading-count"));
    // Integration tokens: one folded line, opened to show where each is kept.
    assert!(shown(cx, "row-integration-tokens") && !shown(cx, "row-integration-github-k1"));
    click(cx, "row-integration-tokens");
    assert!(shown(cx, "row-integration-github-k1"));
    // Backup: under its heading, one row saying when, its two buttons.
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-backup")).as_deref(), Some("Last backup: Nov 28"));
    assert!(shown(cx, "row-backup-restore") && shown(cx, "row-backup-back-up"));
    // Add…: a menu of the kinds, then importing.
    click(cx, "row-items-heading-add");
    for kind in ["Sign-in", "API Key", "SSH Key", "File", "Note", "Import from a Password Manager…"] {
        assert!(shown(cx, &format!("menu-item-{kind}")), "{kind} in Add…");
    }
}

/// Every card on the Vault page is under a heading (#5799): the integration tokens are the Items
/// card's last row, Pause Agents' Use is under Agents' Access, Backup under its own.
#[gpui::test]
fn every_card_on_the_vault_page_has_its_heading(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let cards = view.read_with(cx, |view, _| view.page_cards());
    let headings: Vec<&str> = cards.iter().map(|(heading, _)| heading.as_str()).collect();
    assert_eq!(headings, ["Items", "Agents’ Access", "Backup", "Activity"]);
    assert_eq!(cards[0].1.last().map(String::as_str), Some("row-integration-tokens"));
    assert!(cards[0].1.iter().any(|key| key == "row-item-v_github0001"));
    assert_eq!(cards[1].1, ["row-pause"]);
}

#[gpui::test]
fn many_items_are_counted_filtered_and_searched_and_what_waits_shows_its_bot(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "many");
    let items = |view: &Entity<SettingsView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.page_rows().into_iter().filter(|key| key.starts_with("row-item-")).count());
    assert_eq!(items(&view, cx), 24);
    assert!(shown(cx, "row-items-heading-count"));
    // Files only.
    click(cx, "row-items-chip-4");
    assert_eq!(items(&view, cx), 3);
    click(cx, "row-items-chip-0");
    assert_eq!(items(&view, cx), 24);
    // Searched.
    click(cx, "row-items-field");
    cx.simulate_input("stripe");
    assert_eq!(items(&view, cx), 2);
    // What waits for you, each with its bot's face; a refused token said on the folded line.
    assert!(shown(cx, "row-ask-q_herald0001-face") && shown(cx, "row-ask-q_herald0001-give"));
    assert!(shown(cx, "row-paused-bot_ranger-let-go-on"));
    assert!(shown(cx, "row-integration-tokens-badge"));
}

#[gpui::test]
fn an_empty_vault_says_what_its_for_and_offers_add_import_and_restore(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "empty");
    assert!(view.read_with(cx, |view, _| view.row_detail("row-items-empty")).is_some_and(|words| words.starts_with("Keep website sign-ins, API keys")));
    assert!(shown(cx, "row-items-empty-add") && shown(cx, "row-items-empty-import-from-a-password-manager") && shown(cx, "row-items-empty-restore-a-backup"));
    assert!(!shown(cx, "row-backup"), "nothing to back up yet");
    assert!(!shown(cx, "row-items-heading-add"), "one Add…: the first step's");
}

#[gpui::test]
fn an_api_key_is_added_for_my_bots_by_default(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    assert!(shown(cx, "settings-form") && shown(cx, "settings-form-who-bots"));
    assert!(!shown(cx, "settings-form-bots-picks"), "My Bots: no faces to pick");
    click(cx, "settings-form-name-field");
    cx.simulate_input("RESEND_API_KEY");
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
    cx.run_until_parked();
    assert_eq!(form_text(&view, cx, "name").as_deref(), Some("staging.env"), "named for its file");
    form.update(cx, |form, cx| form.chose_file("file", "too-big.bin", vec![7u8; 720_000], cx));
    assert!(form_words(&view, cx).contains(&("file".into(), "That file is too big for the Vault (at most about 700 KB).".into())));
    form.update(cx, |form, cx| form.chose_file("file", "empty.txt", Vec::new(), cx));
    assert!(form_words(&view, cx).contains(&("file".into(), "That file is empty.".into())));
    form.update(cx, |form, cx| form.chose_file("file", "staging.env", staging, cx));
    cx.run_until_parked();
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
    cx.run_until_parked();
    assert!(!shown(cx, "settings-form"), "nothing typed: it goes");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-API Key");
    click(cx, "settings-form-name-field");
    cx.simulate_input("OPENAI_API_KEY");
    cx.simulate_click(gpui::point(px(1240.), px(1500.)), Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "settings-form"), "something typed: it stays");
}

#[gpui::test]
fn an_import_picks_sign_ins_adds_them_for_who_was_chosen_and_says_what_couldnt_be(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    click(cx, "row-items-heading-add");
    click(cx, "menu-item-Import from a Password Manager…");
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).expect("the import sheet");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "choose");
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/1Password-export.1pux".into(), cx));
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "pick");
    // Nothing ticked; one already in the Vault can't be.
    sheet.update(cx, |sheet, cx| {
        sheet.tick("i_github", cx);
        for id in ["i_cloudflare", "i_figma", "i_linear", "i_namecheap", "i_oldstaging", "i_posthog", "i_stripe"] {
            sheet.tick(id, cx);
        }
        sheet.pick_who("bot_mira", cx);
    });
    cx.run_until_parked();
    assert!(shown(cx, "vault-import-add"));
    click(cx, "vault-import-add");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "imported");
    let calls = stand_in.with_vault(|vault| vault.calls.clone());
    let add = calls.iter().find(|(route, _)| route == "POST kuvo/vault/import/add").expect("added");
    assert_eq!(add.1["ids"].as_array().unwrap().len(), 7, "GitHub is in the Vault already");
    assert_eq!(add.1["who"], json!([{ "bot": "bot_mira" }]), "who may use them goes with the add");
    assert!(shown(cx, "vault-import-failed") && shown(cx, "vault-import-trash"));
    assert_eq!(view.read_with(cx, |view, cx| view.vault_sheet().map(|sheet| sheet.read(cx).step_name())), Some("imported"));
}

#[gpui::test]
fn closing_an_import_forgets_what_was_read_and_an_encrypted_export_says_how_to_export_one(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    view.update(cx, |view, cx| view.open_vault_sheet("vault-import", cx));
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).unwrap();
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/bitwarden-encrypted.json".into(), cx));
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "encrypted");
    assert!(shown(cx, "vault-import-help"));
    sheet.update(cx, |sheet, cx| sheet.read_export("/made-up/1Password-export.1pux".into(), cx));
    cx.run_until_parked();
    click(cx, "vault-sheet-x");
    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()));
    assert!(stand_in.with_vault(|vault| vault.calls.iter().any(|(route, body)| route == "POST kuvo/vault/import/forget" && body["token"] == json!("t_import0001"))));
}

#[gpui::test]
fn a_backup_asks_its_you_first_wants_its_password_twice_and_never_keeps_it(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let asked = seeing(cx, kuvo::confirm_you::Answer::No);
    click(cx, "row-backup-back-up");
    assert_eq!(asked.lock().unwrap().as_slice(), ["back up the Vault"]);
    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()), "not you: no sheet");
    seeing(cx, kuvo::confirm_you::Answer::Yes);
    click(cx, "row-backup-back-up");
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).expect("the backup sheet");
    // Keyboard only: typed in the first, Tab past its eye to the second.
    click(cx, "vault-backup-password");
    cx.simulate_input("made-up");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("x");
    assert!(shown(cx, "vault-backup-mismatch"), "Tab went to the second field");
    // One typed, the other not: Return gets nowhere.
    sheet.update(cx, |sheet, cx| {
        sheet.type_in("password", "made-up backup pass", cx);
        sheet.type_in("confirm", "", cx);
        sheet.press(cx);
    });
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "password");
    // One eye shows both.
    assert!(shown(cx, "vault-password-show"));
    // A second that can't become the first is said as it's typed; Return gets nowhere.
    sheet.update(cx, |sheet, cx| sheet.type_in("confirm", "made-up backup pax", cx));
    cx.run_until_parked();
    assert!(shown(cx, "vault-backup-mismatch"), "said as it's typed");
    sheet.update(cx, |sheet, cx| {
        sheet.type_in("confirm", "made-up backup pas", cx);
        sheet.press(cx);
    });
    cx.run_until_parked();
    assert!(shown(cx, "vault-backup-mismatch"));
    sheet.update(cx, |sheet, cx| {
        sheet.type_in("confirm", "made-up backup pass", cx);
        sheet.save_at("/made-up/kuvo-vault-2026-12-07.kuvobackup".into(), "made-up backup pass".into(), cx);
    });
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "saved");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-backup")).as_deref(), Some("Last backup: today"), "the page behind says so at once");
    let calls = stand_in.with_vault(|vault| vault.calls.clone());
    let backup = calls.iter().find(|(route, _)| route == "POST kuvo/vault/backup").unwrap();
    assert_eq!(backup.1["password"], json!(19), "the stand-in keeps its length, as the test reads it");
}

#[gpui::test]
fn a_restore_with_a_wrong_password_keeps_its_file_then_says_what_it_adds_and_adds_it(cx: &mut TestAppContext) {
    let (stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let client = view.read_with(cx, |view, _| view.client().cloned()).unwrap();
    view.update(cx, |view, cx| view.show_vault_sheet(client, kuvo::settings::vault_sheets::Which::Restore, Some("/made-up/kuvo-vault-2026-12-07.kuvobackup".into()), cx));
    let sheet = view.read_with(cx, |view, _| view.vault_sheet().cloned()).unwrap();
    sheet.update(cx, |sheet, cx| {
        sheet.type_in("password", "not it", cx);
        sheet.press(cx);
    });
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| (sheet.step_name(), sheet.problem())), ("restore", Some("That password didn’t open this backup. Try again.".to_owned())));
    assert!(shown(cx, "vault-restore-wrong") && shown(cx, "vault-restore-file"), "said under the field; the file stays chosen");
    sheet.update(cx, |sheet, cx| {
        sheet.type_in("password", kuvo::stand_in::settings::vault::BACKUP_PASSWORD, cx);
        sheet.press(cx);
    });
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "preview");
    assert!(shown(cx, "vault-restore-what"));
    sheet.update(cx, |sheet, cx| sheet.press(cx));
    cx.run_until_parked();
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.step_name()), "restored");
    assert!(stand_in.with_vault(|vault| vault.calls.iter().any(|(route, _)| route == "POST kuvo/vault/backup/restore")));
}
