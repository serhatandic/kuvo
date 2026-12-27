//! One project answer from the conversation's real card. The live test is driven from
//! protocol/conformance/agents-project-starts-opencode.test.mjs in a scratch home.
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use kuvo::{
    ask_card::AskCard,
    stand_in::{Replies, StandIn},
};
use kuvo_box::{
    BoxClient,
    local::{LocalServer, Speaker},
};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

mod support;
use support::until;

const FOLDER: &str = "/work/My project";
const ROUTE: &str = "kuvo/project-starts";

fn project(rev: &str) -> Value {
    let entries = (0..9)
        .map(|i| {
            json!({
                "digest":format!("{rev}-{i}"), "kind":"server","name":format!("preview-{i}"),
                "what":format!("node tools/{i}.mjs"),"connects":false,"file":"opencode.json","covers":[],
                "agents":["opencode"],"state":"undecided","asks":true,"new":false
            })
        })
        .collect::<Vec<_>>();
    json!({"folder":FOLDER,"asks":true,"held":true,"followsFurther":false,"agents":[],"entries":entries})
}

fn open<'a>(client: BoxClient, folder: &str, session: &str, cx: &'a mut TestAppContext) -> (Entity<AskCard>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(|_, cx| AskCard::new(client, session.into(), None, cx));
    let card = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(720.), px(640.)));
    card.update(cx, |card, cx| card.follow_project(Some(folder.into()), false, cx));
    until(cx, &card, |cx| cx.debug_bounds("project-allow").is_some());
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.run_until_parked();
    (card, cx)
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let button = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} isn't shown"));
    assert!(button.bottom() <= cx.update(|w, _| w.viewport_size().height));
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn a_mixed_project_names_both_risks_in_the_conversation_and_in_review(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    use kuvo_box::project_starts::Project;

    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let client = BoxClient::new(StandIn::new(Replies::Never));
    let mut setup: Project = serde_json::from_value(project("mixed")).unwrap();
    setup.entries.truncate(2);
    setup.entries[0].kind = "address".into();
    setup.entries[0].what = "https://models.example.org/v1".into();
    for review in [false, true] {
        setup.asks = !review;
        for entry in &mut setup.entries {
            entry.state = if review { "no" } else { "undecided" }.into();
        }
        for kind in ["plugin", "helper", "inline", "hook", "server", "formatter", "shell"] {
            setup.entries[1].kind = kind.into();
            let card = cx.new(|cx| AskCard::new(client.clone(), "ses_mixed".into(), None, cx));
            card.update(cx, |card, cx| {
                if review {
                    card.review_sample(setup.clone(), cx);
                } else {
                    card.take_project(setup.clone(), cx);
                }
                assert!(card.shown().unwrap().shown().title.contains("run"), "{kind}, review={review}");
            });
            let note = setup.mixed_warning().unwrap();
            assert!(note.contains("files") && note.contains("online") && note.contains("sign-in") && note.contains("address"));
        }
    }
    setup.entries[1].kind = "server".into();
    setup.entries[1].what = "https://issues.example.org/tools".into();
    assert!(setup.question().contains("run"), "a program's name can look like an address");
    setup.entries[1].connects = true;
    assert!(!setup.question().contains("run"));
    assert!(setup.mixed_warning().is_none());
    assert!(setup.note().contains("sign-in") && !setup.note().contains("change your files"));
    setup.entries[0].kind = "plugin".into();
    setup.entries[0].new = true;
    assert!(setup.question().contains("run"));
    let note = setup.mixed_warning().unwrap();
    assert!(note.contains("files") && note.contains("Project data") && !note.contains("sign-in"));
}

