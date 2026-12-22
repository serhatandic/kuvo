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
use kuvo::settings::sign_in::{CHOICES_SHOWN, POLL, Step};
use kuvo::stand_in::settings::{Ending, Storage};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    open_client(cx, BoxClient::new(stand_in))
}

fn open_client(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Workspace>, &mut VisualTestContext) {
    // (A computer's tab is read whole on a thread of its own: `park` waits for it.)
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

/// The window run until it's parked, the tabs it asked for first let answer: a computer's tab is
/// read whole on a thread of its own, and what it answers is drawn before this returns.
fn park(cx: &mut VisualTestContext) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let asked = tabs_on_their_way(cx);
        cx.run_until_parked();
        if !asked && !tabs_on_their_way(cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "a tab asked for never answered");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Whether the settings in the window (a workspace's, or the live tests' own) wait on a tab.
fn tabs_on_their_way(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let settings = window.root::<Workspace>().flatten().and_then(|workspace| workspace.read(cx).area_view(Area::Settings)).and_then(|view| view.read(cx).settings().cloned());
        let settings = settings.or_else(|| window.root::<live::Host>().flatten().map(|host| host.read(cx).settings.clone()));
        settings.is_some_and(|settings| settings.read(cx).tabs_on_their_way())
    })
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
    park(cx);
}

/// Signs in to another of OpenCode's accounts from its row, as to any agent's: its sign-in sheet,
/// searched for `typed`, the first one found.
fn choose_opencode_provider(cx: &mut VisualTestContext, typed: &str) {
    click(cx, "row-program-opencode-agent-add-provider");
    assert!(shown(cx, "sign-in-search"), "searched first");
    cx.simulate_input(typed);
    park(cx);
    click(cx, "sign-in-choice-0");
}

/// What was sent to an account's action on Accounts, as the box describes it (`row`: the
/// account's row there).
fn acted(stand_in: &StandIn, row: &str, action: &str) -> Vec<serde_json::Value> {
    let route = format!("kuvo/settings/accounts/{}/{action}", kuvo_box::paths::segment(row));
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
    for (tab, row) in [("accounts", "row-account-agents-claude-code"), ("agents", "row-new-model"), ("permissions", "row-default-mode"), ("browser", "row-search-engine")] {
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
    park(cx);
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
    // Another computer opens at the tab open here.
    click(cx, "settings-computer-key_devbox");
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
        park(cx);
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
    park(cx);
    view.update(cx, |view, _| view.scroll_page_to(3));
    park(cx);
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
    assert_eq!(devbox.seen_at("GET", "kuvo/settings/tabs/permissions").len(), 1);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-other-computers")), devbox_line);
    // Only Settings changed: the window still shows this Mac.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.box_name().to_string()), "This Mac");
    // A change there goes to the machine's box, never this Mac's.
    click(cx, "row-other-computers-switch");
    assert_eq!(bodies(&devbox, "PATCH", "kuvo/settings/permissions").len(), 1);
    assert!(stand_in.seen_at("PATCH", "kuvo/settings/permissions").is_empty());
    // Its Accounts are that box's too: its whole tab, read from it, nothing of this Mac's.
    section(&workspace, cx, "Accounts");
    assert_eq!(devbox.seen_at("GET", "kuvo/settings/tabs/accounts").len(), 1, "one Accounts tab from devbox");
    assert!(stand_in.seen_at("GET", "kuvo/settings/tabs/accounts").is_empty());
    assert!(shown(cx, "row-account-agents-claude-code"));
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
    assert_eq!(stand_in.seen().len(), before);
    // Add a Machine… goes to the Computers area's.
    click(cx, "settings-add-machine");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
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
    park(cx);
    assert!(shown(cx, "row-account-agents-claude-code") && !shown(cx, "settings-away") && !shown(cx, "settings-unreached"));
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
    park(cx);
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "This Mac");
    assert!(shown(cx, "row-never-bank.example") && !shown(cx, "row-never-staging.example"), "this Mac's own page, read afresh");
    // A change now is this Mac's, never the one that left's.
    click(cx, "row-tidies-switch");
    assert_eq!(stand_in.seen_at("PATCH", "kuvo/settings/browser").len(), 1);
    assert!(stand_in.peer_box("key_devbox").expect("devbox").seen_at("PATCH", "kuvo/settings/browser").is_empty());
    // Back, to the place kept from when it was there, is the window's too: nothing waits forever.
    cx.simulate_keystrokes("cmd-[");
    park(cx);
    assert!(!shown(cx, "settings-away") && !shown(cx, "note-sections"));
}

/// Accounts is the computer's accounts and their notices: no link to Insights (it's in the rail),
/// and nothing about a service Kuvo hasn't (#5175, #5210).
#[gpui::test]
fn accounts_has_no_insights_link_and_says_nothing_of_devin(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    assert!(shown(cx, "row-account-agents-claude-code") && !shown(cx, "row-underTenPercent"));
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
    stand_in.settings_readable(true);
    click(cx, "settings-sections-problem-retry");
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
        assert_eq!(lands(cx, "permissions"), format!("box/{key}/permissions"), "{name}");
    }
}

