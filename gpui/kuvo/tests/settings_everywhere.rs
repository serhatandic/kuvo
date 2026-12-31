//! Settings' choices that count on every computer, against the stand-in box: each on its topic,
//! read from this window's own computer whichever was shown before; who changed one, with Undo;
//! and what a computer that's away keeps for itself, on its own page.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::SettingsView;
use kuvo::stand_in::settings::{Away, permissions::Its};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_protocol::settings_pages::everywhere::Had;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

/// The rows of the stand-in's two rules, `git push` and `npm test`.
const PUSH: &str = "row-rule-c2hlbGwgZ2l0IHB1c2ggKg";
const TESTS: &str = "row-rule-c2hlbGwgbnBtIHRlc3QgKg";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(2000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    click(cx, "column-settings");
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

fn settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned())).expect("Settings")
}

/// What was sent to change rows of `section`, as (row, value).
fn changes(stand_in: &StandIn, section: &str) -> Vec<(Value, Value)> {
    stand_in.seen_at("PATCH", &format!("kuvo/settings/{section}")).into_iter().filter_map(|seen| seen.body).map(|body| (body["row"].clone(), body["value"].clone())).collect()
}

/// What counts on every computer is on General, Sessions and Permissions, and on no computer's own
/// tabs. After another computer's settings, a topic is still read from, and changed on, this
/// window's own computer.
#[gpui::test]
fn what_counts_on_every_computer_is_on_its_topic_and_this_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert!(!shown(cx, "settings-tab-permissions"), "how sessions start there is on the one page for all of them");
    for (topic, row) in [("general", "row-search-engine"), ("agents", "row-new-model"), ("permissions", PUSH)] {
        click(cx, "settings-computer-key_devbox");
        click(cx, &format!("setting-{topic}"));
        assert!(shown(cx, row), "{topic} has {row}");
        assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.computer_name()), "This Mac", "{topic}");
    }
    click(cx, &format!("{PUSH}-menu"));
    click(cx, "menu-item-Never allow");
    assert_eq!(changes(&stand_in, "permissions"), [(json!(&PUSH[4..]), json!("deny"))]);
    assert!(changes(&devbox, "permissions").is_empty(), "devbox gets it from its setup, not from this app");
}

/// Another computer's change is said under its row, and Undo there chooses what it was, from the
/// row's own revision; then there's nothing more to undo.
#[gpui::test]
fn a_change_made_on_another_computer_says_so_and_undo_puts_it_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_everywhere(|said| {
        said.changed.insert(PUSH[4..].into(), ("devbox".into(), "at 21:40".into(), json!("deny")));
        said.waits.insert("start".into(), ("studio-mini".into(), false));
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "setting-permissions");
    let words = settings(&workspace, cx).read_with(cx, |view, _| view.page_words());
    assert!(words.contains("devbox changed this at 21:40. It was Never allow."), "{words}");
    assert!(words.contains("Your other computers use it once studio-mini is back."), "{words}");
    assert!(shown(cx, &format!("{PUSH}-said")) && shown(cx, "row-start-said"));
    assert!(!shown(cx, "row-start-undo") && !shown(cx, &format!("{TESTS}-said")), "only a change has Undo");
    click(cx, &format!("{PUSH}-undo"));
    let sent = stand_in.seen_at("PATCH", "kuvo/settings/permissions");
    assert_eq!(changes(&stand_in, "permissions"), [(json!(&PUSH[4..]), json!("deny"))]);
    assert!(sent[0].body.as_ref().is_some_and(|body| body["was"].as_str().is_some_and(|was| !was.is_empty())), "from its revision");
    assert!(!shown(cx, &format!("{PUSH}-undo")), "as it was");
}

/// A computer whose Kuvo is too old to take these choices is named once on a topic, however many of
/// its sections it's true of.
#[gpui::test]
fn an_older_computer_is_named_once_on_a_topic(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_everywhere(|said| said.older = vec!["old-mini".into()]);
    let (workspace, cx) = open(cx, stand_in);
    for topic in ["agents", "permissions", "general"] {
        click(cx, &format!("setting-{topic}"));
        let words = settings(&workspace, cx).read_with(cx, |view, _| view.page_words());
        assert_eq!(words.matches("old-mini keeps its own").count(), 1, "{topic}: {words}");
    }
}

/// A computer that's away keeps two choices for itself. Its Overview has them from this one, to
/// change now: the change goes to this computer, which says that it's saved for the other.
#[gpui::test]
fn a_computer_thats_away_has_its_own_choices_changed_from_here(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    stand_in.set_everywhere(|said| {
        let away = |key: &str, name: &str| Away { key: key.into(), name: name.into(), keeps_awake: Some(true), other_computers: true, waiting: Vec::new() };
        said.aways = vec![away("key_devbox", "devbox"), away("key_studio", "studio-mini")];
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    let others = "row-other-computers:key_devbox";
    assert!(!shown(cx, others), "it answers for itself");
    stand_in.set_away("key_devbox", true);
    devbox.set_down(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, others));
    assert!(!shown(cx, "row-other-computers:key_studio"), "only its own");
    click(cx, &format!("{others}-switch"));
    assert_eq!(changes(&stand_in, "away"), [(json!("other-computers:key_devbox"), json!(false))]);
    assert!(devbox.seen_at("PATCH", "kuvo/settings/computer").is_empty());
    assert!(settings(&workspace, cx).read_with(cx, |view, _| view.page_words()).contains("Saved. It counts once devbox is back."));
    // Back: it answers for itself again.
    stand_in.set_away("key_devbox", false);
    devbox.set_down(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, others));
}