#[gpui::test]
fn every_command_goes_in_one_answer_and_a_late_click_never_answers_the_replacement(cx: &mut TestAppContext) {
    let mac = StandIn::new(Replies::Never);
    mac.project_starts(project("first"), None);
    let (card, cx) = open(BoxClient::new(mac.clone()), FOLDER, "ses_first", cx);
    assert!(cx.debug_bounds("ask-waits").is_none());
    // Those further down are counted where they can't be seen.
    let line = card.read_with(cx, |card, _| card.shown().unwrap().shown().line.clone().unwrap());
    assert!(line.contains("9 commands"), "{line}");
    let before = card.read_with(cx, |card, _| card.place().shown().unwrap().to_owned());
    mac.project_starts(project("new"), None);
    click(cx, "project-allow");
    until(cx, &card, |cx| {
        cx.debug_bounds("project-allow").is_some() && card.read_with(cx, |card, _| card.place().shown() != Some(&before))
    });
    let sent = mac.seen_at("POST", ROUTE);
    assert_eq!(sent.len(), 1);
    let answers = |revision: &str, answer: &str| json!({"folder":FOLDER,"answers":(0..9).map(|i| json!({"digest":format!("{revision}-{i}"),"answer":answer})).collect::<Vec<_>>()});
    assert_eq!(sent[0].body, Some(answers("first", "yes")));
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    click(cx, "project-off");
    until(cx, &card, |cx| !card.read_with(cx, |card, _| card.is_asking()));
    let sent = mac.seen_at("POST", ROUTE);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].body, Some(answers("new", "no")));
}

#[gpui::test]
fn an_answer_settles_both_sessions_and_failure_and_away_never_drop_the_question(cx: &mut TestAppContext) {
    let mac = StandIn::new(Replies::Never);
    mac.project_starts(project("first"), Some(503));
    let client = BoxClient::new(mac.clone());
    let (card, cx) = open(client.clone(), FOLDER, "ses_here", cx);
    let other = cx.update(|_, cx| {
        use gpui::AppContext as _;
        cx.new(|cx| AskCard::new(client, "ses_second".into(), None, cx))
    });
    other.update(cx, |card, cx| card.follow_project(Some(FOLDER.into()), false, cx));
    until(cx, &other, |cx| other.read_with(cx, |card, _| card.is_asking()));
    card.update(cx, |card, cx| card.on_computer(Some("Studio".into()), Some("Studio is away.".into()), cx));
    cx.run_until_parked();
    click(cx, "project-allow");
    assert!(mac.seen_at("POST", ROUTE).is_empty());
    card.update(cx, |card, cx| card.on_computer(Some("Studio".into()), None, cx));
    cx.run_until_parked();
    click(cx, "project-allow");
    assert!(card.read_with(cx, |card, _| card.is_asking()));
    assert_eq!(mac.seen_at("POST", ROUTE).len(), 1);
    click(cx, "project-allow");
    until(cx, &other, |cx| !other.read_with(cx, |card, _| card.is_asking()));
    assert_eq!(mac.seen_at("POST", ROUTE).len(), 2);
    assert!(!card.read_with(cx, |card, _| card.is_asking()));
}

/// Trying again can't change it: it's the computer's version. A review the person asked for says so.
#[gpui::test]
fn a_computer_too_old_to_say_leaves_no_line_that_never_goes(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let mac = StandIn::new(Replies::Never);
    mac.refuses_project_starts();
    let window = cx.add_window(|_, cx| AskCard::new(BoxClient::new(mac.clone()), "ses_here".into(), None, cx));
    let card = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(720.), px(640.)));
    card.update(cx, |card, cx| card.follow_project(Some(FOLDER.into()), false, cx));
    // (Nothing is drawn, so there's no notice to wait for: the refusal is in soon after it's asked.)
    cx.executor().allow_parking();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.run_until_parked();
    }
    assert!(!mac.seen_at("GET", "kuvo/project-starts/events").is_empty());
    assert!(cx.update(|_, cx| AskCard::project_notice(&card, cx).is_none()));
    card.update(cx, |card, cx| card.follow_project(Some(FOLDER.into()), true, cx));
    until(cx, &card, |cx| cx.update(|_, cx| AskCard::project_notice(&card, cx).is_some()));
}

#[gpui::test]
#[ignore = "only run by the real OpenCode project-starts scenario"]
fn answer_in_the_app(cx: &mut TestAppContext) {
    let get = |name: &str| std::env::var(format!("KUVO_TEST_PROJECT_{name}")).unwrap();
    let client = BoxClient::new(LocalServer::recorded(get("HOME"), Speaker::App, "Project fixture"));
    let (card, cx) = open(client.clone(), &get("FOLDER"), &get("SESSION"), cx);
    click(
        cx,
        match get("ANSWER").as_str() {
            "yes" => "project-allow",
            "no" => "project-off",
            _ => unreachable!(),
        },
    );
    until(cx, &card, |cx| !card.read_with(cx, |card, _| card.is_asking()));
    let receipt = cx.update(|_, cx| AskCard::project_notice(&card, cx).unwrap().words.to_string());
    assert!(receipt.contains("next turn"));
    let Some(kuvo_box::follow::Followed::Now(saved)) = client.follow_project_choices().next_blocking() else {
        panic!("Permissions couldn't read the choice")
    };
    let row = &saved.rows[&get("FOLDER")];
    assert_eq!(row.allowed, get("ANSWER") == "yes");
    assert!(row.digests.len() >= 2);
}

