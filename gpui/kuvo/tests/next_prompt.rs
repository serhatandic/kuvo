//! The next prompt, suggested in the message box: when it shows and when something of yours comes
//! first, what Tab, →, Escape and its key do, and that taking it moves nothing. Whether there's one
//! is the box's to say; the stand-in box says it here, on the route the app follows. Keys and
//! clicks go through the window.

use std::time::{Duration, Instant};

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::suggestion::Suggestion;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const SHORT: &str = "Make a shopping list for the risotto.";
const LONG: &str = "Add the two missing tests for a card that expires during checkout and for one that’s declined twice, then run the whole checkout suite again.";

/// `session` open, the keyboard in its composer. `live`: following the box, as the app does.
fn open(cx: &mut TestAppContext, stand_in: StandIn, session: &str, live: bool) -> (Entity<Workspace>, Entity<Composer>, &'static mut VisualTestContext) {
    if live {
        // (Its follows run on threads of their own.)
        cx.executor().allow_parking();
    }
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, live, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(session, window, cx);
    });
    settle(cx);
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| {
        window.activate_window();
        window.focus(&field.focus_handle(cx), cx);
    });
    settle(cx);
    (workspace, composer, cx)
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn suggest(composer: &Entity<Composer>, cx: &mut VisualTestContext, id: &str, text: &str) {
    composer.update(cx, |composer, cx| composer.set_suggestion(Some(Suggestion { id: id.into(), text: text.into() }), cx));
    settle(cx);
}

/// What's offered, as the field shows it.
fn offered(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> Option<String> {
    composer.read_with(cx, |composer, cx| composer.field().read(cx).offered().map(ToString::to_string))
}

fn written(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, usize) {
    composer.read_with(cx, |composer, cx| {
        let field = composer.field().read(cx);
        (field.text().to_owned(), field.selection().end)
    })
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).unwrap_or_else(|| panic!("{selector} isn't on screen"))
}

fn sent(stand_in: &StandIn) -> usize {
    stand_in.seen().iter().filter(|seen| seen.method == "POST" && seen.path.contains("/delivery")).count()
}

#[gpui::test]
fn tab_the_arrow_and_its_key_write_it_and_send_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in.clone(), "ses_recipes", false);
    assert_eq!(offered(&composer, cx), None);
    for how in ["tab", "right", "its key"] {
        suggest(&composer, cx, "msg_r1", SHORT);
        assert_eq!(offered(&composer, cx).as_deref(), Some(SHORT), "{how}");
        assert_eq!(written(&composer, cx).0, "", "it isn't yours until you take it");
        if how == "its key" {
            let key = bounds(cx, "take-suggestion").center();
            cx.simulate_click(key, Modifiers::default());
            settle(cx);
        } else {
            press(cx, how);
        }
        assert_eq!(written(&composer, cx), (SHORT.into(), SHORT.len()), "{how}: written, the caret after it");
        assert_eq!(offered(&composer, cx), None);
        // It's ordinary text: written on, and undone.
        cx.simulate_input(" Thanks");
        assert_eq!(written(&composer, cx).0, format!("{SHORT} Thanks"));
        press(cx, "secondary-a backspace");
        assert_eq!(offered(&composer, cx).as_deref(), Some(SHORT), "{how}: the box empty again, it's back");
    }
    assert_eq!(sent(&stand_in), 0);
}

#[gpui::test]
fn escape_puts_it_away_for_that_answer_only(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), "ses_recipes", false);
    suggest(&composer, cx, "msg_r1", SHORT);
    press(cx, "escape");
    assert_eq!(offered(&composer, cx), None);
    // The same one said again (the conversation opened again), and the box written in and emptied.
    composer.update(cx, |composer, cx| composer.set_suggestion(None, cx));
    suggest(&composer, cx, "msg_r1", SHORT);
    press(cx, "a backspace");
    assert_eq!(offered(&composer, cx), None);
    // Nothing shows: → and Tab write nothing.
    press(cx, "right tab");
    assert_eq!(written(&composer, cx).0.trim(), "");
    press(cx, "secondary-a backspace");
    suggest(&composer, cx, "msg_r9", LONG);
    assert_eq!(offered(&composer, cx).as_deref(), Some(LONG));
}

