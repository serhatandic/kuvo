//! Settings tab snapshots, late sections and older computers, through the stand-in transport.
use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::{SettingsView, UNANSWERED};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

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

fn settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned())).expect("Settings")
}

fn rows(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| view.page_rows())
}

/// This computer's settings, its Overview read whole.
fn this_computer(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    let view = settings(workspace, cx);
    cx.run_until_parked();
    assert!(rows(&view, cx).iter().any(|row| row == "row-other-computers"), "its Overview");
    view
}

/// While the first snapshot is in transit, show one quiet line. A computer
/// with everything ready can still send the whole page in its first reply.
#[gpui::test]
fn a_tab_shows_one_reading_line_then_all_of_it_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = this_computer(&workspace, cx);
    stand_in.hold_settings_tabs(true);
    click(cx, "settings-tab-accounts");
    // Asked: one quiet line in place of all of it, and none of its parts.
    assert!(rows(&view, cx).is_empty(), "nothing of it yet: {:?}", rows(&view, cx));
    assert_eq!(view.read_with(cx, |view, _| view.page_words()).trim(), "Reading…");
    assert!(bounds(cx, "page-loading").is_some(), "the page's one loading line");
    // A moment on, still only that.
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.page_words()).trim(), "Reading…");
    assert!(rows(&view, cx).is_empty());
    // Its answer: all its sections together, in the box's words.
    stand_in.hold_settings_tabs(false);
    cx.run_until_parked();
    assert!(!rows(&view, cx).is_empty(), "the whole tab");
    let cards: Vec<String> = view.read_with(cx, |view, _| view.page_cards()).into_iter().map(|(heading, _)| heading).collect();
    assert!(cards.iter().any(|heading| heading == "Coding Agents") && !cards.iter().any(|heading| heading == "Notices"), "{cards:?}");
    assert!(rows(&view, cx).iter().any(|row| row == "row-account-agents-claude-code") && !rows(&view, cx).iter().any(|row| row == "row-underTenPercent"));
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Reading…"));
    // One answer for the tab: no section, and none of Accounts' own routes, asked one by one.
    assert_eq!(stand_in.seen_at("GET", "kuvo/settings/tabs/accounts").len(), 1);
    for one in ["kuvo/settings/accounts", "kuvo/settings/usage", "kuvo/accounts/catalog", "kuvo/agents/api/kuvo/usage/settings"] {
        assert!(stand_in.seen_at("GET", one).is_empty(), "{one} wasn't asked by itself");
    }
}

/// A computer that hasn't answered keeps the original request even on Try Again.
#[gpui::test]
fn a_tab_with_no_answer_offers_try_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = this_computer(&workspace, cx);
    stand_in.hold_settings_tabs(true);
    click(cx, "settings-tab-projects");
    cx.executor().advance_clock(UNANSWERED - std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "settings-tab-unanswered").is_none(), "not yet");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "settings-tab-unanswered").is_some() && bounds(cx, "settings-tab-unanswered-retry").is_some(), "Try Again");
    assert!(rows(&view, cx).is_empty());
    click(cx, "settings-tab-unanswered-retry");
    assert_eq!(stand_in.settings_tabs_held(), ["kuvo/settings/tabs/projects"], "joined the outstanding read");
    assert!(bounds(cx, "settings-tab-unanswered").is_none(), "waiting for the same answer");
    stand_in.hold_settings_tabs(false);
    cx.run_until_parked();
    assert!(rows(&view, cx).iter().any(|row| row == "row-starts-from"), "the tab");
}

/// Another computer away: the tab read from it before stays as it was, under the line that says
/// how old it is, with its changes off; it's never drawn half or empty.
#[gpui::test]
fn an_away_computers_tab_stays_whole_with_its_line_and_its_changes_off(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "settings-computer-key_devbox");
    let view = settings(&workspace, cx);
    click(cx, "settings-tab-projects");
    cx.run_until_parked();
    assert!(rows(&view, cx).iter().any(|row| row == "row-fetches"), "devbox's Projects");
    assert_eq!(devbox.seen_at("GET", "kuvo/settings/tabs/projects").len(), 1, "read whole");
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-fetches")), Some(true));
    // Away now.
    let mut computers = workspace.read_with(cx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.clone(),
        _ => panic!("your computers read"),
    });
    computers.iter_mut().filter(|computer| computer.key == "key_devbox").for_each(|computer| computer.reach = "away".into());
    view.update(cx, |view, cx| view.set_computers(kuvo::areas::Reading::Ready(computers), cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.stale_line()).is_some(), "the line");
    let kept = rows(&view, cx);
    assert!(kept.iter().any(|row| row == "row-fetches") && kept.iter().any(|row| row == "row-starts-from"), "the tab as it was: {kept:?}");
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-fetches")), Some(false), "its changes off");
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Reading…"));
}