#[gpui::test]
fn the_project_question_shares_the_pager_and_gives_the_keyboard_back_to_the_message_box(cx: &mut TestAppContext) {
    let mac = StandIn::new(Replies::Never);
    mac.project_starts(project("shown"), None);
    mac.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    let (workspace, cx) = workspace(mac.clone(), cx);
    workspace.update_in(cx, |w, window, cx| w.open_read_at_once("ses_limits", window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |w, _| w.conversation().unwrap().clone());
    let card = view.read_with(cx, |view, _| view.asks().clone());
    card.update(cx, |card, cx| card.follow_project(Some(FOLDER.into()), false, cx));
    until(cx, &card, |cx| cx.debug_bounds("ask-after").is_some());
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    click(cx, "ask-after");
    assert!(cx.debug_bounds("project-off").is_some());
    view.update(cx, |view, cx| view.take_asks(Default::default(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("ask-after").is_none());
    assert!(cx.debug_bounds("project-off").is_some());
    assert!(cx.debug_bounds("ask-waits").is_none());
    card.update_in(cx, |card, window, cx| card.open(window, cx));
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.simulate_keystrokes("end enter escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("ask-stack").is_some());
    assert!(mac.seen_at("POST", ROUTE).is_empty());
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-allow").is_some());
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.simulate_keystrokes("tab tab enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    until(cx, &card, |cx| !card.read_with(cx, |card, _| card.is_asking()));
    let sent = mac.seen_at("POST", ROUTE);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].body.as_ref().unwrap()["answers"].as_array().unwrap().iter().all(|row| row["answer"] == "no"));
}

fn workspace(mac: StandIn, cx: &mut TestAppContext) -> (Entity<kuvo::Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Dark, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(mac);
    let window = cx.add_window(move |window, cx| kuvo::Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1120.), px(960.)));
    workspace.update(cx, |w, cx| w.read_at_once(cx));
    cx.run_until_parked();
    (workspace, cx)
}

#[gpui::test]
fn settings_turns_off_the_shown_choice_and_review_asks_before_changing_it(cx: &mut TestAppContext) {
    use kuvo_box::project_starts::{Choices, Saved};
    let mac = StandIn::new(Replies::Never);
    let mut now = project("saved");
    now["asks"] = false.into();
    now["held"] = false.into();
    for entry in now["entries"].as_array_mut().unwrap() {
        entry["state"] = "yes".into();
    }
    mac.project_starts(now, None);
    let (workspace, cx) = workspace(mac.clone(), cx);
    let page = workspace.update_in(cx, |w, window, cx| {
        w.show_setting("yours/permissions", window, cx);
        w.area_view(w.area()).unwrap().read(cx).settings().unwrap().clone()
    });
    let tell = |allowed: bool, unasked: bool, cx: &mut VisualTestContext| {
        let mut choices = Choices::default();
        choices.rows.insert(
            FOLDER.into(),
            Saved {
                project: FOLDER.into(),
                folder: FOLDER.into(),
                name: None,
                allowed,
                unasked,
                digests: (0..9).map(|i| format!("saved-{i}")).collect(),
            },
        );
        page.update(cx, |view, cx| view.show_project_choices(choices, cx));
        cx.run_until_parked();
    };
    tell(true, false, cx);
    click(cx, "project-choice--/work/My project-turn-off");
    let sent = mac.seen_at("POST", ROUTE);
    assert_eq!(sent.len(), 1);
    let replies = sent[0].body.as_ref().unwrap()["answers"].as_array().unwrap();
    assert_eq!(replies.len(), 9);
    assert!(replies.iter().all(|e| e["answer"] == "no"));
    tell(false, false, cx);
    let mut unread = project("saved");
    unread["unread"] = "Couldn’t read your project choices.".into();
    unread["entries"] = json!([]);
    unread["asks"] = false.into();
    mac.project_starts(unread, None);
    click(cx, "project-choice--/work/My project-review");
    until(cx, &page, |cx| cx.debug_bounds("project-review-note-action").is_some());
    mac.project_starts(project("saved"), None);
    click(cx, "project-review-note-action");
    until(cx, &page, |cx| cx.debug_bounds("project-allow").is_some());
    assert_eq!(mac.seen_at("GET", "kuvo/project-starts/events").len(), 2);
    assert_eq!(mac.seen_at("POST", ROUTE).len(), 1);
    // The project changed on disk after Review opened. The replacement must be reviewed,
    // even while the saved choices still describe the old setup.
    mac.project_starts(project("replacement"), None);
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    click(cx, "project-allow");
    assert_eq!(mac.seen_at("POST", ROUTE).len(), 2);
    until(cx, &page, |cx| mac.seen_at("GET", "kuvo/project-starts/events").len() == 3 && cx.debug_bounds("project-allow").is_some());
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    click(cx, "project-allow");
    let sent = mac.seen_at("POST", ROUTE);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2].body.as_ref().unwrap()["answers"][0]["digest"], "replacement-0");
}