/// A place that names a section (one kept from before, a link) opens the tab its own computer's
/// box draws it on, whichever computer is shown; one shown nowhere opens that computer's
/// Overview, never Advanced.
#[gpui::test]
fn a_place_naming_a_section_goes_by_its_own_computer_and_never_falls_to_advanced(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    for (each, tab) in [(&stand_in, "storage"), (&devbox, "browser")] {
        each.add_settings_section(
            json!({ "id": "conversations", "title": "Conversations", "group": "Agents & Tools", "icon": "message", "line": "", "keywords": [], "tab": tab }),
            json!({ "id": "conversations", "title": "Conversations", "groups": [{ "id": "g", "rows": [{ "id": "kept", "title": "Kept", "kind": "status", "value": "Yes" }] }] }),
        );
    }
    let (workspace, cx) = open(cx, stand_in);
    your_settings(&workspace, cx);
    let view = settings(&workspace, cx);
    // (Each computer's sections are read once it's been shown.)
    pick(&workspace, cx, "devbox");
    pick(&workspace, cx, "This Mac");
    for (named, opens) in [
        ("box/key_devbox/conversations", "box/key_devbox/browser"),
        ("box//conversations", "box//storage"),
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
    for (each, tab) in [(&stand_in, "storage"), (&devbox, "browser")] {
        each.add_settings_section(json!({ "id": "tomorrow", "title": "Tomorrow", "group": "System", "icon": "sparkle", "line": "", "keywords": [], "tab": "tomorrow" }), page("tomorrow", "from-tomorrow"));
        each.add_settings_section(json!({ "id": "conversations", "title": "Conversations", "group": "Agents & Tools", "icon": "message", "line": "", "keywords": [], "tab": tab }), page("conversations", "kept"));
    }
    let (workspace, cx) = open_client(cx, BoxClient::new(StaleSearch { at: stand_in, behind: false }));
    your_settings(&workspace, cx);
    let view = settings(&workspace, cx);
    for (result, place, row) in [
        ("found-key_devbox-conversations-kept", "box/key_devbox/browser", "row-kept"),
        ("found-here-conversations-kept", "box//storage", "row-kept"),
        ("found-here-tomorrow-from-tomorrow", "box//advanced", "row-from-tomorrow"),
    ] {
        click(cx, "settings-search");
        cx.simulate_input("zephyr");
        park(cx);
        assert_eq!(view.read_with(cx, |view, _| view.found_groups()), ["This Mac › Storage", "This Mac › Advanced", "devbox › Browser"]);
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
        // Computers still serve Usage on Accounts to older apps. This app replaces it on Notifications.
        let tab = if section.id == "usage" { None } else { section.tab };
        assert_eq!(tab_for(section.id, &[]).map(|tab| tab.id), tab, "{}", section.id);
        assert_eq!(off_tabs, tab.is_none(), "{} is on a tab, or placed off them", section.id);
    }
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
    section(&workspace, cx, "new-sessions");
    assert!(!shown(cx, "row-default-mode"));
}

#[gpui::test]
fn settings_model_rows_open_the_shared_picker_without_nested_controls(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in);
    section(&workspace, cx, "new-sessions");
    for row in ["new-model", "title-model", "subagent-model"] {
        click(cx, &format!("row-{row}-menu"));
        assert!(shown(cx, "model-picker") && shown(cx, "model-rail-openai"), "{row}");
        assert!(!shown(cx, "row-agent-menu") && !shown(cx, "model-picker-bar"));
        cx.simulate_keystrokes("escape");
        park(cx);
    }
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
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("soon");
    cx.simulate_keystrokes("enter");
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.problem().map(str::to_owned)).as_deref(), Some("Keep sessions for takes a number."));
    click(cx, "row-keep-field");
    cx.simulate_keystrokes("cmd-a backspace");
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
    park(cx);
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
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()).first().map(String::as_str), Some("Appearance"));
    assert!(shown(cx, "found-row-theme"));
    // A computer that couldn't answer says so; the others still show what they found.
    devbox.settings_readable(false);
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("full access");
    park(cx);
    // Full Access is a choice both for new sessions under Agents and under Permissions.
    assert_eq!(view.read_with(cx, |view, _| view.found_groups()), vec!["This Mac › Agents".to_owned(), "This Mac › Permissions".to_owned()]);
    assert!(shown(cx, "search-no-answer-key_devbox"));
    devbox.settings_readable(true);
    click(cx, "search-no-answer-key_devbox-action");
    assert!(!shown(cx, "search-no-answer-key_devbox"));
    assert!(view.read_with(cx, |view, _| view.found_groups()).contains(&"devbox › Permissions".to_owned()));
    // Nothing anywhere says so.
    click(cx, "settings-search");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("zzzz");
    park(cx);
    assert!(shown(cx, "settings-nothing-found"));
    // Escape clears it: the page open again.
    cx.simulate_keystrokes("escape");
    park(cx);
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
    park(cx);
    assert!(shown(cx, "search-no-answer-key_devbox"));
    assert_eq!(asked(&devbox), 0);
    // Reached: asked, and what it finds shows.
    view.update(cx, |view, cx| view.set_computers(with(&|computer| computer.reach = "connected".into()), cx));
    park(cx);
    assert_eq!(asked(&devbox), 1);
    assert!(shown(cx, "found-key_devbox-permissions-permissions") && !shown(cx, "search-no-answer-key_devbox"));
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
    let (workspace, cx) = open(cx, stand_in.clone());
    // (A short window, so the row is down the page.)
    cx.simulate_resize(size(px(1280.), px(560.)));
    side(&workspace, cx, Side::Yours);
    click(cx, "settings-search");
    // (A row last on devbox's Permissions, below the fold.)
    cx.simulate_input("use skills");
    park(cx);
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
    park(cx);
    click(cx, "found-row-theme");
    assert_eq!(view.read_with(cx, |view, _| view.place()), "yours/appearance");
    assert!(shown(cx, "row-theme"));
    // Picking from the sidebar leaves the search too.
    click(cx, "settings-search");
    cx.simulate_input("full access");
    park(cx);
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
    let rows = ["row-program-claude-code", "row-account-agents-claude-code", "row-account-agents-claude-code@w0rk1a2b",
        "row-program-codex-cli", "row-account-agents-codex-cli", "row-program-antigravity", "row-account-agents-antigravity",
        "row-program-cursor", "row-account-agents-cursor", "row-program-opencode-agent", "row-account-engine-github-copilot",
        "row-account-engine-openrouter", "row-account-engine-gitlab", "row-account-agents-grok-cli"];
    let listed: Vec<String> = view.read_with(cx, |view, _| view.page_rows()).into_iter()
        .filter(|key| key.starts_with("row-account-") || key.starts_with("row-program-")).collect();
    assert_eq!(listed, rows);
    assert!(shown(cx, "row-program-claude-code-add-account"));
    for left_out in ["row-account-engine-anthropic", "row-account-engine-groq", "row-account-engine-openai", "row-account-engine-amazon-bedrock"] {
        assert!(!shown(cx, left_out), "{left_out}: not signed in, it's the sign-in sheet's");
    }
    let page = view.read_with(cx, |view, _| view.page_words());
    assert!(!page.contains("Add a Provider") && !page.contains("Providers"), "no sections apart: {page}");

    // Only those the box says Accounts lists (`listed`): a web search service, an MCP server's
    // sign-in and the engine's own way to Claude's plan are left out, as it says.
    for left_out in ["row-account-engine-tavily", "row-account-engine-linear", "row-account-engine-claude-agent"] {
        assert!(!shown(cx, left_out), "{left_out}");
    }
    for marked in ["row-program-claude-code", "row-program-codex-cli", "row-program-opencode-agent",
        "row-account-engine-gitlab"] {
        assert!(shown(cx, &format!("{marked}-mark")), "{marked}");
    }
    // Healthy sign-in rows lead with their own person or key glyph, not the provider's mark
    // (the ended one above is a warning, drawn as it was).
    for glyph in ["row-account-engine-github-copilot", "row-account-engine-openrouter"] {
        assert!(shown(cx, &format!("{glyph}-glyph")) && !shown(cx, &format!("{glyph}-mark")), "{glyph}");
    }
    assert!(!shown(cx, "row-account-agents-claude-code-mark") && !shown(cx, "row-account-agents-claude-code-initial"));
    // Signed in, ended, never: each says so, with the box's ways.
    assert!(shown(cx, "row-account-agents-antigravity-sign-in-again"), "an agent whose sign-in ended");
    assert!(shown(cx, "row-account-engine-gitlab-sign-in-again") && shown(cx, "row-account-engine-gitlab-menu"), "an engine plan the box says ended");
    // One that ended says so inside its own row, as the one notice (#339): its warning glyph and
    // the box's line, not amber words.
    assert!(shown(cx, "row-account-engine-gitlab-needs-you") && shown(cx, "row-account-engine-gitlab-needs-you-icon"), "the ended sign-in's notice in its row");
    assert!(!shown(cx, "row-account-agents-codex-cli-needs-you"), "none on one that's fine");
    assert!(shown(cx, "row-account-agents-cursor-sign-in"));
    assert!(shown(cx, "row-account-agents-grok-cli-install"));
    assert!(shown(cx, "row-program-opencode-agent-add-provider"));
    // What each offers is the box's `actions`, no more: the agent's own sign-in has no Remove
    // Account (only one you added does), and one signed in from where nothing's kept, no Disconnect.
    click(cx, "row-account-agents-claude-code-menu");
    assert!(shown(cx, "menu-item-Sign In Again…") && !shown(cx, "menu-item-Remove Account…"));
    cx.simulate_keystrokes("escape");
    click(cx, "row-account-engine-github-copilot-menu");
    // An active plan offers both refreshing the current sign-in and disconnecting it.
    assert!(shown(cx, "menu-item-Disconnect…") && shown(cx, "menu-item-Sign In Again…"));
    cx.simulate_keystrokes("escape");
    // The coding agents not running: the box's words, and OpenCode's accounts still.
    stand_in.agents_running(false);
    section(&workspace, cx, "Usage");
    section(&workspace, cx, "Accounts");
    assert!(shown(cx, "row-coding-agents-unavailable"));
    assert!(shown(cx, "row-account-engine-github-copilot"));
}

/// No agent has a row or a sheet of its own: OpenCode's row is built as Codex's (its mark, its line,
/// its version beside it, the box's buttons, which open the one sign-in sheet), and its accounts, the
/// providers it's signed in to, are rows under it offering what any signed-in account does, as
/// Claude Code's added account under Claude Code's.
#[gpui::test]
fn opencodes_row_has_the_same_structure_as_codexs(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    for (row, name, version) in [("row-program-codex-cli", "Codex", "0.98.0"), ("row-program-opencode-agent", "OpenCode", "2.4.4")] {
        assert!(shown(cx, &format!("{row}-mark")), "{row}");
        assert_eq!(view.read_with(cx, |view, _| view.row_title(row)).as_deref(), Some(name));
        // (Its version in its own slot beside the row, as its box gives it.)
        assert!(view.read_with(cx, |view, _| view.row_detail(row)).is_some_and(|detail| !detail.contains(version)), "{row}");
        assert_eq!(view.read_with(cx, |view, _| view.row_aside(row)).as_deref(), Some(version));
        assert!(shown(cx, &format!("{row}-aside")), "{row}");
    }
    // Its accounts: each a row with a menu of the box's actions, as an added account's.
    for account in ["row-account-agents-claude-code@w0rk1a2b", "row-account-engine-github-copilot", "row-account-engine-openrouter"] {
        assert!(shown(cx, &format!("{account}-menu")), "{account}");
    }
    // One sheet for both: the box's title, nothing else of OpenCode's.
    click(cx, "row-account-agents-codex-cli-menu");
    click(cx, "menu-item-Sign In Again…");
    assert!(shown(cx, "sign-in"));
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Sign In to Codex".into()));
    cx.simulate_keystrokes("escape");
    park(cx);
    click(cx, "row-program-opencode-agent-add-provider");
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
    click(cx, "row-program-opencode-agent-add-provider");
    assert_eq!(step(&view, cx), Some(Step::Choose));
    assert!(shown(cx, "sign-in-search") && shown(cx, "sign-in-choice-0"));
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().unwrap());
    let found = |cx: &mut VisualTestContext| sheet.read_with(cx, |sheet, cx| sheet.found(cx).into_iter().map(|choice| choice.name).collect::<Vec<_>>());
    assert!(found(cx).len() > CHOICES_SHOWN, "more than are shown at once");
    assert!(shown(cx, &format!("sign-in-choice-{}", CHOICES_SHOWN - 1)) && !shown(cx, &format!("sign-in-choice-{}", CHOICES_SHOWN)));
    // Typed: what it finds, by name; Return takes the first.
    cx.simulate_input("deep");
    park(cx);
    assert_eq!(found(cx), ["DeepSeek"]);
    assert!(shown(cx, "sign-in-choice-0-mark"));
    cx.simulate_keystrokes("enter");
    park(cx);
    assert!(matches!(step(&view, cx), Some(Step::Key(_))), "its only way is a key");
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.title()), "Add Key · DeepSeek");
    // Back: choosing again, as it was.
    click(cx, "sign-in-back");
    assert_eq!(step(&view, cx), Some(Step::Choose));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.title()), "Sign In to OpenCode");
    // One with several ways: its ways, then Back to them, then to choosing.
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("anthropic");
    park(cx);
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
    park(cx);
    click(cx, "sign-in-choice-0");
    tick(cx);
    assert!(matches!(step(&view, cx), Some(Step::Failed(_))));
    click(cx, "sign-in-back");
    assert!(shown(cx, "sign-in-search"));
}

