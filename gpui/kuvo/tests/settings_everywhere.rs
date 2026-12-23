//! Settings' choices that count on every computer, against the stand-in box: each on its topic,
//! read from this window's own computer whichever was shown before; who changed one, with Undo;
//! and what a computer that's away keeps for itself, on its own page.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::SettingsView;
use kuvo::stand_in::settings::Away;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_protocol::settings_pages::everywhere::Had;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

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
    click(cx, "rail-settings");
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

/// What counts on every computer is on General, Agents and Permissions, and on no computer's own
/// tabs. After another computer's settings, a topic is still read from, and changed on, this
/// window's own computer.
#[gpui::test]
fn what_counts_on_every_computer_is_on_its_topic_and_this_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    click(cx, "settings-tab-permissions");
    assert!(shown(cx, "row-default-mode") && !shown(cx, "row-when-shell"), "only how sessions start is a computer's own");
    for (topic, row) in [("general", "row-search-engine"), ("agents", "row-new-model"), ("permissions", "row-when-shell")] {
        click(cx, "settings-computer-key_devbox");
        click(cx, &format!("setting-{topic}"));
        assert!(shown(cx, row), "{topic} has {row}");
        assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.computer_name()), "This Mac", "{topic}");
    }
    click(cx, "row-when-shell-menu");
    click(cx, "menu-item-Don't Allow");
    assert_eq!(changes(&stand_in, "rules"), [(json!("when-shell"), json!("deny"))]);
    assert!(changes(&devbox, "rules").is_empty(), "devbox gets it from its setup, not from this app");
}

/// Another computer's change is said under its row, and Undo there chooses what it was, from the
/// row's own revision; then there's nothing more to undo.
#[gpui::test]
fn a_change_made_on_another_computer_says_so_and_undo_puts_it_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_everywhere(|said| {
        said.changed.insert("when-shell".into(), ("devbox".into(), "at 21:40".into(), json!("deny")));
        said.waits.insert("when-edit".into(), ("studio-mini".into(), false));
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "setting-permissions");
    let words = settings(&workspace, cx).read_with(cx, |view, _| view.page_words());
    assert!(words.contains("devbox changed this at 21:40. It was Don't Allow."), "{words}");
    assert!(words.contains("Your other computers use it once studio-mini is back."), "{words}");
    assert!(shown(cx, "row-when-shell-said") && shown(cx, "row-when-edit-said"));
    assert!(!shown(cx, "row-when-edit-undo") && !shown(cx, "row-when-read-said"), "only a change has Undo");
    click(cx, "row-when-shell-undo");
    let sent = stand_in.seen_at("PATCH", "kuvo/settings/rules");
    assert_eq!(changes(&stand_in, "rules"), [(json!("when-shell"), json!("deny"))]);
    assert!(sent[0].body.as_ref().is_some_and(|body| body["was"].as_str().is_some_and(|was| !was.is_empty())), "from its revision");
    assert!(!shown(cx, "row-when-shell-undo"), "as it was");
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
        let away = |key: &str, name: &str| Away { key: key.into(), name: name.into(), keeps_awake: true, other_computers: true, waiting: Vec::new() };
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