#[gpui::test]
fn what_you_write_attach_or_are_asked_comes_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in, "ses_recipes", false);
    // A draft: its → and Tab are the draft's.
    cx.simulate_input("Or soup");
    suggest(&composer, cx, "msg_r1", SHORT);
    assert_eq!(offered(&composer, cx), None);
    press(cx, "left right tab");
    assert_eq!(written(&composer, cx).0.trim_end(), "Or soup");
    press(cx, "secondary-a backspace");
    assert!(offered(&composer, cx).is_some());
    // It stays while the agent goes on with other work, and something waits its turn (#6791).
    composer.update(cx, |composer, cx| {
        composer.set_running(true, cx);
        composer.set_has_queue(true, cx);
    });
    settle(cx);
    assert!(offered(&composer, cx).is_some());
    press(cx, "tab");
    assert_eq!(written(&composer, cx).0, SHORT);
    press(cx, "secondary-a backspace");
    composer.update(cx, |composer, cx| {
        composer.set_running(false, cx);
        composer.set_has_queue(false, cx);
    });
    settle(cx);
    assert!(offered(&composer, cx).is_some());
    // A file.
    let file = tempfile::NamedTempFile::new().unwrap();
    composer.update(cx, |composer, cx| composer.attach(vec![file.path().to_owned()], cx));
    settle(cx);
    assert_eq!(offered(&composer, cx), None);
}

#[gpui::test]
fn a_question_has_the_boxs_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    let (_, composer, cx) = open(cx, stand_in, "ses_limits", false);
    composer.update(cx, |composer, cx| composer.set_running(false, cx));
    suggest(&composer, cx, "msg_l1", SHORT);
    assert!(cx.debug_bounds("suggestion-key").is_none());
    press(cx, "tab");
    assert_eq!(written(&composer, cx).0.trim(), "");
}

#[gpui::test]
fn the_mention_list_keeps_tab_and_escape(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in, "ses_recipes", false);
    suggest(&composer, cx, "msg_r1", SHORT);
    cx.simulate_input("@");
    settle(cx);
    let listed = composer.read_with(cx, |composer, cx| composer.shown_offers(cx).len());
    assert!(listed > 0, "bots and sessions are listed");
    press(cx, "tab");
    let now = written(&composer, cx).0;
    assert!(now.starts_with('@') && now.len() > 1, "Tab picked one: {now}");
    assert!(!now.contains(SHORT));
}

/// A long one wraps, whole; the answer being read stays where it is as the box makes room; and
/// taking it moves nothing.
#[gpui::test]
fn a_long_one_wraps_and_taking_it_moves_nothing(cx: &mut TestAppContext) {
    let (workspace, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), "ses_lighthouse", false);
    let last = workspace.read_with(cx, |workspace, cx| format!("entry-{}", workspace.conversation().unwrap().read(cx).entries().last().unwrap().key()));
    let places = |cx: &mut VisualTestContext| [bounds(cx, "composer-card"), bounds(cx, "composer-field"), bounds(cx, &last)];
    let before = places(cx);
    suggest(&composer, cx, "msg_h", LONG);
    let shown = places(cx);
    assert!(shown[0].size.height > before[0].size.height + px(10.), "two lines: {shown:?}");
    assert_eq!(shown[0].bottom(), before[0].bottom());
    assert!((shown[2].top() - before[2].top()).abs() < px(1.), "the answer stayed: {before:?} {shown:?}");
    press(cx, "tab");
    assert_eq!(written(&composer, cx).0, LONG);
    assert_eq!(places(cx), shown, "taken, nothing moved");
    press(cx, "secondary-a backspace escape");
    assert_eq!(places(cx), before, "put away, the box is as it was");
}