/// A healthy sign-in row leads with a person or key glyph, says who in its name, and shows a
/// known plan (or that it is a key) as a quiet chip. An unknown plan says nothing; unchecked and
/// ended rows keep their warning look.
#[gpui::test]
fn account_rows_name_the_sign_in_and_chip_its_plan_or_key(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    // A known plan: the login is the row's name, the plan is a quiet chip (the added account
    // keeps its label in the name).
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-account-agents-claude-code")).as_deref(), Some("sam@example.com"));
    assert!(shown(cx, "row-account-agents-claude-code-glyph") && shown(cx, "row-account-agents-claude-code-chip"));
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-account-agents-claude-code@w0rk1a2b")).as_deref(), Some("sam@studio.example · Work"));
    assert!(shown(cx, "row-account-agents-claude-code@w0rk1a2b-glyph") && shown(cx, "row-account-agents-claude-code@w0rk1a2b-chip"));
    // An unknown plan: the login alone, a person glyph, no chip and no "Plan not checked".
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-account-agents-codex-cli")).as_deref(), Some("sam@example.com"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-account-agents-codex-cli")).as_deref(), Some(""));
    assert!(shown(cx, "row-account-agents-codex-cli-glyph") && !shown(cx, "row-account-agents-codex-cli-chip"));
    // An API-key provider: a key glyph and its chip; the key's own label stays a quiet line.
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-account-engine-openrouter")).as_deref(), Some("OpenRouter"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-account-engine-openrouter")).as_deref(), Some("Team key"));
    assert!(shown(cx, "row-account-engine-openrouter-glyph") && shown(cx, "row-account-engine-openrouter-chip"));
    // The warning state is as it was: its notice, and no account glyph or chip.
    assert!(shown(cx, "row-account-engine-gitlab-needs-you"));
    assert!(!shown(cx, "row-account-engine-gitlab-glyph") && !shown(cx, "row-account-engine-gitlab-chip"));
    let page = view.read_with(cx, |view, _| view.page_words());
    assert!(!page.contains("Plan not checked"), "{page}");
}

/// The coding agents not running on a computer (PROTOCOL.md, "The coding agents' state"): Accounts
/// says the box's sentence in its words in place of their accounts, with no words of the app's in
/// front of it, OpenCode's accounts still listed; Usage says it in place of its notices, rather
/// than an error of its own. Read again, it's as the box says it then, and once they run their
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
    assert!(shown(cx, "row-account-engine-github-copilot") && !shown(cx, "row-account-agents-claude-code"));
    assert!(!shown(cx, "row-notices-unavailable"));
    assert!(!page.contains("couldn’t be read") && !shown(cx, "row-underTenPercent"), "{page}");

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
    assert!(!shown(cx, "row-coding-agents-unavailable") && shown(cx, "row-account-agents-claude-code") && !shown(cx, "row-underTenPercent"));
}

#[gpui::test]
fn signing_in_in_the_browser_follows_the_box_until_it_goes_through(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "row-account-engine-gitlab-sign-in-again");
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
    assert!(!shown(cx, "row-account-engine-gitlab-sign-in-again"));
    assert!(!shown(cx, "row-account-engine-gitlab-needs-you"));
    click(cx, "row-account-engine-gitlab-menu");
    assert!(shown(cx, "menu-item-Disconnect…"));
}

#[gpui::test]
fn a_device_code_is_shown_and_copied_after_disconnecting(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Accounts");
    // Disconnect is asked first, then goes to the box's route.
    click(cx, "row-account-engine-github-copilot-menu");
    click(cx, "menu-item-Disconnect…");
    assert!(shown(cx, "settings-confirm"));
    assert!(acted(&stand_in, "account-engine-github-copilot", "disconnect").is_empty());
    click(cx, "confirm-go");
    assert_eq!(acted(&stand_in, "account-engine-github-copilot", "disconnect").len(), 1);
    // Signed out, it's no row: signed in to again from OpenCode's, with its device code, as the
    // box says it apart when it starts the sign-in (the engine leaves it in its page's address,
    // which this never reads).
    assert!(!shown(cx, "row-account-engine-github-copilot"));
    let view = settings(&workspace, cx);
    choose_opencode_provider(cx, "copilot");
    click(cx, "sign-in-continue");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    assert!(matches!(step(&view, cx), Some(Step::Waiting { attempt, .. }) if attempt.user_code.as_deref() == Some("WDJB-MJHT")));
    assert!(shown(cx, "sign-in-user-code"));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("WDJB-MJHT"), "copied for the page");
    // OpenCode's status says only that it's pending: the code and the page stay through each check.
    for _ in 0..3 {
        tick(cx);
        assert!(matches!(step(&view, cx), Some(Step::Waiting { attempt, status: Some(status) }) if status.user_code.is_none() && status.url.is_none() && attempt.user_code.as_deref() == Some("WDJB-MJHT") && !attempt.url.is_empty()));
        assert!(shown(cx, "sign-in-user-code") && shown(cx, "sign-in-open") && shown(cx, "sign-in-waiting"));
    }
    // Expired, then Try Again: a new sign-in, waiting with its code.
    stand_in.end_sign_ins(Ending::Expired, None);
    tick(cx);
    assert!(matches!(step(&view, cx), Some(Step::Failed(_))) && !shown(cx, "sign-in-user-code"));
    click(cx, "sign-in-again");
    click(cx, "sign-in-continue");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 2);
    tick(cx);
    assert!(matches!(step(&view, cx), Some(Step::Waiting { attempt, .. }) if attempt.user_code.as_deref() == Some("WDJB-MJHT")) && shown(cx, "sign-in-user-code"));
    // Cancel gives it up on the box too.
    click(cx, "sign-in-close");
    assert!(!shown(cx, "sign-in"));
    assert_eq!(bodies(&stand_in, "POST", "kuvo/sign-in/action").last().map(|body| body["action"].clone()), Some(json!("cancel")));
}

/// One sign-in for every agent (#968): where the box says it ends on a code to paste back
/// (Claude Code's), the field is there at once, focused, with Continue, and nothing to open first;
/// where it comes back by itself (Codex), there's no field, only a quiet wait; either way one
/// thing to do if the page didn't open, and Cancel.
#[gpui::test]
fn a_code_sign_in_shows_a_focused_field_at_once_and_one_without_shows_none(cx: &mut TestAppContext) {
    use gpui::Focusable as _;
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "row-account-agents-claude-code-menu");
    click(cx, "menu-item-Sign In Again…");
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code"), "the field and Continue, at once");
    let sheet = view.read_with(cx, |view, _| view.sign_in().cloned().expect("the sign-in"));
    assert!(cx.update(|window, cx| sheet.read(cx).code_field().focus_handle(cx).is_focused(window)), "focused, to paste straight in");
    assert!(!shown(cx, "sign-in-waiting"));
    assert!(shown(cx, "sign-in-open") && shown(cx, "sign-in-close"));
    // Typed straight in, as it was focused: it goes to the box.
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    park(cx);
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    click(cx, "sign-in-done");

    click(cx, "row-account-agents-codex-cli-menu");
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
    click(cx, "row-account-agents-codex-cli-menu");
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
    park(cx);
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
    click(cx, "row-account-agents-antigravity-sign-in-again");
    let Some(Step::Waiting { attempt, .. }) = step(&view, cx) else { panic!("the sign-in should be waiting") };
    assert_eq!(attempt.mode, "code");
    assert_eq!(attempt.browser_return, None, "its page doesn't come back to this computer");
    assert!(shown(cx, "sign-in-code") && shown(cx, "sign-in-send-code"));
    assert!(!shown(cx, "sign-in-reason") && !shown(cx, "sign-in-paste-instead") && !shown(cx, "sign-in-waiting"));
    cx.simulate_input("stand-in-code");
    cx.simulate_keystrokes("enter");
    park(cx);
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
    click(cx, "sign-in-done");

    click(cx, "row-account-agents-claude-code-menu");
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
    click(cx, "row-account-agents-claude-code-menu");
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
    park(cx);
    tick(cx);
    assert_eq!(step(&view, cx), Some(Step::Done));
}

#[gpui::test]
fn escape_closes_the_sign_in_and_the_confirm(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    section(&workspace, cx, "Accounts");
    click(cx, "row-program-opencode-agent-add-provider");
    assert!(shown(cx, "sign-in"));
    // The sidebar waits under the dimming, which covers the whole window: a section clicked there
    // isn't opened. (The press dismisses the sheet, as Escape does, and goes no further: #5475.)
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(bounds(cx, "settings-sheet").map(|dim| (dim.origin, dim.size)), Some((gpui::Point::default(), window)));
    click(cx, "setting-appearance");
    assert!(!shown(cx, "sign-in") && !shown(cx, "row-theme"));
    click(cx, "row-program-opencode-agent-add-provider");
    assert!(shown(cx, "sign-in"));
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(!shown(cx, "sign-in"));
    click(cx, "row-account-engine-github-copilot-menu");
    click(cx, "menu-item-Disconnect…");
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(!shown(cx, "settings-confirm"));
}