#[gpui::test]
fn vault_paints_items_and_add_with_a_peer_still_pending(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|v| v.topic("slow"));
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
    let view = settings(&workspace, cx);
    let start = std::time::Instant::now();
    click(cx, "setting-vault");
    let add = bounds(cx, "row-items-heading-add").expect("Add is drawn");
    let item = bounds(cx, "row-item-v_github0001").expect("Items are drawn");
    eprintln!("GPUI test window, click to Items and Add: {:?}", start.elapsed());
    cx.executor().advance_clock(std::time::Duration::from_secs(60));
    cx.run_until_parked();
    stand_in.with_vault(|v| v.topic("failed"));
    view.update(cx, |view, cx| view.try_again_tab(cx));
    cx.run_until_parked();
    assert_eq!(bounds(cx, "row-items-heading-add"), Some(add));
    assert_eq!(bounds(cx, "row-item-v_github0001"), Some(item));
    stand_in.with_vault(|v| v.topic("reopened"));
    click(cx, "row-activity-studio-needs-you-action");
    assert!(!rows(&view, cx).iter().any(|row| row == "row-activity-studio"));
    assert_eq!(bounds(cx, "row-items-heading-add"), Some(add));
    assert_eq!(bounds(cx, "row-item-v_github0001"), Some(item));
}

#[gpui::test]
fn older_deadline_is_pending_and_the_client_reasks(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    stand_in.with_vault(|v| v.topic("slow"));
    stand_in.old_timeout_once("vault");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "setting-vault");
    let view = settings(&workspace, cx);
    let words = view.read_with(cx, |v, _| v.page_words());
    assert!(!words.contains("Legacy deadline"));
    assert!(words.contains("Reading"));
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(rows(&view, cx).iter().any(|id| id == "row-items-heading"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/settings/tabs/vault").len(), 2);
    // On return, the last good page stays in place while a fresh read is pending.
    click(cx, "setting-general");
    stand_in.hold_settings_tabs(true);
    click(cx, "setting-vault");
    assert!(rows(&view, cx).iter().any(|id| id == "row-items-heading"));
    stand_in.with_vault(|v| v.topic("failed"));
    stand_in.hold_settings_tabs(false);
    cx.run_until_parked();
    assert!(rows(&view, cx).iter().any(|id| id == "row-activity-studio"));
    assert!(bounds(cx, "row-items-heading-add").is_some());
}

#[gpui::test]
fn a_slow_refresh_keeps_every_open_page_and_joins_the_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    for (id, tab) in [("conversations", "agents"), ("storage", "storage")] {
        stand_in.add_settings_section(
            serde_json::json!({"id":id,"title":id,"icon":"settings","group":"","line":"","keywords":[],"tab":tab}),
            serde_json::json!({"id":id,"title":id,"groups":[{"id":"one","rows":[
                {"id":"example","title":"Example","kind":"status","revision":"1","value":"Ready"}
            ]}]}),
        );
    }
    stand_in.show_vault();
    stand_in.with_vault(|v| v.topic("slow"));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = this_computer(&workspace, cx);
    for tab in ["overview", "accounts", "agents", "permissions", "projects", "storage", "advanced", "vault"] {
        view.update(cx, |view, cx| view.set_place(&format!("box//{tab}"), cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.section() == tab), "selected {tab}");
        let before = rows(&view, cx);
        assert!(!before.is_empty(), "{tab} has content");
        stand_in.hold_settings_tabs(true);
        let asked = stand_in.settings_tabs_held().len();
        view.update(cx, |view, cx| {
            view.try_again_tab(cx);
            view.try_again_tab(cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(30));
        cx.run_until_parked();
        assert_eq!(stand_in.settings_tabs_held().len(), asked + 1, "{tab}");
        assert!(before == rows(&view, cx), "{tab} stayed in place");
        stand_in.hold_settings_tabs(false);
        cx.run_until_parked();
    }
}