#[gpui::test]
fn settings_turns_off_what_full_access_started_unasked(cx: &mut TestAppContext) {
    use kuvo_box::project_starts::{Choices, Saved};
    let mac = StandIn::new(Replies::Never);
    mac.project_starts(project("saved"), None);
    let (workspace, cx) = workspace(mac.clone(), cx);
    let page = workspace.update_in(cx, |w, window, cx| {
        w.show_setting("yours/permissions", window, cx);
        w.area_view(w.area()).unwrap().read(cx).settings().unwrap().clone()
    });
    let saved = Saved { project: FOLDER.into(), folder: FOLDER.into(), name: None, allowed: false, unasked: true, digests: vec!["saved-0".into()] };
    let choices = Choices { rows: [(FOLDER.into(), saved)].into(), ..Choices::default() };
    page.update(cx, |view, cx| view.show_project_choices(choices, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-choice--/work/My project-review").is_none());
    click(cx, "project-choice--/work/My project-turn-off");
    let sent = mac.seen_at("POST", ROUTE);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body.as_ref().unwrap()["answers"], json!([{"digest": "saved-0", "answer": "no"}]));
}

#[gpui::test]
fn opening_a_conversation_follows_only_its_folder_and_leaving_releases_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let mac = StandIn::new(Replies::Never);
    let mut starts = project("work");
    starts["folder"] = "/Users/sam/Projects/website".into();
    mac.project_starts(starts, None);
    let client = BoxClient::new(mac.clone());
    let window = cx.add_window(move |window, cx| kuvo::Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1120.), px(800.)));
    workspace.update_in(cx, |w, window, cx| w.open_session("ses_signup", window, cx));
    until(cx, &workspace, |cx| workspace.read_with(cx, |w, _| w.conversation().is_some()));
    let view = workspace.read_with(cx, |w, _| w.conversation().unwrap().clone());
    let card = view.read_with(cx, |v, _| v.asks().clone());
    until(cx, &card, |cx| cx.debug_bounds("project-off").is_some());
    assert_eq!(mac.seen_at("GET", "kuvo/project-starts/events").len(), 1);
    assert!(mac.seen_at("GET", "kuvo/project-starts/saved/events").is_empty());
    let previous = card.read_with(cx, |card, _| card.place().shown().unwrap().to_owned());
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    let allow = cx.debug_bounds("project-allow").unwrap().center();
    cx.simulate_mouse_down(allow, gpui::MouseButton::Left, Modifiers::default());
    workspace.update_in(cx, |w, window, cx| w.show_setting("yours/permissions", window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-allow").is_none());
    cx.simulate_mouse_up(allow, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(mac.seen_at("POST", ROUTE).is_empty());

    // A quick switch keeps the feed. Once paused, even the retained view
    // must give up the question until it hears the folder's current choices.
    cx.executor().advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    assert!(!card.read_with(cx, |card, _| card.is_asking()));
    let mut replacement = project("changed");
    replacement["folder"] = "/Users/sam/Projects/website".into();
    mac.project_starts(replacement, None);
    workspace.update_in(cx, |w, window, cx| w.open_session("ses_signup", window, cx));
    until(cx, &card, |cx| cx.debug_bounds("project-allow").is_some());
    assert_ne!(card.read_with(cx, |card, _| card.place().shown().unwrap().to_owned()), previous);
    assert_eq!(mac.seen_at("GET", "kuvo/project-starts/events").len(), 2);
    assert!(mac.seen_at("POST", ROUTE).is_empty());
}