#[gpui::test]
fn a_sign_in_the_engine_forgot_is_given_up_after_a_while(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    click(cx, "row-account-engine-gitlab-sign-in-again");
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
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-account-engine-anthropic")).as_deref(), Some("The box’s line"));
    assert!(shown(cx, "row-account-engine-anthropic-sign-in-once-more"));
    click(cx, "row-account-engine-anthropic-menu");
    click(cx, "menu-item-Forget This Plan…");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Forget it?".into(), "The box’s own words.".into(), "Forget".into())));
    assert!(acted(&stand_in, "account-engine-anthropic", "disconnect").is_empty(), "nothing sent until it's confirmed");
    cx.simulate_keystrokes("escape");

    click(cx, "row-account-engine-anthropic-sign-in-once-more");
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Continue with Anthropic".into()));
    cx.simulate_keystrokes("escape");

    // Signed in with several: a menu, the one that asks first marked by this app, not in its label.
    stand_in.set_account_said("anthropic", json!({ "state": "signedIn", "line": "Signed in", "actions": [{ "id": "signInAgain", "label": "Sign In Again", "sheetTitle": "Sign In to Anthropic" }, asks] }));
    again(&workspace, cx);
    click(cx, "row-account-engine-anthropic-menu");
    assert!(shown(cx, "menu-item-Sign In Again…") && shown(cx, "menu-item-Forget This Plan…"));
    cx.simulate_keystrokes("escape");

    stand_in.set_account_said("github-copilot", json!({ "actions": [
        { "id": "addAnother", "label": "Add Another Account", "sheetTitle": "Add a Copilot Account" }
    ] }));
    again(&workspace, cx);
    click(cx, "row-account-engine-github-copilot-menu");
    assert!(!shown(cx, "menu-item-Disconnect…"));
    click(cx, "menu-item-Add Another Account…");
    assert_eq!(view.read_with(cx, |view, cx| view.sign_in().map(|sheet| sheet.read(cx).title())), Some("Add a Copilot Account".into()));
    click(cx, "sign-in-continue");
    let started = stand_in.seen_at("POST", "kuvo/sign-in/start");
    assert_eq!(started.last().map(|seen| seen.path.as_str()), Some("kuvo/sign-in/start?integration=github-copilot"));
    cx.simulate_keystrokes("escape");

    // A sign-in whose page comes back to the box's computer: only where this app runs there.
    stand_in.set_account_said("cursor", json!({ "actions": [{ "id": "signIn", "label": "Sign In", "sheetTitle": "Sign In to Cursor", "here": true }] }));
    again(&workspace, cx);
    assert!(shown(cx, "row-account-agents-cursor-sign-in"));
    stand_in.set_elsewhere(true);
    again(&workspace, cx);
    assert!(shown(cx, "row-account-agents-cursor") && !shown(cx, "row-account-agents-cursor-sign-in"));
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
    click(cx, "row-account-engine-github-copilot-menu");
    assert!(shown(cx, "menu-item-A Newer Thing") && shown(cx, "menu-item-Add Another Account…"));
}