#[gpui::test]
fn tab_writes_even_the_lines_beyond_the_preview(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), "ses_recipes", false);
    let height = |cx: &mut VisualTestContext| bounds(cx, "composer-field").size.height;
    suggest(&composer, cx, "msg_r1", "One\nTwo");
    let two = height(cx);
    let all = "One\nTwo\nThree\nFour\nFive";
    suggest(&composer, cx, "msg_r1", all);
    assert_eq!(height(cx), two);
    press(cx, "tab");
    assert_eq!(written(&composer, cx), (all.into(), all.len()));
    assert!(height(cx) > two);
}

/// Followed on the box's own route while it's on screen, and not after; sent, it's over.
#[gpui::test]
fn it_comes_from_the_box_while_the_conversation_is_open(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, composer, cx) = open(cx, stand_in.clone(), "ses_recipes", true);
    until(cx, |_| stand_in.follows_suggestions("ses_recipes") == 1);
    stand_in.suggest("ses_recipes", Some(("msg_r1", SHORT)));
    until(cx, |cx| offered(&composer, cx).as_deref() == Some(SHORT));
    press(cx, "tab enter");
    until(cx, |_| sent(&stand_in) == 1);
    assert_eq!(offered(&composer, cx), None, "sent: it isn't suggested again");
    workspace.update_in(cx, |workspace, window, cx| workspace.new_chat(window, cx));
    until(cx, |_| stand_in.follows_suggestions("ses_recipes") == 0);
}

/// Leaving Sessions keeps the view, but the other computer needn't keep sending its contents.
#[gpui::test]
fn a_conversation_behind_another_page_stops_its_feeds_and_catches_up_on_return(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_releases";
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let there = here.peer_box("key_devbox").unwrap();
    let (workspace, _, cx) = open(cx, here, SESSION, true);
    let feeds = || there.conversation_feeds(SESSION);
    until(cx, |_| feeds().0 == 1 && there.follows_suggestions(SESSION) == 1);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Library, window, cx));
    settle(cx);
    assert_eq!(feeds().0, 1, "a quick switch retains the subscription");
    assert_eq!(there.follows_suggestions(SESSION), 1);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| feeds() == (0, 0, 0) && there.follows_suggestions(SESSION) == 0);
    there.add_message(SESSION, serde_json::json!({
        "type": "user", "id": "msg_during", "time": {"created": NOW}, "text": "Please run the checks."
    }));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Sessions, window, cx));
    until(cx, |cx| feeds().0 == 1 && there.follows_suggestions(SESSION) == 1
        && view.read_with(cx, |view, _| view.entries().iter().any(|entry| entry.key() == "msg_during")));
    cx.deactivate_window();
    cx.executor().advance_clock(Duration::from_secs(4));
    assert_eq!(feeds().0, 1, "visible on a second display");
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| feeds() == (0, 0, 0) && there.follows_suggestions(SESSION) == 0);
    assert!(view.read_with(cx, |view, _| view.entries().iter().any(|entry| entry.key() == "msg_during")));
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    until(cx, |_| feeds().0 == 1 && there.follows_suggestions(SESSION) == 1);

    // The connection still belongs to the same computer. A link should reuse its view.
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Library, window, cx));
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(3));
    until(cx, |_| feeds() == (0, 0, 0) && there.follows_suggestions(SESSION) == 0);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session(SESSION, window, cx));
    assert_eq!(workspace.read_with(cx, |w, _| w.conversation().cloned()), Some(view));
    until(cx, |_| feeds().0 == 1 && there.follows_suggestions(SESSION) == 1);
}