/// What a computer had different before is said once on its page, in words. OK puts it away for good,
/// and so does using it on every computer.
#[gpui::test]
fn what_a_computer_had_different_is_named_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let had = |what, value: &str| Had { what, value: Some(value.into()), says_it_all: false };
    let before = vec![had("default model", "Claude Sonnet 4.5"), had("branch prefix", "“work/”")];
    stand_in.set_everywhere(|said| said.before = before.clone());
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    let title = settings(&workspace, cx).read_with(cx, |view, _| view.row_title("row-before")).expect("the card");
    assert!(title.contains("default model and branch prefix"), "{title}");
    let words = settings(&workspace, cx).read_with(cx, |view, _| view.page_words());
    assert!(words.contains("It had Claude Sonnet 4.5 and “work/”."), "{words}");
    click(cx, "row-before-ok");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/computer/before/seen").len(), 1);
    assert!(!shown(cx, "row-before"));
    stand_in.set_everywhere(|said| said.before = before);
    click(cx, "settings-computer-key_devbox");
    click(cx, "settings-computer-here");
    click(cx, "row-before-use-them-everywhere");
    assert_eq!(stand_in.seen_at("POST", "kuvo/settings/computer/before/use").len(), 1);
    assert!(!shown(cx, "row-before"));
}

/// How sessions start is picked from its rows, Full Access only after its question; one computer
/// can start them differently, from the menu of those that don't, and go back to the others' way.
#[gpui::test]
fn how_sessions_start_is_picked_for_all_and_for_one_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.permissions.computers = vec![Its::new("key_mac", "This Mac"), Its::new("key_studio", "studio-mini")]);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "setting-permissions");
    let view = settings(&workspace, cx);
    // The one picked already asks nothing; another is sent at once.
    click(cx, "row-start-askFirst");
    assert!(changes(&stand_in, "permissions").is_empty());
    click(cx, "row-start-acceptEdits");
    assert_eq!(changes(&stand_in, "permissions"), [(json!("start"), json!("acceptEdits"))]);
    // Full Access asks first, and nothing changes when it's left.
    click(cx, "row-start-fullAccess");
    assert_eq!(view.read_with(cx, |view, _| view.confirm_words()).map(|(title, _, button)| (title, button)), Some(("Let new sessions on all your computers do anything?".into(), "Start in Full Access".into())));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(changes(&stand_in, "permissions").len(), 1);
    click(cx, "row-start-fullAccess");
    click(cx, "confirm-go");
    assert_eq!(changes(&stand_in, "permissions")[1..], [(json!("start"), json!("fullAccess"))]);
    // One that starts them differently has a row, and leaves the menu.
    click(cx, "row-different");
    assert!(shown(cx, "menu-item-This Mac"));
    click(cx, "menu-item-studio-mini");
    let own = "row-start:key_studio";
    assert!(shown(cx, own));
    click(cx, "row-different");
    assert!(shown(cx, "menu-item-This Mac") && !shown(cx, "menu-item-studio-mini"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, &format!("{own}-menu"));
    click(cx, "menu-item-Ask First");
    assert_eq!(changes(&stand_in, "permissions")[2..], [(json!("start:key_studio"), json!("askFirst"))]);
    click(cx, &format!("{own}-menu"));
    click(cx, "menu-item-Same as the Others");
    assert!(!shown(cx, own));
}

/// What's asked most is stopped where it stands, and can be asked again from there; its rule is
/// in the list below meanwhile.
#[gpui::test]
fn what_is_asked_most_is_stopped_and_asked_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "setting-permissions");
    use kuvo_protocol::settings_pages::permissions::{asked_id, rule_id};
    let (row, rule) = (format!("row-{}", asked_id("shell", "npm run build *")), format!("row-{}", rule_id("shell", "npm run build *")));
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_title(&row)).as_deref(), Some("npm run build"));
    assert!(!shown(cx, &rule));
    click(cx, &format!("{row}-stop-asking"));
    assert!(shown(cx, &row) && shown(cx, &rule), "never asked now, and it says so in both");
    click(cx, &format!("{row}-undo"));
    assert!(shown(cx, &format!("{row}-stop-asking")) && !shown(cx, &rule));
    // Its rule taken away below is the same as Undo.
    click(cx, &format!("{row}-stop-asking"));
    click(cx, &format!("{rule}-menu"));
    click(cx, "menu-item-Remove");
    assert!(shown(cx, &format!("{row}-stop-asking")));
}

/// A rule is added in its sheet, sent once it says which; its row changes it, and takes it away.
#[gpui::test]
fn a_rule_is_added_changed_and_removed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "setting-permissions");
    click(cx, "row-add");
    assert!(shown(cx, "settings-form-which-shell") && !shown(cx, "settings-form-which-read"));
    click(cx, "settings-form-submit");
    assert!(shown(cx, "settings-form-which-shell"), "nothing to add yet");
    click(cx, "settings-form-which-shell-field");
    cx.simulate_input("cargo publish");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    click(cx, "settings-form-effect-deny");
    click(cx, "settings-form-submit");
    assert!(!shown(cx, "settings-form-which-shell"), "added");
    let row = format!("row-{}", kuvo_protocol::settings_pages::permissions::rule_id("shell", "cargo publish *"));
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_title(&row)).as_deref(), Some("cargo publish"));
    click(cx, &format!("{row}-menu"));
    click(cx, "menu-item-Always ask");
    assert_eq!(changes(&stand_in, "permissions"), [(json!(&row[4..]), json!("ask"))]);
    click(cx, &format!("{row}-menu"));
    click(cx, "menu-item-Remove");
    assert!(!shown(cx, &row) && shown(cx, PUSH), "only it");
}