#[gpui::test]
fn an_added_account_can_be_renamed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Accounts");
    let row = "account-agents-claude-code@w0rk1a2b";
    // Rename…: the box's form, its name as it is; Escape sends nothing.
    click(cx, "row-account-agents-claude-code@w0rk1a2b-menu");
    click(cx, "menu-item-Rename…");
    assert!(shown(cx, "settings-form") && shown(cx, "settings-form-label-field"));
    cx.simulate_keystrokes("escape");
    park(cx);
    assert!(acted(&stand_in, row, "rename").is_empty());
    assert!(!shown(cx, "settings-form"));
    click(cx, "row-account-agents-claude-code@w0rk1a2b-menu");
    click(cx, "menu-item-Rename…");
    click(cx, "settings-form-label-field");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("Studio");
    park(cx);
    click(cx, "settings-form-submit");
    assert_eq!(acted(&stand_in, row, "rename").iter().map(|sent| sent["values"]["label"].clone()).collect::<Vec<_>>(), [json!("Studio")]);
    assert!(!shown(cx, "settings-form"));
    assert!(view.read_with(cx, |view, _| view.row_title("row-account-agents-claude-code@w0rk1a2b")).is_some_and(|name| name.ends_with("Studio")));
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

    fn open_accounts(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Host>, &mut VisualTestContext) {
        // (A computer's tab is read whole on a thread of its own: `park` waits for it.)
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
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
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
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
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

    fn outdated_agent(stand_in: &StandIn) {
        stand_in.set_agent_metadata("claude-code", json!({ "latestVersion": "2.4.2", "outdated": true, "updates": true }));
    }

    fn program_update(stand_in: &StandIn, state: serde_json::Value) {
        stand_in.set_agent_metadata("claude-code", json!({ "programUpdate": state }));
    }

    fn advance(cx: &mut VisualTestContext, seconds: u64) {
        cx.executor().advance_clock(std::time::Duration::from_secs(seconds));
        park(cx);
    }

    /// While the box says the coding agents restart, Accounts is read again when the box says (its
    /// tab's `retryAfter`), by itself, and lists them once they're back: the box's line never stays
    /// after they are.
    #[gpui::test]
    fn accounts_read_again_while_the_agents_restart_and_list_them_once_back(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.agents_restarting();
        let (_host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        assert!(shown(cx, "row-coding-agents-unavailable") && !shown(cx, "row-account-agents-claude-code"));
        // Back: read again a moment on, by itself.
        stand_in.agents_running(true);
        advance(cx, 2);
        assert!(shown(cx, "row-account-agents-claude-code") && !shown(cx, "row-coding-agents-unavailable"));
    }

    #[gpui::test]
    fn try_again_on_a_provider_refusal_reads_accounts_immediately(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let refusal = "OpenCode didn't start: try again.";
        stand_in.providers_failed(refusal);
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(view.read_with(cx, |view, _| view.page_words()).contains(refusal));
        assert!(!shown(cx, "row-program-opencode-agent-add-provider"));
        let retry = "row-program-opencode-agent-needs-you-action";
        assert!(shown(cx, retry), "the refusal needs Try Again beside it");
        stand_in.providers_reading(false);
        click(cx, retry);
        assert!(shown(cx, "row-account-engine-openrouter"));
        assert!(!shown(cx, retry));
    }

    #[gpui::test]
    fn try_again_on_a_settings_note_reads_the_same_tab(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (section, mut page) = kuvo::stand_in::settings::described_pages(Storage::Usual).into_iter()
            .find(|(section, _)| section["id"] == "storage").unwrap();
        page["notes"] = json!([{"tone":"warning","words":"Couldn’t check storage. Try again."}]);
        stand_in.add_settings_section(section, page);
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        host.update(cx, |host, cx| host.settings.update(cx, |view, cx| view.set_place("Storage", cx)));
        park(cx);
        assert!(shown(cx, "note-storage-0"));
        assert!(shown(cx, "note-storage-0-action"), "the note needs Try Again beside it");
        describe_storage(&stand_in, 2);
        click(cx, "note-storage-0-action");
        assert!(!shown(cx, "note-storage-0"));
        assert!(shown(cx, "row-older-copies"));
    }

    /// While the box says it's still reading its providers, Accounts says the box's sentence, is
    /// read again when the box says, and lists them once they come.
    #[gpui::test]
    fn accounts_are_read_again_while_the_providers_are_read_and_list_them_once_read(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.providers_reading(true);
        let (_host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        assert!(shown(cx, "row-program-opencode-agent-needs-you"));
        assert!(!shown(cx, "row-program-opencode-agent-add-provider"));
        assert!(!shown(cx, "row-account-engine-openrouter"));
        let reads = stand_in.seen_at("GET", "kuvo/settings/tabs/accounts").len();
        advance(cx, 1);
        assert_eq!(stand_in.seen_at("GET", "kuvo/settings/tabs/accounts").len(), reads, "not before the box says");
        // Read: the list comes on the next ask.
        stand_in.providers_reading(false);
        advance(cx, 1);
        assert_eq!(stand_in.seen_at("GET", "kuvo/settings/tabs/accounts").len(), reads + 1, "asked again as the box said");
        assert!(shown(cx, "row-account-engine-openrouter") && !shown(cx, "row-program-opencode-agent-needs-you"));
    }

    /// Update, from an agent's row: sent once (its row is busy at once, nothing to press again),
    /// the box's Updating… while it says so, then the new version beside the row once it reports it.
    #[gpui::test]
    fn an_agent_update_shows_progress_until_the_new_version_is_reported(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(shown(cx, "row-account-agents-claude-code-menu"));
        click(cx, "row-program-claude-code-update-to-2.4.2");
        assert_eq!(acted(&stand_in, "program-claude-code", "update").len(), 1);
        assert!(shown(cx, "row-program-claude-code-busy-label"));
        assert!(!shown(cx, "row-program-claude-code-update-to-2.4.2"), "nothing to press again");

        stand_in.set_agent_metadata("claude-code", json!({
            "outdated": false, "programUpdate": { "state": "updated", "version": "2.4.2", "at": 2 }
        }));
        advance(cx, 2);
        assert!(!shown(cx, "row-program-claude-code-busy-label"));
        assert_eq!(view.read_with(cx, |view, _| view.row_aside("row-program-claude-code")).as_deref(), Some("2.4.2"));
    }

    /// Every agent checked from the heading: each card says how it went beside its version, and
    /// more than one update is offered together. The cards stay where they are.
    #[gpui::test]
    fn a_check_for_updates_says_how_each_agent_stands_without_moving_the_cards(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (_host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let place = bounds(cx, "row-program-codex-cli");
        assert!(!shown(cx, "row-program-claude-code-standing"), "nothing's claimed before a check");
        click(cx, "row-agents-updates-check-for-updates");
        assert_eq!(acted(&stand_in, "agents-updates", "checkUpdates").len(), 1);
        assert!(shown(cx, "row-program-claude-code-busy-label"));
        assert_eq!(bounds(cx, "row-program-codex-cli"), place);

        let said = |id: &str, more: serde_json::Value| stand_in.set_agent_metadata(id, more);
        said("claude-code", json!({ "latestVersion": "2.4.1", "updateCheck": { "state": "checked", "at": 2 } }));
        said("codex-cli", json!({ "updateCheck": { "state": "failed", "at": 2 } }));
        said("opencode-agent", json!({ "updateCheck": { "state": "checked", "at": 2 } }));
        advance(cx, 2);
        assert!(shown(cx, "row-program-claude-code-standing") && shown(cx, "row-program-opencode-agent-standing"));
        assert!(shown(cx, "row-program-codex-cli-notice") && !shown(cx, "row-program-codex-cli-standing"));
        click(cx, "row-program-codex-cli-try-again");
        assert_eq!(acted(&stand_in, "program-codex-cli", "checkUpdates").len(), 1);

        for id in ["claude-code", "codex-cli"] {
            said(id, json!({ "latestVersion": "9.0.0", "outdated": true, "updates": true, "updateAll": true, "updateCheck": { "state": "checked", "at": 3 } }));
        }
        advance(cx, 2);
        assert!(shown(cx, "row-agents-updates-words") && !shown(cx, "row-agents-updates-check-for-updates"));
        click(cx, "row-agents-updates-update-all");
        assert_eq!(acted(&stand_in, "agents-updates", "updateAll").len(), 1);
        assert!(shown(cx, "row-program-claude-code-busy-label") && shown(cx, "row-program-codex-cli-busy-label"));
    }

    /// Early versions are turned on in the agent's menu, for the computer whose page it is; on one,
    /// its card says so and the same menu goes back.
    #[gpui::test]
    fn early_versions_are_turned_on_and_left_in_an_agents_menu(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.set_agent_metadata("codex-cli", json!({ "earlyVersions": false }));
        let (_host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        assert!(!shown(cx, "row-program-codex-cli-chip"));
        click(cx, "row-program-codex-cli-menu");
        click(cx, "menu-item-Early Versions");
        assert_eq!(acted(&stand_in, "program-codex-cli", "earlyOn").len(), 1);

        stand_in.set_agent_metadata("codex-cli", json!({ "early": true, "goBack": "1.2.2" }));
        advance(cx, 2);
        assert!(shown(cx, "row-program-codex-cli-chip"));
        click(cx, "row-program-codex-cli-menu");
        assert!(shown(cx, "menu-item-Early Versions-check"));
        click(cx, "menu-item-Go Back to 1.2.2");
        assert_eq!(acted(&stand_in, "program-codex-cli", "goBack").len(), 1);
        assert!(shown(cx, "row-program-codex-cli-busy-label"));
    }

    /// An update started elsewhere shows on Accounts as the box reads it again, by itself; Accounts
    /// left, it's asked for no more.
    #[gpui::test]
    fn an_update_started_elsewhere_shows_as_accounts_are_read_again_and_not_once_left(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(shown(cx, "row-program-claude-code-update-to-2.4.2"));
        program_update(&stand_in, json!({ "state": "updating", "at": 1 }));
        advance(cx, 2);
        assert!(shown(cx, "row-program-claude-code-busy-label"));
        assert!(!shown(cx, "row-program-claude-code-update-to-2.4.2"));

        let route = "kuvo/settings/tabs/accounts";
        let reads = stand_in.seen_at("GET", route).len();
        view.update(cx, |view, cx| view.set_place("Clock", cx));
        advance(cx, 30);
        assert_eq!(stand_in.seen_at("GET", route).len(), reads);
    }

    #[gpui::test]
    fn failed_update_details_open_only_from_the_program_head(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        program_update(&stand_in, json!({"state":"failed","at":2,"message":"diagnostic-fixture"}));
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in)));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(!view.read_with(cx, |view, _| view.page_words()).contains("diagnostic-fixture"));
        assert!(!shown(cx, "row-account-agents-claude-code-details"));
        assert!(shown(cx, "row-program-claude-code-details"));
        click(cx, "row-program-claude-code-details");
        assert!(shown(cx, "update-details-copy"));
        click(cx, "update-details-close");
        assert!(!shown(cx, "update-details-copy"));
    }

    /// An update that failed says so in its row, naming the agent and the box's reason for it
    /// (`programUpdate.reason`), never what the program printed; its installed version kept beside it.
    #[gpui::test]
    fn a_failed_agent_update_names_the_agent_and_keeps_its_installed_version(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        program_update(&stand_in, json!({ "state": "failed", "at": 2,
            "message": "Claude Code is still 2.4.1 after “claude update”.\n\nEACCES /Users/someone/.claude\nANTHROPIC_API_KEY=sk-fixture",
            "reason": "Claude Code is still 2.4.1 after “claude update”." }));
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in)));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        assert!(!shown(cx, "row-program-claude-code-busy-label"));
        assert!(shown(cx, "row-program-claude-code-notice"));
        let words = view.read_with(cx, |view, _| view.page_words());
        assert!(shown(cx, "row-program-claude-code-try-again"));
        assert!(!words.contains("EACCES") && !words.contains("someone") && !words.contains("sk-fixture"), "{words}");
        assert_eq!(view.read_with(cx, |view, _| view.row_aside("row-program-claude-code")).as_deref(), Some("2.4.1"));
    }

    /// A failure the box gives no reason for (a box from before it did) says only that it failed:
    /// the program's diagnostic is never the reason. A retry that updates it takes the notice away.
    #[gpui::test]
    fn a_failed_update_without_a_reason_is_plain_and_a_retry_clears_it(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        outdated_agent(&stand_in);
        program_update(&stand_in, json!({ "state": "failed", "message": "spawn npm ENOENT", "at": 2 }));
        let (host, cx) = open_accounts(cx, BoxClient::new(RequestBox(stand_in.clone())));
        let view = host.read_with(cx, |host, _| host.settings.clone());
        let words = view.read_with(cx, |view, _| view.page_words());
        assert!(words.contains("Couldn’t update Claude Code\n") && !words.contains("ENOENT"), "{words}");

        click(cx, "row-program-claude-code-try-again");
        assert_eq!(acted(&stand_in, "program-claude-code", "update").len(), 1);
        stand_in.set_agent_metadata("claude-code", json!({
            "outdated": false, "programUpdate": { "state": "updated", "version": "2.4.2", "at": 3 }
        }));
        advance(cx, 2);
        assert!(!shown(cx, "row-program-claude-code-notice"));
        assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Couldn’t update"));
        assert_eq!(view.read_with(cx, |view, _| view.row_aside("row-program-claude-code")).as_deref(), Some("2.4.2"));
    }

    /// Install in the app's own way, its answers coming in later: installed, the sign-in opens,
    /// from what the box says of the account after the install (before it, only Install was offered).
    #[gpui::test]
    fn an_agent_installed_goes_on_to_signing_in_once_its_box_offers_it(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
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
        park(cx);
        click(cx, "row-account-agents-grok-cli-install");
        park(cx);
        assert_eq!(acted(&stand_in, "account-agents-grok-cli", "install").len(), 1);
        assert!(shown(cx, "sign-in"), "on to signing in");
        assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1, "its sign-in started");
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
    cx.simulate_keystrokes("cmd-a backspace");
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
    park(cx);
    assert!(!shown(cx,"row-alpha") && shown(cx,"row-beta"));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("archived");
    park(cx);
    assert!(shown(cx,"row-alpha") && shown(cx,"row-beta"));
    cx.simulate_keystrokes("cmd-a backspace");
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
    cx.simulate_keystrokes("cmd-a backspace");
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
    cx.simulate_keystrokes("cmd-a backspace");
    assert!(!problem(cx), "gone as the name changes");
    cx.simulate_input("api");
    click(cx,"settings-new-folder-make");
    assert!(problem(cx));
    cx.simulate_keystrokes("cmd-a backspace");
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
    stand_in.add_settings_section(json!({"id":"git","title":"Git","group":"Projects","icon":"branch"}),json!({
        "id":"git","title":"Git","groups":[{"id":"instructions","rows":[{"id":"instructions","title":"Instructions","kind":"text","can":true,"value":"","lines":{"min":3,"max":8}}]}]
    }));
    let (workspace,cx)=open(cx,stand_in.clone());
    section(&workspace,cx,"git");
    click(cx,"row-instructions-field");
    cx.simulate_input("  First");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Second  ");
    click(cx, "markdown-preview");
    assert!(shown(cx, "markdown-rendered"));
    click(cx, "markdown-write");
    assert!(bodies(&stand_in,"PATCH","kuvo/settings/git").is_empty());
    // Saved as it's left: a press anywhere else on the page.
    click(cx,"settings-title");
    park(cx);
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