#[gpui::test]
fn a_link_to_the_open_session_resumes_its_composer(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_recipes";
    let here = StandIn::at(Replies::Never, NOW);
    let (workspace, composer, cx) = open(cx, here.clone(), SESSION, true);
    until(cx, |_| here.follows_suggestions(SESSION) == 1);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Library, window, cx));
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(3));
    until(cx, |_| here.follows_suggestions(SESSION) == 0);

    workspace.update_in(cx, |workspace, window, cx| workspace.open_session(SESSION, window, cx));
    assert_eq!(workspace.read_with(cx, |w, cx| w.conversation().unwrap().read(cx).composer().clone()), composer);
    until(cx, |_| here.follows_suggestions(SESSION) == 1);
    here.suggest(SESSION, Some(("msg_r1", SHORT)));
    until(cx, |cx| offered(&composer, cx).as_deref() == Some(SHORT));
}

#[gpui::test]
fn a_side_chat_follows_only_while_its_panel_can_be_seen(cx: &mut TestAppContext) {
    use kuvo::{area::Area, panel::Kind};
    const MAIN: &str = "ses_releases";
    const SIDE: &str = "ses_release_side";
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let there = here.peer_box("key_devbox").unwrap();
    there.add_side_chat_example(MAIN, SIDE, NOW - 300_000., false, None);
    let (workspace, _, cx) = open(cx, here, MAIN, true);
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(Some(SIDE.into())), cx));
    let visible = |id| there.follows_suggestions(id) == 1 && there.conversation_feeds(id).1 == 1;
    let hidden = |id| {
        let (_, background, other) = there.conversation_feeds(id);
        background == 0 && other == 0
    };
    until(cx, |_| visible(MAIN) && visible(SIDE));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Settings, window, cx));
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| hidden(MAIN) && hidden(SIDE) && there.conversation_feeds(MAIN).0 == 0);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Sessions, window, cx));
    until(cx, |_| visible(MAIN) && visible(SIDE));

    // In a narrow window the panel is a sheet in front of the conversation.
    cx.simulate_resize(size(px(590.), px(800.)));
    settle(cx);
    assert!(cx.debug_bounds("panel-sheet").is_some());
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| hidden(MAIN) && visible(SIDE));
    workspace.update(cx, |workspace, cx| workspace.toggle_panel(cx));
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| visible(MAIN) && hidden(SIDE));
}

#[gpui::test]
fn a_subagent_transcript_follows_its_visible_tab_and_workspace(cx: &mut TestAppContext) {
    use kuvo::{area::Area, panel::Kind};
    const MAIN: &str = "ses_releases";
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let there = here.peer_box("key_devbox").unwrap();
    there.subagent_of("ses_invoices", MAIN);
    let (workspace, _, cx) = open(cx, here, MAIN, true);
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Subagents, cx));
    settle(cx);
    let tab = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).subagents().unwrap());
    tab.update(cx, |tab, cx| tab.open("ses_invoices", cx));
    let transcripts = || there.conversation_feeds(MAIN).0;
    until(cx, |_| transcripts() == 2);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Settings, window, cx));
    settle(cx);
    assert_eq!(transcripts(), 2, "a quick switch keeps both feeds");
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| transcripts() == 0);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Sessions, window, cx));
    until(cx, |_| transcripts() == 2);
    workspace.update(cx, |workspace, cx| workspace.set_shown(false, cx));
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| transcripts() == 0);
    workspace.update(cx, |workspace, cx| workspace.set_shown(true, cx));
    until(cx, |_| transcripts() == 2);
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::New, cx));
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| transcripts() == 1);
}

#[gpui::test]
fn a_covered_model_picker_releases_and_resumes_its_events(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_releases";
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let there = here.peer_box("key_devbox").unwrap();
    let lines = serde_json::json!({"rest":{"tone":"quiet","title":"Checked {ago}","since":NOW - 300_000.}});
    there.set_look(serde_json::json!({"at":NOW, "agents":{}, "others":lines, "all":lines, "new":[]}));
    let (_workspace, composer, cx) = open(cx, here, SESSION, true);
    let streams = || there.conversation_feeds(SESSION).0;
    until(cx, |_| streams() == 1);
    composer.update_in(cx, |composer, window, cx| composer.open_model_picker(window, cx).unwrap());
    until(cx, |_| streams() == 3); // The conversation and each model source.
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| streams() == 0);
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    until(cx, |_| streams() == 3);
}