#[gpui::test]
fn overview_permission_notices_follow_confirmed_access(cx: &mut TestAppContext) {
    use kuvo::stand_in::permissions::Permissions;
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_permissions(|permissions| *permissions = Permissions {
        known: false, full_disk_access: true, later: vec!["screenRecording".into()], ..Permissions::nothing_allowed()
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Computer");
    let screen = "overview-allows-screenRecording";
    let accessibility = "overview-allows-accessibility";
    assert!(shown(cx, "row-allows-screenRecording"));
    assert!(!shown(cx, screen) && !shown(cx, accessibility) && !shown(cx, "overview-permissions"));

    stand_in.set_permissions(|permissions| permissions.known = true);
    click(cx, "settings-tab-overview");
    assert!(shown(cx, screen) && shown(cx, accessibility));
    assert!(!shown(cx, "overview-allows-fullDiskAccess"));
    assert!(bounds(cx, "overview-permissions").unwrap().bottom() <= bounds(cx, screen).unwrap().top());
    assert_eq!(bounds(cx, screen).unwrap().bottom(), bounds(cx, accessibility).unwrap().top());
    assert!(bounds(cx, accessibility).unwrap().bottom() < bounds(cx, "running-summary").unwrap().top());
    assert_eq!(bounds(cx, "overview-allows-screenRecording-action").unwrap().size.height, kuvo_ui::ButtonSize::Row.height());
    click(cx, "overview-allows-screenRecording-action");
    assert!(cx.opened_url().is_some_and(|url| url.ends_with("?Privacy_ScreenCapture")));

    cx.deactivate_window();
    stand_in.set_permissions(|permissions| permissions.screen_recording = true);
    cx.update(|window, _| window.activate_window());
    park(cx);
    assert!(!shown(cx, screen) && shown(cx, accessibility));
    stand_in.set_permissions(|permissions| permissions.accessibility = true);
    click(cx, "settings-tab-overview");
    assert!(!shown(cx, screen) && !shown(cx, accessibility) && !shown(cx, "overview-permissions"));
}

#[gpui::test]
fn overview_permission_notices_use_only_the_selected_computers_fresh_answer(cx: &mut TestAppContext) {
    use kuvo::stand_in::permissions::Permissions;
    let stand_in = StandIn::at(Replies::Never, NOW);
    let peer = stand_in.peer_box("key_devbox").unwrap();
    peer.set_permissions(|permissions| *permissions = Permissions {
        screen_recording: true, accessibility: true, ..Permissions::nothing_allowed()
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    section(&workspace, cx, "Computer");
    let files = "overview-allows-fullDiskAccess";
    assert!(!shown(cx, files));
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, files));
    click(cx, "overview-allows-fullDiskAccess-action");
    assert_eq!(peer.computer().opened_panes, ["fullDiskAccess"]);
    assert_eq!(cx.opened_url(), None);

    peer.hold_settings_tabs(true);
    let tab = bounds(cx, "settings-tab-overview").unwrap();
    cx.simulate_click(tab.center(), Modifiers::default());
    cx.run_until_parked();
    let cached_notice = shown(cx, files);
    peer.hold_settings_tabs(false);
    park(cx);
    assert!(!cached_notice && shown(cx, files));
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.page_scrolled_to()), 0);
    peer.set_down(true);
    click(cx, "settings-tab-overview");
    assert!(shown(cx, "settings-stale") && !shown(cx, files));
}

#[gpui::test]
fn this_mac_says_how_kuvo_stands_here_and_what_macos_allows_its_helper(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { accessibility: true, later: vec!["screenRecording".into()], ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Overview"));
    assert!(shown(cx, "row-state") && shown(cx, "row-version") && shown(cx, "row-devices-switch"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-state")).as_deref(), Some("Kuvo Helper keeps it running, and starts it at login."));
    // What needs you is there to look up, with its way to it, though "Not Now" put the heads-up
    // off: a permission that isn't allowed.
    assert!(!shown(cx, "permission-heads-up"));
    assert!(shown(cx, "row-allows-screenRecording-open-system-settings"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-screenRecording")).as_deref(), Some("Not allowed. Agents can’t look at the screen."));
    // Accessibility is allowed. Files explains what may be blocked and opens its pane.
    assert!(shown(cx, "row-allows-accessibility") && !shown(cx, "row-allows-accessibility-open-system-settings") && shown(cx, "row-allows-fullDiskAccess-open-system-settings"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-fullDiskAccess")).as_deref(), Some("Not allowed. Agents may be blocked from opening protected files."));
}

#[gpui::test]
fn let_my_devices_connect_is_read_only_and_restart_says_what_stops(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_computer(|computer| computer.working = true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    // The switch shows the saved setting. Even locally, Settings cannot change it.
    assert!(stand_in.computer().devices);
    assert_eq!(view.read_with(cx, |view, _| view.row_why("row-devices")), Some("You can’t change this setting here.".into()));
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-devices")), Some(false));
    click(cx, "row-devices-switch");
    assert!(view.read_with(cx, |view, _| view.confirm_words()).is_none());
    assert!(bodies(&stand_in, "PATCH", "kuvo/settings/computer").is_empty());
    assert!(stand_in.computer().devices);

    // Restart says agents are at work before it stops them.
    click(cx, "row-state-restart");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Restart Kuvo on this Mac?".into(), "Agents are at work on this Mac now: what they’re doing stops. Kuvo is back in a moment.".into(), "Restart".into())));
    assert_eq!(stand_in.computer().restarted, 0);
    click(cx, "confirm-go");
    assert_eq!(stand_in.computer().restarted, 1);
}

#[gpui::test]
fn the_main_computers_version_offers_update_now_and_says_while_its_updating(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    // The main computer's: it updates with your setup, and Update Now takes it now.
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-version")).as_deref(), Some("This computer updates with your setup."));
    click(cx, "row-version-update-now");
    assert_eq!(stand_in.computer().asked_to_update, 1);
    // Updating: what it's doing, the row busy meanwhile.
    stand_in.set_computer(|computer| computer.updating = true);
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "Computer");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-version")).as_deref(), Some("Getting the release ready."));
    assert!(shown(cx, "row-version-busy-label") && !shown(cx, "row-version-update-now"), "Updating…");
}

/// From another computer's app, This Mac's page reads the same under that Mac's name, and Open
/// System Settings is asked of that Mac, which opens the pane on its own screen: nothing opens
/// here, and the row says what's left to do there (#5772).
#[gpui::test]
fn another_macs_open_system_settings_opens_on_that_macs_own_screen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.set_computer_name("mini-local");
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions::nothing_allowed());
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "Computer");
    assert_ne!(title(&workspace, cx).as_deref(), Some("This Mac"));
    for row in ["row-allows-screenRecording", "row-allows-accessibility", "row-allows-fullDiskAccess"] {
        assert!(shown(cx, &format!("{row}-open-system-settings")));
        assert_eq!(view.read_with(cx, |view, _| view.row_why(row)), None, "{row} isn't a dead end");
    }
    click(cx, "row-allows-fullDiskAccess-open-system-settings");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/computer/allows-fullDiskAccess/open-fullDiskAccess").len(), 1);
    assert_eq!(cx.opened_url(), None, "nothing opens on this computer");
    assert_eq!(stand_in.computer().opened_panes, ["fullDiskAccess"]);
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-fullDiskAccess")).as_deref(), Some("System Settings opened on mini-local, at Privacy & Security › Full Disk Access. Turn on Kuvo Helper there, on its screen or through Screen Sharing."));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-screenRecording")).as_deref(), Some("Not allowed. Agents can’t look at the screen."));
}

/// With nobody signed in on that Mac's screen, System Settings can't open there: each row only
/// says "Not allowed", as an allowed one says "Allowed", with no warning and no button. Once
/// someone is back at its screen, Open System Settings is offered again (#5772, Dec 12).
#[gpui::test]
fn with_nobody_at_that_macs_screen_a_row_only_says_not_allowed(cx: &mut TestAppContext) {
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
    for (row, line) in [("row-allows-screenRecording", "For agents that look at the screen."), ("row-allows-fullDiskAccess", "For agents that work with your files anywhere on this Mac.")] {
        assert_eq!(view.read_with(cx, |view, _| view.row_detail(row)).as_deref(), Some(line));
        assert!(!shown(cx, &format!("{row}-open-system-settings")), "{row} has no button that can't open");
        assert_eq!(view.read_with(cx, |view, _| view.row_why(row)), None);
    }
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-accessibility")).as_deref(), Some("For agents that click and type in other apps."));

    // Back at its screen (the box forgets the earlier open once nobody was there).
    stand_in.set_computer(|computer| {
        computer.nobody_at_screen = false;
        computer.opened_panes.clear();
    });
    section(&workspace, cx, "Browser");
    section(&workspace, cx, "Computer");
    assert!(shown(cx, "row-allows-fullDiskAccess-open-system-settings"));
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-allows-fullDiskAccess")).as_deref(), Some("Not allowed. Agents may be blocked from opening protected files."));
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

#[gpui::test]
fn agents_are_listed_as_the_box_says_and_edited_in_its_form(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    assert_eq!(title(&workspace, cx).as_deref(), Some("This Mac · Agents"));
    // Yours, each with its description and actions.
    for row in ["row-agent-docs-writer", "row-agent-reviewer", "row-agent-security-auditor"] {
        assert!(shown(cx, row), "{row}");
    }
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-agent-reviewer")).as_deref(), Some("A subagent · Reviews a change and says what's wrong, without fixing it."));
    // Turned on from its switch, from the row's revision.
    click(cx, "row-agent-docs-writer-switch");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/agents");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("agent-docs-writer"), json!(true)));

    // Edit…: its form, with what it may do and its model.
    click(cx, "row-agent-reviewer-menu");
    click(cx, "menu-item-Edit…");
    assert!(shown(cx, "settings-form"));
    assert!(view.read_with(cx, |view, cx| view.form().unwrap().read(cx).is_ready()));
    assert!(shown(cx, "settings-form-model-menu") && shown(cx, "settings-form-may-edit-deny"));
    assert!(form_words(&view, cx).is_empty());
    // Its model from the model picker, as everywhere a model is picked.
    click(cx, "settings-form-model-menu");
    click(cx, "model-rail-anthropic");
    click(cx, "model-row-anthropic/claude-sonnet-4-5");
    click(cx, "settings-form-submit");
    let sent = bodies(&stand_in, "POST", "kuvo/settings/agents/agent-reviewer/edit");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["values"]["model"], json!("anthropic/claude-sonnet-4-5"));
    assert_eq!(sent[0]["values"]["may-edit"], json!("deny"));
    // What it didn't change goes back as it opened: its rules, one a line.
    assert_eq!(sent[0]["values"]["allowed"], json!("Run commands: git diff *\nRun commands: git log *"));
    assert_eq!(sent[0]["values"]["never"], json!("Run commands: git push *"));
    assert!(!shown(cx, "settings-form"), "done: the sheet closes");
}

#[gpui::test]
fn a_new_agent_is_made_from_its_form_and_one_of_yours_is_deleted_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_agents();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "agents");
    // Yours offers Delete, never Reset to Built-In.
    click(cx, "row-agent-reviewer-menu");
    assert!(shown(cx, "menu-item-Delete Agent…") && !shown(cx, "menu-item-Reset to Built-In…"));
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
    assert_eq!((sent[0]["values"]["name"].clone(), sent[0]["values"]["system"].clone()), (json!("Bug Hunter"), json!("Look for bugs; change nothing.")));

    // Delete, asked first in the box's words.
    click(cx, "row-agent-docs-writer-menu");
    click(cx, "menu-item-Delete Agent…");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()), Some(("Delete docs-writer?".into(), "It's removed from every computer.".into(), "Delete".into())));
    click(cx, "confirm-go");
    assert!(!shown(cx, "row-agent-docs-writer"));
    assert!(shown(cx, "row-agent-reviewer") && shown(cx, "row-agent-security-auditor"), "the rest stay");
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
    view.update(cx, |view, cx| view.set_place("box/key_devbox/vault", cx));
    park(cx);
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), "devbox");
    assert!(!shown(cx, "settings-form") && view.read_with(cx, |view, _| view.form().is_none()));
    assert!(sheet.upgrade().is_none(), "the sheet, and the token in it, are gone");
    click(cx, "row-integration-github-here-key");
    assert!(shown(cx, "settings-form") && !shown(cx, "settings-form-token-show"));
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
    park(cx);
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
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("activity-side-chats"), json!(false)));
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

/// How hard the model for new sessions thinks is New Sessions' Thinking, on the same tab as the
/// model, and said beside it in the box's words once it's picked (#5208): a model picked for new
/// sessions, then a level, and Models says them both; the other models keep no level.
#[gpui::test]
fn the_model_for_new_sessions_says_its_thinking_level_beside_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    assert!(shown(cx, "row-new-model") && !shown(cx, "row-thinking"), "on one tab");
    click(cx, "row-new-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/models");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("new-model"), json!("openai/gpt-6")));
    let model = view.read_with(cx, |view, _| view.row_shown("row-new-model")).expect("the model for new sessions");
    assert!(!model.contains(" · "), "{model}: no level picked yet");
    click(cx, "model-effort-high");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("thinking"), json!("high")));
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-new-model")), Some(format!("{model} · High")));
    // (The other models keep no level.)
    assert!(view.read_with(cx, |view, _| view.row_shown("row-title-model")).is_some_and(|shown| !shown.contains(" · ")));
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
    park(cx);
    assert!(copied(cx).is_some(), "a second click starts its two seconds again");
    cx.executor().advance_clock(std::time::Duration::from_millis(1100));
    park(cx);
    assert_eq!(copied(cx), None, "back to Copy");
    assert_eq!(width(cx), at_rest, "drawn as Copy again");
}

/// Git as the box describes it: no Save buttons; a field is saved as it's left (or on Return),
/// with its row's revision, and leaving one unchanged sends nothing. The instructions are written
/// full width under their group's heading, not titled again.
#[gpui::test]
fn fields_save_as_theyre_left_and_instructions_are_full_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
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
    click(cx, "row-program-codex-cli-add-account");
    park(cx);
    assert!(view.read_with(cx, |view, _| view.sign_in().is_some()));
    // Codex offers two ways (its browser sign-in and an API key): the browser's is picked.
    click(cx, "sign-in-way-0");
    let starts = stand_in.seen_at("POST", "kuvo/sign-in/start");
    let start = starts.last().expect("new account sign-in");
    assert!(start.path.contains("integration=codex-cli%40added"), "{}", start.path);
    if completed { stand_in.end_sign_ins(Ending::Complete, None); }
    let sheet = view.read_with(cx, |view, _| view.sign_in().unwrap().clone());
    sheet.update(cx, |sheet, cx| sheet.close(cx));
    park(cx);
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
    park(cx);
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
    park(cx);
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
    assert!(!shown(cx, "row-item-v_github0001-tags") && shown(cx, "row-item-v_openai0001-tags"));
    // Three items: neither a search nor filters, and no count.
    assert!(!shown(cx, "row-items-field") && !shown(cx, "row-items-chip-0") && !shown(cx, "row-items-heading-count"));
    // Integration tokens: one folded line, opened to show where each is kept.
    assert!(shown(cx, "row-integration-tokens") && !shown(cx, "row-integration-github-k1"));
    click(cx, "row-integration-tokens");
    assert!(shown(cx, "row-integration-github-k1"));
    // Export: under its heading, one row and its button; no backup row.
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-export")).as_deref(), Some("Export Items"));
    assert!(shown(cx, "row-export-export") && !shown(cx, "row-backup"));
    // Add…: a menu of the kinds, then importing.
    click(cx, "row-items-heading-add");
    for kind in ["Sign-in", "API Key", "SSH Key", "File", "Note", "Import from a Password Manager…"] {
        assert!(shown(cx, &format!("menu-item-{kind}")), "{kind} in Add…");
    }
}

/// The integration tokens' folded line has its chevron at its end, after "Managed in Integrations",
/// folded or open (#6319).
#[gpui::test]
fn the_vault_tokens_folded_line_has_its_chevron_at_its_end(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, _view) = vault_page(cx, "three");
    for open in [false, true] {
        let row = bounds(cx, "row-integration-tokens").expect("the folded line");
        let fold = bounds(cx, "row-integration-tokens-fold").expect("its chevron");
        let aside = bounds(cx, "row-integration-tokens-aside").expect("where they're managed");
        assert!(fold.left() >= aside.right(), "open {open}: the chevron comes after its aside: fold={fold:?}, aside={aside:?}");
        assert!(fold.left() > row.center().x, "open {open}: the chevron is at the row's end: fold={fold:?}, row={row:?}");
        if !open {
            click(cx, "row-integration-tokens");
        }
    }
}

/// Every card on the Vault page is under a heading (#5799): the integration tokens are the Items
/// card's last row, Pause Agents' Use is under Agents' Access, Export under its own.
#[gpui::test]
fn every_card_on_the_vault_page_has_its_heading(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "three");
    let cards = view.read_with(cx, |view, _| view.page_cards());
    let headings: Vec<&str> = cards.iter().map(|(heading, _)| heading.as_str()).collect();
    assert_eq!(headings, ["Items", "Agents’ Access", "Export", "Activity"]);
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
fn an_empty_vault_says_what_its_for_and_offers_add_and_import(cx: &mut TestAppContext) {
    let (_stand_in, _workspace, cx, view) = vault_page(cx, "empty");
    assert!(view.read_with(cx, |view, _| view.row_detail("row-items-empty")).is_some_and(|words| words.starts_with("Keep website sign-ins, API keys")));
    assert!(shown(cx, "row-items-empty-add") && shown(cx, "row-items-empty-import-from-a-password-manager") && !shown(cx, "row-items-empty-restore-a-backup"));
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
    click(cx, "row-items-heading-add");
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
    click(cx, "row-export-export");
    assert_eq!(asked.lock().unwrap().as_slice(), ["export the Vault"]);
    assert!(view.read_with(cx, |view, _| view.vault_sheet().is_none()), "not you: no sheet");
    seeing(cx, kuvo::confirm_you::Answer::Yes);
    click(cx, "row-export-export");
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
    click(cx, "rail-settings");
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
    let view = section(&workspace, cx, "new-sessions");
    assert!(view.read_with(cx, |view, _| view.page_words().contains("Checking which model will start")));
    click(cx, "row-new-model-menu");
    click(cx, "model-rail-openai");
    assert!(shown(cx, "model-heading-OpenAI · through OpenCode"));
}