#[gpui::test]
fn a_closed_activity_column_releases_its_sections_but_keeps_the_conversation(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_releases";
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let there = here.peer_box("key_devbox").unwrap();
    let (workspace, _, cx) = open(cx, here.clone(), SESSION, true);
    let sections = || here.activity_sections_followed(SESSION) + there.activity_sections_followed(SESSION);
    until(cx, |_| there.follows_suggestions(SESSION) == 1 && there.conversation_feeds(SESSION).1 == 1);
    workspace.update(cx, |workspace, cx| workspace.toggle_activity(cx));
    until(cx, |_| sections() > 0);
    workspace.update(cx, |workspace, cx| workspace.toggle_activity(cx));
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| sections() == 0);
    assert_eq!(there.conversation_feeds(SESSION).0, 1);
    assert_eq!(there.conversation_feeds(SESSION).1, 1);
}

#[gpui::test]
fn a_covered_library_releases_and_resumes_its_list(cx: &mut TestAppContext) {
    let here = StandIn::at(Replies::Never, NOW);
    here.library_sample(true);
    let (workspace, _, cx) = open(cx, here.clone(), "ses_signup", true);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Library, window, cx));
    until(cx, |_| here.follows_library());
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| !here.follows_library());
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    until(cx, |_| here.follows_library());
}

#[gpui::test]
fn a_covered_marketplace_stops_following_changes_until_visible(cx: &mut TestAppContext) {
    use kuvo::area::Area;
    let here = StandIn::at(Replies::Never, NOW);
    here.marketplace_fleet(kuvo::stand_in::marketplace::Layout::Two);
    let (workspace, _, cx) = open(cx, here.clone(), "ses_signup", true);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Marketplace, window, cx));
    until(cx, |_| here.follows_marketplace());
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| !here.follows_marketplace());
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    until(cx, |_| here.follows_marketplace());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Sessions, window, cx));
    until(cx, |_| !here.follows_marketplace());
}

#[gpui::test]
fn a_covered_settings_page_pauses_the_project_choices(cx: &mut TestAppContext) {
    let here = StandIn::at(Replies::Never, NOW);
    let (workspace, _, cx) = open(cx, here.clone(), "ses_signup", true);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/permissions", window, cx));
    until(cx, |_| here.follows_project_choices());
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| !here.follows_project_choices());
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    until(cx, |_| here.follows_project_choices());
}

#[gpui::test]
fn a_covered_import_page_stops_watching_the_run(cx: &mut TestAppContext) {
    let here = StandIn::at(Replies::Never, NOW);
    here.bot_import();
    let (workspace, _, cx) = open(cx, here.clone(), "ses_signup", true);
    workspace.update(cx, |workspace, cx| workspace.import_bots(None, None, cx));
    until(cx, |_| here.follows_bot_import());
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.executor().advance_clock(Duration::from_secs(4));
    until(cx, |_| !here.follows_bot_import());
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    until(cx, |_| here.follows_bot_import());
}

/// A computer from before there were suggestions: none, and not a word about it.
#[gpui::test]
fn an_older_computer_suggests_nothing_and_says_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.without_suggestions();
    let (_, composer, cx) = open(cx, stand_in.clone(), "ses_recipes", true);
    until(cx, |_| stand_in.seen().iter().any(|seen| seen.path.ends_with("ses_recipes/suggestion/events")));
    std::thread::sleep(Duration::from_millis(100));
    settle(cx);
    assert_eq!(offered(&composer, cx), None);
    assert!(cx.debug_bounds("conversation-notices").is_none());
}

#[track_caller]
fn until(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        settle(cx);
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}