#[gpui::test]
fn the_default_model_picker_offers_every_agents_models_with_their_marks(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.offers_codex();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = section(&workspace, cx, "new-sessions");
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-new-model")).as_deref(), Some("Default model"));
    click(cx, "row-new-model-menu");
    assert!(shown(cx, "model-rail-anthropic") && shown(cx, "model-rail-claude") && shown(cx, "model-rail-codex"));
    click(cx, "model-rail-claude");
    assert!(shown(cx, "model-row-claude-code/opus"));
    click(cx, "model-rail-codex");
    assert!(shown(cx, "model-row-codex-cli/gpt-6.2-sol"));
    click(cx, "model-row-codex-cli/gpt-6.2-sol");
    let sent = bodies(&stand_in, "PATCH", "kuvo/settings/models");
    assert_eq!((sent[0]["row"].clone(), sent[0]["value"].clone()), (json!("new-model"), json!("codex-cli/gpt-6.2-sol")));
    assert_eq!(view.read_with(cx, |view, _| view.row_title("row-new-model")).as_deref(), Some("Default model"));
}

#[gpui::test]
fn flow_new_session_picker_saves_model_and_thinking(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand.clone());
    section(&workspace, cx, "permissions");
    click(cx, "row-default-mode-segment-1");
    let view = section(&workspace, cx, "new-sessions");
    assert!(view.read_with(cx, |view, _| view.page_words().contains("new sessions start with Claude Opus 5.5 · High")));
    assert!(!shown(cx, "row-thinking") && !shown(cx, "row-agent"));
    assert!(shown(cx, "model-chip-name-Claude Sonnet 5.5"));
    click(cx, "row-new-model-menu");
    assert!(!shown(cx, "row-agent-menu") && !shown(cx, "model-permissions"));
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    click(cx, "model-effort-high");
    assert!(!shown(cx, "model-picker"));
    assert!(shown(cx, "model-chip-name-GPT-6") && shown(cx, "model-chip-effort-High"));
    section(&workspace, cx, "permissions");
    section(&workspace, cx, "new-sessions");
    assert!(shown(cx, "model-chip-name-GPT-6") && shown(cx, "model-chip-effort-High"));
    let saved = bodies(&stand, "PATCH", "kuvo/settings/new-sessions");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["value"], "high");
}

#[gpui::test]
fn agents_retries_an_older_computers_unavailable_defaults(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let peer = stand.peer_box("key_devbox").unwrap();
    let old = "This machine's settings still come from your Mac. Connect it from Kuvo Code on your Mac once.";
    peer.refuse_config_read(Some(old));
    let (workspace, cx) = open(cx, stand);
    let view = side(&workspace, cx, Side::Computer);
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-agents");
    assert!(!shown(cx, "row-new-model"));
    assert!(!shown(cx, "row-defaults-unavailable"));
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains(old));
    peer.refuse_config_read(None);
    click(cx, "note-models-0-action");
    assert!(shown(cx, "row-new-model") && shown(cx, "row-subagent-model"));
    assert!(!shown(cx, "note-models-0-action"));
}

#[gpui::test]
fn flow_new_sessions_shows_the_confirmed_account_start_separately_from_the_fallback(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    stand.set_offered_answer(json!({
        "known":{"engine":true,"agents":true},
        "starting":{"providerID":"codex-cli","id":"gpt","variant":"high"},
        "providers":[{"id":"codex-cli","name":"Codex Work"}],
        "models":[{"providerID":"codex-cli","id":"gpt","name":"GPT Work","side":"agents","aliases":[],"efforts":["high"]}]
    }));
    let (workspace, cx) = open(cx, stand);
    let view = section(&workspace, cx, "new-sessions");
    let words = view.read_with(cx, |view, _| view.page_words());
    assert!(words.contains("new sessions start with GPT Work · High · Codex Work."), "{words}");
    let cards = view.read_with(cx, |view, _| view.page_cards());
    assert!(cards.contains(&("New Sessions".into(), vec!["row-new-model".into()])));
    assert!(cards.contains(&("Session Titles and Subagents".into(), vec!["row-title-model".into(), "row-subagent-model".into()])));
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
    click(cx, "setting-appearance");
    click(cx, "setting-general");
    click(cx, "row-tray-switch");
    assert_eq!(bodies(&stand_in, "PUT", "kuvo/box/tray"), vec![json!({"enabled":false}), json!({"enabled":true})]);
    assert!(stand_in.peer_box("key_devbox").unwrap().seen_at("PUT", "kuvo/box/tray").is_empty());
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
    click(cx, "access-add");
    click(cx, "access-pick-bot-bot_0");
    click(cx, "access-accept");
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
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
    let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some("key_devbox".into());
    sandbox.row = json!({"reach":reach});
    if reach == "away" {
        sandbox.said = json!({"standby":{"words":"Standby"}, "botStatus":{"asleep":true,"words":"Asleep on devbox"}});
    }
    stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
}

const WAKE: &str = "kuvo/computers/key_devbox/connect";

#[gpui::test]
fn sleeping_sandbox_keeps_the_tab_and_wakes_only_on_edit(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW);
    let peer = home.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    pick(&workspace, cx, "This Mac");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    pick(&workspace, cx, "devbox");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-tidies")), Some(true));
    assert!(home.seen_at("POST", WAKE).is_empty());
    click(cx, "row-tidies-switch");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    assert!(peer.seen_at("PATCH", "kuvo/settings/browser").is_empty());
    assert!(shown(cx, "row-tidies-busy-label"));
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let edits = bodies(&peer, "PATCH", "kuvo/settings/browser");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["value"], false);
    assert!(edits[0]["was"].is_string());
    assert!(home.seen_at("PATCH", "kuvo/settings/browser").is_empty());
}

#[gpui::test]
fn sleeping_sandbox_keeps_a_change_when_waking_fails(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW);
    let peer = home.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let view = settings(&workspace, cx);
    let before = view.read_with(cx, |view, _| view.row_detail("row-tidies"));
    click(cx, "row-tidies-switch");
    let pending = view.read_with(cx, |view, _| view.row_detail("row-tidies"));
    assert_ne!(pending, before);
    cx.executor().advance_clock(std::time::Duration::from_secs(130));
    park(cx);
    assert!(peer.seen_at("PATCH", "kuvo/settings/browser").is_empty());
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-tidies")), pending);
    home.manage_refused("Couldn’t wake devbox");
    click(cx, "settings-stale-retry");
    assert_eq!(view.read_with(cx, |view, _| view.row_detail("row-tidies")), pending);
    assert!(peer.seen_at("PATCH", "kuvo/settings/browser").is_empty());
    click(cx, "settings-stale-retry");
    assert_eq!(home.seen_at("POST", WAKE).len(), 3);
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    let edits = bodies(&peer, "PATCH", "kuvo/settings/browser");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["value"], false);
}

#[gpui::test]
fn sleeping_sandbox_wakes_to_read_a_missing_tab(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW);
    sandbox_reach(&home, "away");
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    assert!(shown(cx, "page-loading"));
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(shown(cx, "row-tidies-switch"));
}

#[gpui::test]
fn sleeping_sandbox_edit_follows_its_computer_when_the_user_moves_on(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW);
    let peer = home.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Browser");
    pick(&workspace, cx, "devbox");
    click(cx, "settings-tab-browser");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    click(cx, "row-tidies-switch");
    pick(&workspace, cx, "This Mac");
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    pick(&workspace, cx, "devbox");
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    assert_eq!(peer.seen_at("PATCH", "kuvo/settings/browser").len(), 1);
    assert!(home.seen_at("PATCH", "kuvo/settings/browser").is_empty());
}

#[gpui::test]
fn sleeping_sandbox_overview_keeps_its_tabs_until_an_unread_one_needs_it(cx: &mut TestAppContext) {
    let home = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, home.clone());
    section(&workspace, cx, "Computer");
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-state"));
    pick(&workspace, cx, "This Mac");
    sandbox_reach(&home, "away");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    pick(&workspace, cx, "devbox");
    assert!(shown(cx, "row-state") && shown(cx, "settings-tabs") && shown(cx, "settings-stale"));
    assert!(home.seen_at("POST", WAKE).is_empty());
    click(cx, "settings-tab-browser");
    assert!(shown(cx, "page-loading"));
    assert_eq!(home.seen_at("POST", WAKE).len(), 1);
    sandbox_reach(&home, "connected");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    park(cx);
    assert!(shown(cx, "row-tidies-switch"));
}
