//! The Computers area as someone uses it, against the stand-in box (nothing real is reached): only
//! this Mac; this Mac with a machine at work, a Mac that can't be reached, one on an older Kuvo Code
//! and a machine; a long list; a computer's page and what it says; Add a Computer. Clicks go
//! through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::computers::{ComputersView, Shown};
use kuvo::stand_in::areas::BackupSample;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::{Workspace, held_words};
use kuvo_box::BoxClient;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: impl Transport + 'static) -> (Entity<Workspace>, Entity<ComputersView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(2000.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    // (Your computers are in Settings: this one's Overview.)
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("this", window, cx));
    cx.run_until_parked();
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned())).expect("your computers' view");
    (workspace, page, cx)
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

fn said(page: &Entity<ComputersView>, cx: &mut VisualTestContext, key: &str) -> Option<(String, String)> {
    page.read_with(cx, |page, _| page.said(key))
}

/// Picks `label` in the page's "…" menu.
fn from_menu(cx: &mut VisualTestContext, label: &str) {
    click(cx, "computer-menu");
    click(cx, &format!("menu-item-{label}"));
}

/// What the page's "…" menu offers now, by its labels.
fn menu(page: &Entity<ComputersView>, cx: &mut VisualTestContext) -> Vec<String> {
    page.read_with(cx, |page, _| page.head_menu().into_iter().filter(|action| action.offered()).map(|action| action.label).collect())
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

/// Only this Mac: it's listed, its page says what it runs, and adding a machine is offered.
#[gpui::test]
fn only_this_mac_is_listed_with_a_way_to_add_a_machine(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.computers_alone();
    let (workspace, page, cx) = open(cx, stand_in);
    // Settings lists this Mac alone, and how to add another.
    assert!(shown(cx, "settings-computer-here") && shown(cx, "settings-add-machine"));
    assert!(!shown(cx, "settings-computer-key_devbox"));
    // This Mac's page: what it runs and that something's at work there, which opens your sessions.
    click(cx, "settings-computer-here");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
    assert!(shown(cx, "computer-head-name") && shown(cx, "computer-page") && !shown(cx, "notice-away") && !shown(cx, "notice-older"));
    assert_eq!(said(&page, cx, "computer-head-line"), Some(("macOS 15.1".into(), "1 session at work".into())));
    assert!(!shown(cx, "computer-menu"), "this window's own computer, offered nothing");
    click(cx, "computer-head-work");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Sessions);
}

/// A Linux server's box, asked from this computer: the stand-in, its own row a server's.
struct Server(StandIn);

impl Transport for Server {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let mut answer = self.0.send(request)?;
        if request.method == "GET"
            && request.route() == "kuvo/computers"
            && let Ok(mut said) = serde_json::from_slice::<serde_json::Value>(&answer.body)
        {
            for row in said["computers"].as_array_mut().into_iter().flatten().filter(|row| row["here"] == true) {
                row["kind"] = "machine".into();
                row["system"] = "Ubuntu 24.04".into();
                row["systemType"] = "linux".into();
            }
            answer.body = said.to_string().into_bytes();
        }
        Ok(answer)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.0.open(request, hold)
    }

    fn here(&self) -> bool {
        false
    }

    fn streams(&self) -> bool {
        self.0.streams()
    }

    fn describe(&self) -> String {
        self.0.describe()
    }
}

/// A window showing another computer's box never calls that one by this computer's kind: on a Mac,
/// a Linux server read "This Mac" (#5081).
#[gpui::test]
fn another_computers_window_doesnt_call_it_this_mac_or_this_pc(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let (_workspace, page, cx) = open(cx, Server(stand_in));
    click(cx, "settings-computer-here");
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some("Ubuntu 24.04"));
}

/// A computer being set up asks about its key on its own page, then says each step until it's done.
/// Only the answer is sent: every word drawn is the box's.
#[gpui::test]
fn a_computer_being_set_up_asks_about_its_key_then_says_each_step(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    stand_in.adding_at("devbox", "asking");
    page.update(cx, |page, cx| page.read_adding(cx));
    cx.run_until_parked();
    assert!(shown(cx, "add-question"));
    let tried = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the try");
    let question = tried.question.expect("its question");
    assert_eq!((tried.title.as_str(), question.title.as_str()), ("Adding devbox…", "Is this devbox?"));
    assert_eq!(question.facts[1].value, "SHA256:Vq0bYJx3mD2Wc7PpN1tKfUo9sLhGe5RaZi8XwCnEyTM");
    assert!(shown(cx, "add-answer-cancel") && shown(cx, "add-answer-trust"));
    click(cx, "add-answer-trust");
    assert_eq!(sent(&stand_in, "POST", &format!("kuvo/computers/add/{}/answer", tried.id)), Some(serde_json::json!({ "answer": "trust", "at": question.at })));
    let tried = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the try");
    assert_eq!(tried.steps.iter().map(|step| step.state.as_str()).collect::<Vec<_>>(), ["done", "done", "now", "waiting", "waiting", "waiting"]);
    assert!(!shown(cx, "add-question") && shown(cx, "add-step-engine") && shown(cx, "add-try-cancel"));
    click(cx, "add-try-cancel");
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty());
}

/// Why a computer is behind is said on its page in the box's words (`behindReasons`), over what its
/// own update would say.
#[gpui::test]
fn a_computer_thats_behind_says_why_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_update(serde_json::json!({
        "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_old", "name": "old-mini" }],
        "behindReasons": { "key_old": "It’s downloading 0.9.0, 40% done." },
    }));
    let (_workspace, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_old");
    assert_eq!(said(&page, cx, "notice-behind"), Some(("old-mini has an older Kuvo".into(), "It’s downloading 0.9.0, 40% done.".into())));
}

/// One whose update failed says that it couldn't, why, and offers Try Again.
#[gpui::test]
fn a_computer_that_couldnt_update_says_why_and_tries_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let why = "There isn’t enough room there for the new version. It needs 1.2 GB.";
    stand_in.fleet_update(
        serde_json::json!({ "target": "0.9.0", "stage": "failed", "phase": "done", "done": 1, "updating": 0, "behind": 1, "failed": 1, "dismissed": false, "failures": [], "shown": false }),
        vec![("key_devbox", serde_json::json!({ "current": "0.8.0", "target": "0.9.0", "state": "failed", "canRetry": true, "reason": why, "rolledBackTo": null, "nextRetryAt": null, "failedAt": (NOW - 600_000.) as u64, "line": { "words": why, "brief": "Couldn’t update", "tone": "warning" } }))],
    );
    stand_in.row_says("key_devbox", serde_json::json!({ "compatibility": { "state": "behind", "missing": ["usage.insights"] } }));
    stand_in.setup_update(serde_json::json!({ "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_devbox", "name": "devbox" }], "behindReasons": { "key_devbox": why } }));
    let (_workspace, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_devbox");
    assert_eq!(said(&page, cx, "notice-behind"), Some(("devbox couldn’t update".into(), why.into())));
    assert!(shown(cx, "notice-behind-action"));
}

/// Without them (an older box) the page says that it works, and updates by itself.
#[gpui::test]
fn a_computer_thats_behind_without_a_reason_is_said_to_update_by_itself(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_update(serde_json::json!({ "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_old", "name": "old-mini" }] }));
    let (_workspace, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_old");
    assert_eq!(said(&page, cx, "notice-behind"), Some(("old-mini has an older Kuvo".into(), "It works as before, and updates when its agents are done.".into())));
}

/// An older box says the setup updates for every computer that's only behind: nothing at work is
/// drawn for it on the computer's page.
#[gpui::test]
fn an_older_boxs_guess_that_computers_update_isnt_drawn(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let line = serde_json::json!({ "words": "Getting ready…", "brief": "Getting ready…", "tone": "working", "phase": "getting-ready" });
    stand_in.row_says("key_devbox", serde_json::json!({ "fleetUpdate": { "current": "0.8.0", "target": "0.9.0", "state": "getting-ready", "canRetry": false, "line": line } }));
    let update = serde_json::json!({
        "state": "updating", "version": "0.9.0", "away": [], "behind": [{ "key": "key_devbox", "name": "devbox" }],
        "title": "Updating to Kuvo 0.9.0…", "words": "1 still to switch.", "behindReasons": { "key_devbox": "Getting ready…" },
    });
    stand_in.setup_update(update.clone());
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert_ne!(said(&page, cx, "notice-behind").expect("behind").1, "Getting ready…");
}

/// The stand-in as a box that words its rows: `words` goes over what it lists.
struct Worded(StandIn, fn(&mut serde_json::Value));

impl Transport for Worded {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let mut answer = self.0.send(request)?;
        if request.method == "GET"
            && request.route() == "kuvo/computers"
            && let Ok(mut said) = serde_json::from_slice::<serde_json::Value>(&answer.body)
        {
            (self.1)(&mut said);
            answer.body = said.to_string().into_bytes();
        }
        Ok(answer)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.0.open(request, hold)
    }

    fn here(&self) -> bool {
        self.0.here()
    }

    fn streams(&self) -> bool {
        self.0.streams()
    }

    fn describe(&self) -> String {
        self.0.describe()
    }
}

/// Words no rule of the app's would come to, so what's drawn can only be the box's.
fn worded(list: &mut serde_json::Value) {
    for row in list["computers"].as_array_mut().into_iter().flatten() {
        let key = row["key"].as_str().unwrap_or_default().to_owned();
        row["status"] = match key.as_str() {
            "key_devbox" => serde_json::json!({ "tone": "quiet" }),
            "key_studio" => serde_json::json!({ "tone": "away", "words": "Gone" }),
            // (A tone from a newer box: its words, plain.)
            _ => serde_json::json!({ "tone": "glowing", "words": format!("{key} stands") }),
        };
    }
}

/// How each computer stands is drawn as the box says it, over what the app would work out.
#[gpui::test]
fn the_computers_are_drawn_in_the_boxs_words(cx: &mut TestAppContext) {
    let (_workspace, _page, cx) = open(cx, Worded(StandIn::at(Replies::Never, NOW), worded));
    // Settings' rows: quiet where the box says nothing of it (at work there); else its words.
    assert!(!shown(cx, "settings-computer-key_devbox-standing"));
    assert!(shown(cx, "settings-computer-key_studio-standing") && shown(cx, "settings-computer-key_old-standing"));
}

/// A window showing another computer's box, a Windows one: neither that computer nor one it lists
/// is called the PC you're on.
#[gpui::test]
fn a_windows_computer_elsewhere_isnt_called_the_pc_youre_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let (_workspace, page, cx) = open(cx, Worded(stand_in, |list| {
        for row in list["computers"].as_array_mut().into_iter().flatten().filter(|row| row["here"] == true || row["key"] == "key_devbox") {
            row["kind"] = "machine".into();
            row["systemType"] = "windows".into();
            let line = if row["here"] == true { "Connected · the PC you’re on" } else { "Connected" };
            row["line"] = line.into();
        }
    }));
    for row in ["here", "key_devbox"] {
        click(cx, &format!("settings-computer-{row}"));
        let (line, _) = said(&page, cx, "computer-head-line").expect("its head");
        assert!(!line.contains("you’re on"), "{line}");
    }
}

/// An older computer's card has the box's words for it.
#[gpui::test]
fn an_older_computer_is_said_to_be_in_the_boxs_words(cx: &mut TestAppContext) {
    let (_workspace, page, cx) = open(cx, Worded(StandIn::at(Replies::Never, NOW), |list| {
        for row in list["computers"].as_array_mut().into_iter().flatten().filter(|row| row["key"] == "key_old") {
            row["compatibilityNotice"] = serde_json::json!({ "title": "It’s older", "detail": "What that means." });
        }
    }));
    click(cx, "settings-computer-key_old");
    assert_eq!(said(&page, cx, "notice-behind"), Some(("It’s older".into(), "What that means.".into())));
}

/// Add a Computer's title now, and the line under it.
fn adding(page: &Entity<ComputersView>, cx: &mut VisualTestContext) -> (String, String) {
    page.read_with(cx, |page, _| page.add_words())
}

/// Time passes on the page, and it asks what it asks then.
fn after(page: &Entity<ComputersView>, seconds: f64, cx: &mut VisualTestContext) {
    page.update(cx, |page, cx| page.set_now(NOW + seconds * 1000., cx));
    cx.run_until_parked();
}

fn codes(stand_in: &StandIn) -> usize {
    stand_in.seen_at("POST", "kuvo/computers/add/code").len()
}

/// The computers are read again.
fn listed_again(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

/// One that adds no computers (a member of a setup) says so, with its reason, and makes no code.
#[gpui::test]
fn a_computer_that_adds_none_says_where_to_add_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cannot_add("Add and remove computers from Studio.");
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    assert!(shown(cx, "add-cannot") && !shown(cx, "add-ways") && !shown(cx, "add-again"));
    assert_eq!(adding(&page, cx), ("Computers aren’t added from This Mac".into(), "Add and remove computers from Studio.".into()));
    assert_eq!(codes(&stand_in), 0);
}

/// Add a Computer opens with a code: for a computer with a screen, and for a server's installer,
/// whose command never carries it. The one who uses it is allowed by its number, and its page opens
/// once it's really in the list.
#[gpui::test]
fn a_computer_is_added_with_a_code_and_its_page_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Add a Computer"));
    assert!(shown(cx, "add-with-screen") && shown(cx, "add-server") && shown(cx, "add-code"));
    assert_eq!(codes(&stand_in), 1);
    let (code, _) = stand_in.setup_code_now().expect("a code");
    let copied = |cx: &mut VisualTestContext, button: &str| {
        click(cx, button);
        cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default()
    };
    assert_eq!((code.len(), copied(cx, "add-code-copy")), (14, code.clone()));
    let command = copied(cx, "add-command-copy");
    assert!(command == "curl -fsSL https://kuvo.run/install.sh | sh -s -- --server" && !command.contains(&code));
    assert!(copied(cx, "add-link").starts_with("https://"));
    stand_in.request_setup_approval("lokum");
    after(&page, 2., cx);
    assert!(shown(cx, "add-request") && shown(cx, "add-number") && shown(cx, "add-deny") && !shown(cx, "add-ways") && !shown(cx, "add-join"));
    assert_eq!(adding(&page, cx), ("lokum wants to join".into(), "Linux, from 203.0.113.8. Allow it only if its screen shows this number:".into()));
    click(cx, "add-allow");
    assert_eq!(adding(&page, cx), ("lokum is joining…".into(), "This takes about a minute. You can leave this page.".into()));
    // Another one in the list isn't it.
    stand_in.server_joined("unrelated");
    listed_again(&workspace, cx);
    assert!(shown(cx, "add-joining"));
    stand_in.server_joined("lokum");
    listed_again(&workspace, cx);
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_added_lokum".into()));
    // Opened again, it's ready for the next one.
    click(cx, "settings-add-machine");
    assert!(shown(cx, "add-code") && codes(&stand_in) == 2);
}

/// One that joins while another page shows doesn't take you there.
#[gpui::test]
fn a_computer_that_joins_later_leaves_you_where_you_are(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    stand_in.request_setup_approval("lokum");
    after(&page, 2., cx);
    click(cx, "add-allow");
    click(cx, "settings-computer-here");
    click(cx, "settings-add-machine");
    assert!(shown(cx, "add-joining") && codes(&stand_in) == 1, "still said when you come back");
    // It takes longer than it should: what to look at, and the way to start again.
    after(&page, 200., cx);
    let (title, line) = adding(&page, cx);
    assert!(title == "lokum hasn’t joined yet" && line.starts_with("You allowed it at ") && shown(cx, "add-again"), "{line}");
    click(cx, "settings-computer-here");
    stand_in.server_joined("lokum");
    listed_again(&workspace, cx);
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
    assert!(shown(cx, "settings-computer-key_added_lokum"));
}

/// Not allowed: its code is spent, so the next one needs a new one.
#[gpui::test]
fn a_computer_that_isnt_allowed_wasnt_added(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    stand_in.request_setup_approval("unknown");
    after(&page, 2., cx);
    click(cx, "add-deny");
    assert!(shown(cx, "add-not-added") && !shown(cx, "add-allow") && !shown(cx, "add-code"));
    assert_eq!(adding(&page, cx), ("unknown wasn’t added".into(), "That code no longer works.".into()));
    assert_eq!(codes(&stand_in), 1, "a new one only when it's asked for");
    click(cx, "add-again");
    assert!(shown(cx, "add-code") && codes(&stand_in) == 2);
}

/// Allow that couldn't be sent leaves the choice, with why; one that came too late says so.
#[gpui::test]
fn a_choice_that_isnt_sent_can_be_made_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    stand_in.request_setup_approval("lokum");
    after(&page, 2., cx);
    stand_in.relay_away(true);
    click(cx, "add-allow");
    assert!(shown(cx, "add-request") && shown(cx, "add-problem") && shown(cx, "add-allow"));
    stand_in.relay_away(false);
    click(cx, "add-allow");
    assert!(shown(cx, "add-joining"));
    // The next one's code ends before it's allowed.
    click(cx, "settings-computer-here");
    page.update(cx, |page, cx| page.set_now(NOW + 200_000., cx));
    click(cx, "settings-add-machine");
    click(cx, "add-again");
    stand_in.request_setup_approval("slow");
    after(&page, 202., cx);
    assert!(shown(cx, "add-request"));
    after(&page, 2000., cx);
    assert_eq!(adding(&page, cx), ("slow wasn’t added".into(), "That code no longer works.".into()));
}

/// The code renews itself before it ends, and the one before it works until then: whoever is just
/// typing it is still asked about.
#[gpui::test]
fn the_code_renews_itself_and_the_one_before_it_still_works(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    let first = adding(&page, cx).0;
    after(&page, 12. * 60., cx);
    assert_eq!((codes(&stand_in), adding(&page, cx).0), (1, first.clone()));
    let later = 13. * 60. + 1.;
    stand_in.advance_clock(later * 1000.);
    stand_in.request_setup_approval("typing");
    stand_in.request_waits(true);
    after(&page, later, cx);
    assert_eq!(codes(&stand_in), 2);
    assert_ne!(adding(&page, cx).0, first);
    stand_in.request_waits(false);
    after(&page, later + 2., cx);
    assert_eq!(adding(&page, cx).0, "typing wants to join");
    click(cx, "add-allow");
    assert!(shown(cx, "add-joining"));
}

/// Offline, one more try goes before it's said; the code comes by itself once it's back.
#[gpui::test]
fn offline_a_code_comes_by_itself_once_its_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.relay_away(true);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    let away = ("This Mac seems to be offline".to_owned(), "A code appears here once it’s back.".to_owned());
    after(&page, 2., cx);
    after(&page, 4., cx);
    assert_eq!(adding(&page, cx), away);
    let asked = codes(&stand_in);
    after(&page, 6., cx);
    assert_eq!(codes(&stand_in), asked, "not asked all the time");
    stand_in.relay_away(false);
    after(&page, 20., cx);
    assert!(shown(cx, "add-code"));
    // Away while a code shows: it couldn't be used, and the same one is back with it.
    let code = adding(&page, cx).0;
    stand_in.relay_away(true);
    for seconds in [22., 24., 26.] {
        after(&page, seconds, cx);
    }
    assert_eq!(adding(&page, cx), away);
    stand_in.relay_away(false);
    after(&page, 28., cx);
    assert_eq!(adding(&page, cx).0, code);
}

/// A code that can't be made is said with why, and Try Again asks again; so is a computer whose
/// Kuvo is too old for one.
#[gpui::test]
fn a_code_that_cant_be_made_says_why_and_can_be_tried_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_code_refused(Some("There’s no room on its disk."));
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    assert_eq!(adding(&page, cx), ("This Mac couldn’t make a code".into(), "There’s no room on its disk.".into()));
    stand_in.setup_code_refused(None);
    stand_in.legacy_setup_codes(true);
    click(cx, "add-again");
    assert!(shown(cx, "add-failed") && !shown(cx, "add-code"), "one that nobody could be asked about is never shown");
    stand_in.legacy_setup_codes(false);
    click(cx, "add-again");
    assert!(shown(cx, "add-code") && !shown(cx, "add-failed"));
}

/// This Mac and its other computers: each row says how it stands; a Mac that can't be reached and
/// one on an older Kuvo Code say why on their pages, the older one in the window's held words.
#[gpui::test]
fn a_computer_away_and_one_older_say_why_on_their_pages(cx: &mut TestAppContext) {
    let (workspace, page, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    for row in ["here", "key_devbox", "key_studio", "key_old"] {
        assert!(shown(cx, &format!("settings-computer-{row}")), "{row} in the sidebar");
    }
    // Away says so on its row; the others are quiet.
    assert!(shown(cx, "settings-computer-key_studio-standing") && !shown(cx, "settings-computer-key_devbox-standing"));
    // A machine at work: what it runs, and how much is at work there.
    click(cx, "settings-computer-key_devbox");
    assert!(title(&workspace, cx).is_some());
    assert_eq!(said(&page, cx, "computer-head-line"), Some(("Ubuntu 24.04.1 LTS".into(), "2 sessions at work".into())));
    assert_eq!(menu(&page, cx), ["Rename…", "Remove…"]);
    // Away: since when, what to check and that Kuvo goes on trying, once, with the one way to try now.
    click(cx, "settings-computer-key_studio");
    let settings = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).unwrap().read(cx).settings().unwrap().clone());
    let head = settings.read_with(cx, |view, cx| view.head_said(cx)).expect("its head").words;
    assert!(head.starts_with("Not answering since ") && !head.contains("This is how it was"), "nothing of it was read: {head}");
    assert_eq!(said(&page, cx, "notice-away"), Some(("Check that studio-mini is on and online".into(), "Kuvo keeps trying.".into())));
    assert!(shown(cx, "notice-away-action") && !shown(cx, "settings-stale"), "said once");
    // Older, but with what this app can't do without: used as it is, and says so.
    click(cx, "settings-computer-key_old");
    let (held_title, _) = held_words(Some("old-mini"), false);
    assert_eq!(said(&page, cx, "notice-behind"), Some((held_title, kuvo::workspace::behind_words().to_owned())));
    assert!(!shown(cx, "notice-older"), "never said to wait for its update");
    assert_eq!(said(&page, cx, "computer-head-line").map(|(_, work)| work).as_deref(), Some(""), "an older computer's count isn't claimed");
    // This one again, from the sidebar's first computer.
    click(cx, "settings-computer-here");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
}

/// Messages kept for a computer that's away are counted where it says that Kuvo goes on trying.
#[gpui::test]
fn a_computer_away_says_how_many_messages_wait_for_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.messages_wait(3);
    let (_workspace, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_studio");
    assert_eq!(said(&page, cx, "notice-away").map(|(_, words)| words).as_deref(), Some("Kuvo keeps trying, and 3 messages wait for it."));
}

/// One that said it goes to sleep is asleep, not missing: nothing to check there.
#[gpui::test]
fn a_computer_asleep_asks_for_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.away_asleep(true);
    let (_workspace, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_studio");
    assert!(said(&page, cx, "computer-head-line").is_some_and(|(line, _)| line.starts_with("Asleep since ")));
    assert!(!shown(cx, "notice-away") && !shown(cx, "settings-stale"));
}

/// A computer gone from the list while its page is open says so, rather than what it said before.
#[gpui::test]
fn a_computer_gone_from_the_list_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    stand_in.computers_alone();
    // Read again as Settings opens (where the list isn't followed).
    cx.dispatch_action(kuvo::area::ShowSessions);
    click(cx, "column-settings");
    assert!(shown(cx, "computer-missing"));
    assert_eq!(said(&page, cx, "computer-missing").map(|(words, _)| words).as_deref(), Some("This computer isn’t among yours any more."));
    drop(workspace);
}

/// The list while it can't be read: this window's computer stays, and its page still opens.
#[gpui::test]
fn a_list_that_cant_be_read_keeps_this_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.computers_readable(false);
    let (_workspace, page, cx) = open(cx, stand_in);
    assert!(shown(cx, "settings-computer-here"));
    click(cx, "settings-computer-here");
    assert!(shown(cx, "computer-head-name") && shown(cx, "computer-page"));
    // (What it hasn't said isn't claimed, nor said to be asked for.)
    assert_eq!(said(&page, cx, "computer-head-line").map(|(_, more)| more).as_deref(), Some(""));
}

/// A long list: every computer is in the sidebar's list, and the page scrolls through them all.
#[gpui::test]
fn a_long_list_reaches_its_last_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.more_computers(40);
    let (_workspace, page, cx) = open(cx, stand_in);
    assert!(shown(cx, "settings-computer-here"));
    // Scrolled with the wheel over the sidebar, as a trackpad does, until its end.
    let at = bounds(cx, "settings-computer-here").expect("the sidebar").center();
    for _ in 0..20 {
        cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-400.))), touch_phase: TouchPhase::Moved, ..Default::default() });
        cx.run_until_parked();
    }
    assert!(shown(cx, "settings-computer-key_more_39"));
    click(cx, "settings-computer-key_more_39");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_more_39".into()));
}

/// The "…" menu has what the box offers for each computer: Remove… opens its sheet and has the box
/// remove it. Try Now has the box reach one that's away; a computer that offers nothing has no menu.
#[gpui::test]
fn manage_does_what_the_box_offers_and_asks_first_where_it_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert_eq!(menu(&page, cx), ["Rename…", "Remove…"]);
    // Remove…: its sheet first; Cancel does nothing.
    from_menu(cx, "Remove…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    click(cx, "computers-sheet-cancel");
    assert!(!shown(cx, "computers-sheet") && stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty());
    // Escape closes it too, doing nothing.
    from_menu(cx, "Remove…");
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "computers-sheet") && stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty());
    // Going ahead, the box removes it, and it's gone from your computers, said over them all.
    from_menu(cx, "Remove…");
    click(cx, "computers-sheet-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").len(), 1);
    assert!(!shown(cx, "settings-computer-key_devbox"));
    assert_eq!(said(&page, cx, "removed").map(|(title, _)| title).as_deref(), Some("devbox was removed from your setup"));

    // Try Now, for a Mac that's away: the box reaches for it, and its head says so.
    click(cx, "settings-computer-key_studio");
    assert!(!shown(cx, "computer-menu"), "a Mac is neither renamed nor removed from here");
    click(cx, "notice-away-action");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_studio/connect").len(), 1);
    assert_eq!(said(&page, cx, "computer-head-line").map(|(_, asking)| asking).as_deref(), Some("Asking studio-mini…"));
    assert!(!shown(cx, "notice-away"));

    // Offered nothing (an older Mac): no menu.
    click(cx, "settings-computer-key_old");
    assert!(!shown(cx, "computer-menu"));
}

/// What the box refuses is shown in its words where it was asked (Remove's sheet), and nothing
/// changes.
#[gpui::test]
fn a_refusal_is_shown_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.manage_refused("The Mac that set devbox up isn't answering now (it may be asleep, off or offline), so nothing was changed there. Try again once it's back.");
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    from_menu(cx, "Remove…");
    click(cx, "computers-sheet-go");
    assert_eq!(
        page.read_with(cx, |page, cx| page.sheet_refused(cx).map(str::to_owned)).as_deref(),
        Some("The Mac that set devbox up isn't answering now (it may be asleep, off or offline), so nothing was changed there. Try again once it's back.")
    );
    assert!(shown(cx, "sheet-problem") && shown(cx, "computers-sheet-go"), "still there, to try again");
    click(cx, "computers-sheet-cancel");
    assert_eq!(menu(&page, cx), ["Rename…", "Remove…"], "still there");
    // Another page doesn't carry it.
    click(cx, "settings-computer-key_studio");
    assert!(!shown(cx, "manage-problem"));
}

/// While the old app is open on the Mac that keeps your machines' records, Remove waits and says
/// why, in the box's words, and sends nothing.
#[gpui::test]
fn remove_waits_for_the_old_app_and_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.old_app_open();
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    let remove = page.read_with(cx, |page, _| page.head_menu()).into_iter().find(|action| action.label == "Remove…").expect("it's in the menu");
    assert_eq!(remove.why.as_deref(), Some("Quit the old Kuvo Code app on Stand-in Mac first: it keeps its own list of machines, and would add devbox back."));
    click(cx, "computer-menu");
    assert!(shown(cx, "menu-item-Remove…-description"));
    click(cx, "menu-item-Remove…");
    assert!(!shown(cx, "computers-sheet") && stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty(), "nothing asked, nothing sent");
}

/// An older computer whose Kuvo this box brings up to date: its page says how that stands in the
/// box's words, and Update Now asks first while sessions are at work there.
#[gpui::test]
fn an_older_computer_being_brought_up_to_date_says_how_and_updates_now_on_your_word(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bring_up_to_date("key_old", "waiting", true, 3);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_old");
    assert_eq!(said(&page, cx, "notice-update"), Some(("Kuvo on old-mini hasn’t been free for a day".to_owned(), "It updates once nothing’s at work there, or now with Update Now.".to_owned())));
    assert!(!shown(cx, "notice-older"), "one card, the box's");
    click(cx, "notice-update-action");
    assert_eq!(page.read_with(cx, |page, _| page.confirm_words()).map(|(title, _, _)| title).as_deref(), Some("Update Kuvo on old-mini now?"));
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_old/update").is_empty());
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_old/update").len(), 1);
    assert_eq!(said(&page, cx, "notice-update").map(|(title, _)| title).as_deref(), Some("Updating Kuvo on old-mini…"));
    assert!(!shown(cx, "notice-update-action"), "nothing to press while it runs: how it goes is in the same card");
}

/// This computer's Kuvo waiting for the release its app carries (`computers.update.here`): its
/// page says so in its box's words, and Update Now takes it now, asked first while sessions are
/// at work.
#[gpui::test]
fn this_computers_kuvo_waiting_for_its_release_updates_now_on_your_word(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.own_update_waits("waiting", 1);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    let title = said(&page, cx, "notice-update").map(|(title, _)| title).unwrap_or_default();
    assert!(title.ends_with("updates once your sessions there finish."), "{title}");
    click(cx, "notice-update-action");
    assert!(page.read_with(cx, |page, _| page.confirm_words()).is_some_and(|(title, _, _)| title.starts_with("Update Kuvo on")));
    assert!(stand_in.seen_at("POST", "kuvo/update").is_empty());
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/update").len(), 1);
    assert!(said(&page, cx, "notice-update").is_some_and(|(title, _)| title.starts_with("Updating Kuvo on")));
    assert!(!shown(cx, "notice-update-action"), "nothing to press while it runs");
}

/// A machine that a computer from before can't update by itself: its page says so in its words, and
/// its button opens Add a Computer.
#[gpui::test]
fn an_older_machine_to_set_up_by_hand_opens_add_a_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.needs_set_up_over_ssh("key_devbox");
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert_eq!(said(&page, cx, "notice-update").map(|(title, _)| title).as_deref(), Some("Kuvo on devbox needs an update"));
    click(cx, "notice-update-action");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Add);
    assert!(shown(cx, "add-code"));
}

/// What was sent last to `route`, as its body.
fn sent(stand_in: &StandIn, method: &str, route: &str) -> Option<serde_json::Value> {
    stand_in.seen_at(method, route).last().map(|seen| seen.body.clone().unwrap_or(serde_json::Value::Null))
}

/// Renaming a computer in place: Rename… turns its page's head into the name, all of it picked;
/// what's typed is sent to the box on Save, and the page names it so as the box lists it.
#[gpui::test]
fn renaming_a_computer_edits_its_name_in_place_and_the_box_names_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert!(!shown(cx, "rename-editor"));
    from_menu(cx, "Rename…");
    assert!(shown(cx, "rename-editor") && shown(cx, "rename-save"));
    // The name, picked whole: typing replaces it.
    cx.simulate_input("build-box");
    assert_eq!(page.read_with(cx, |page, cx| page.rename_field().map(|field| field.read(cx).text().to_owned())).as_deref(), Some("build-box"));
    click(cx, "rename-save");
    assert_eq!(sent(&stand_in, "PATCH", "kuvo/computers/key_devbox"), Some(serde_json::json!({ "name": "build-box" })));
    cx.run_until_parked();
    assert!(!shown(cx, "rename-editor"));
    assert_eq!(bounds(cx, "computer-head-name").is_some(), true);
    assert!(page.read_with(cx, |page, _| page.rename_field().is_none()));
}

/// A name another computer has is refused under the field, with what was typed left to edit.
#[gpui::test]
fn a_name_in_use_is_said_at_the_field_and_what_was_typed_stays(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let taken = "Another of your computers is called studio. Choose another name.";
    stand_in.manage_refused(taken);
    let (_, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_devbox");
    from_menu(cx, "Rename…");
    cx.simulate_input("studio");
    click(cx, "rename-save");
    cx.run_until_parked();
    let field = page.read_with(cx, |page, _| page.rename_field()).expect("still being renamed");
    assert_eq!(field.read_with(cx, |field, _| (field.text().to_owned(), field.error().map(ToString::to_string))), ("studio".into(), Some(taken.into())));
    assert!(!shown(cx, "manage-problem"), "said once, at the field");
    // Typing on clears it.
    cx.simulate_input("-2");
    assert_eq!(field.read_with(cx, |field, _| (field.text().to_owned(), field.error().is_none())), ("studio-2".into(), true));
}

/// Cancel leaves the name as it was, and sends nothing.
#[gpui::test]
fn cancelling_a_rename_sends_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    from_menu(cx, "Rename…");
    cx.simulate_input("other");
    click(cx, "rename-cancel");
    assert!(!shown(cx, "rename-editor"));
    assert!(stand_in.seen_at("PATCH", "kuvo/computers/key_devbox").is_empty());
}

/// Remove…: unlink, or unlink and wipe; the box's answer is said over all your computers.
#[gpui::test]
fn removing_a_computer_asks_unlink_or_wipe_and_says_what_the_box_did(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    let (_, page, cx) = open(cx, stand_in.clone());
    // (Tall enough for its Manage under its role.)
    cx.simulate_resize(size(px(1200.), px(2000.)));
    click(cx, "settings-computer-key_devbox");
    from_menu(cx, "Remove…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    assert!(shown(cx, "remove-unlink") && shown(cx, "remove-wipe") && !shown(cx, "remove-offline"));
    click(cx, "remove-wipe");
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/key_devbox/unlink-and-wipe"), Some(serde_json::json!({})));
    assert!(stand_in.seen_at("DELETE", "kuvo/computers/key_devbox").is_empty());
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
    assert_eq!(said(&page, cx, "removed").map(|(title, _)| title).as_deref(), Some("devbox was removed and wiped"));
    assert!(!shown(cx, "settings-computer-key_devbox"));
}

/// The main computer of more, while your setup's read hasn't come (it failed): Remove… still
/// offers what the box allows for it (unlink, or wipe, its role handed over first), never only
/// a wipe as though it were the last.
#[gpui::test]
fn the_main_of_more_is_never_offered_only_a_wipe_while_the_setup_is_unread(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    stand_in.set_first_run(|first_run| first_run.setup_fails = true);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    from_menu(cx, "Remove…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    assert!(shown(cx, "remove-unlink") && shown(cx, "remove-wipe") && shown(cx, "remove-hand-over"));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/key_stand_in/unlink"), Some(serde_json::json!({})));
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_stand_in/unlink-and-wipe").is_empty());
}

/// The last computer, where its Kuvo is from before it described its removal: it's wiped, and the box's reinstall offer goes on to the installer.
#[gpui::test]
fn removing_the_last_computer_wipes_it_and_passes_on_the_reinstall_offer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    stand_in.computers_alone();
    let (workspace, page, cx) = open(cx, stand_in.clone());
    let offered = std::rc::Rc::new(std::cell::Cell::new(false));
    let told = offered.clone();
    let _watch = cx.update(|_, cx| cx.subscribe(&workspace, move |_, event: &kuvo::workspace::Switch, _| {
        if matches!(event, kuvo::workspace::Switch::Reinstall) {
            told.set(true);
        }
    }));
    click(cx, "settings-computer-here");
    from_menu(cx, "Remove…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/key_stand_in/unlink-and-wipe"), Some(serde_json::json!({})));
    assert!(offered.get(), "the reinstall offer reaches the window");
}

/// Remove… on the main computer of more than one: unlinked like any other (not wiped as the last),
/// the box saying who takes its role first, and how it goes after.
#[gpui::test]
fn removing_the_main_computer_hands_its_role_over_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    from_menu(cx, "Remove…");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    assert!(shown(cx, "remove-hand-over") && shown(cx, "remove-unlink"));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/key_stand_in/unlink"), Some(serde_json::json!({})));
    let (title, words) = said(&page, cx, "removed").expect("the box's answer is said");
    assert!(title.starts_with("Removing ") && title.ends_with('…'), "{title}");
    assert!(words.contains("devbox is becoming the main computer"), "{words}");
}

/// Escape closes a sheet, sending nothing.
#[gpui::test]
fn escape_closes_a_sheet(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    let (_, page, cx) = open(cx, stand_in.clone());
    // (Tall enough for its Manage under its role.)
    cx.simulate_resize(size(px(1200.), px(2000.)));
    click(cx, "settings-computer-key_devbox");
    from_menu(cx, "Remove…");
    cx.simulate_keystrokes("escape");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), None);
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty());
}

/// A computer's page opens its settings in Settings (the user's pick, 2026-11-29), read from its
/// own box, never through this Mac.
#[gpui::test]
fn a_computers_settings_open_from_its_page_and_are_read_from_its_own_box(cx: &mut TestAppContext) {
    // Whole tabs are read on their own threads, outside the window's clock.
    fn wait_for_tab(cx: &mut VisualTestContext, ready: impl Fn(&mut VisualTestContext) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !ready(cx) {
            assert!(std::time::Instant::now() < deadline, "waited for devbox's Settings tab");
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
        }
    }

    cx.executor().allow_parking();
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (workspace, _, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1200.), px(2000.)));
    let overview = "kuvo/settings/tabs/overview";
    // (This Mac's own Overview, open first, is read from this Mac.)
    let here = stand_in.seen_at("GET", overview).len();
    click(cx, "settings-computer-key_devbox");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert!(shown(cx, "settings-tabs") && shown(cx, "settings-computer-key_devbox"));
    wait_for_tab(cx, |_| !devbox.seen_at("GET", overview).is_empty());
    assert_eq!(stand_in.seen_at("GET", overview).len(), here, "never through this Mac");
    click(cx, "settings-tab-projects");
    wait_for_tab(cx, |cx| shown(cx, "row-folder-staging"));
    assert_eq!(title(&workspace, cx).as_deref(), Some("devbox · Projects"));
    // The Settings button, from elsewhere, opens Settings as it was left.
    cx.dispatch_action(kuvo::area::ShowSessions);
    click(cx, "column-settings");
    assert!(shown(cx, "row-folder-staging"), "devbox's Projects, as it was left");
}

/// A failed try names the computer it's about (`retryKey`), at an address other than the one the
/// row is listed at: it's said on that computer's page, not as a leftover; Try Again asks that
/// computer again, by its key, and the page follows the new try at its listed address.
#[gpui::test]
fn try_again_on_a_failed_try_asks_the_computer_its_retry_key_names(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.lists_at("key_studio", "studio");
    stand_in.sets_up_again("key_studio");
    stand_in.failed_try("setup", "studio-old", Some("key_studio"));
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty(), "not a leftover of a computer gone");
    click(cx, "settings-computer-key_studio");
    let failed = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the failed try");
    assert_eq!((failed.kind.as_str(), failed.state.as_str()), ("setup", "failed"));
    click(cx, "add-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_studio/setup").len(), 1);
    let now = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the new try");
    assert_eq!((now.state.as_str(), now.title.as_str(), now.destination.as_str()), ("working", "Setting it up again…", "studio"));
}

/// The computer a try's `retryKey` names is the one it's about, even where another is listed at
/// its destination.
#[gpui::test]
fn a_failed_try_is_about_the_computer_its_key_names_not_its_address(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.failed_try("setup", "devbox", Some("key_studio"));
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty());
    click(cx, "settings-computer-key_studio");
    assert_eq!(page.read_with(cx, |page, _| page.tries_drawn()).pop().map(|tried| tried.destination).as_deref(), Some("devbox"));
}

/// An older box names no key on a failed try: it's matched to the computer at its destination,
/// and Try Again asks that computer again.
#[gpui::test]
fn a_failed_try_from_an_older_box_is_matched_by_its_destination(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.sets_up_again("key_devbox");
    stand_in.failed_try("setup", "devbox", None);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty());
    click(cx, "settings-computer-key_devbox");
    let failed = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the failed try");
    assert_eq!(failed.state, "failed");
    click(cx, "add-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_devbox/setup").len(), 1);
    let now = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the new try");
    assert_eq!((now.state.as_str(), now.destination.as_str()), ("working", "devbox"));
}

/// Try Again the box refuses says why on the computer's page, in the box's words.
#[gpui::test]
fn a_refused_try_again_says_why_on_the_computers_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.failed_try("uninstall", "studio", Some("key_studio"));
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_studio");
    click(cx, "add-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_studio/uninstall").len(), 1);
    assert_eq!(said(&page, cx, "manage-problem").map(|(_, words)| words).as_deref(), Some("That isn’t a computer this one set up over SSH."));
}

/// Backups to another computer are retired: a computer's page has no backup row, even where
/// its box is from before and still says one, and the page never asks for it.
#[gpui::test]
fn a_computers_page_has_no_backup_row_even_from_a_computer_that_still_says_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.computers_alone();
    stand_in.set_backup_sample(Some(BackupSample::Failed));
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    assert!(shown(cx, "computer-page"), "its page is drawn");
    assert!(said(&page, cx, "computer-backup").is_none() && !shown(cx, "computer-backup") && !shown(cx, "computer-backup-action"));
    assert!(stand_in.seen_at("GET", "kuvo/box/backups/status").is_empty(), "never asked");
}

/// Join Your Computers takes Add a Computer's place, as the same plain page, and Back brings it back.
/// No new code is made meanwhile.
#[gpui::test]
fn joining_other_computers_opens_from_add_a_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    let card = bounds(cx, "add-ways").expect("the code");
    let head = bounds(cx, "add-title").unwrap();
    click(cx, "add-join-go");
    assert!(shown(cx, "join-request") && !shown(cx, "add-code"));
    let (request, back, title) = (bounds(cx, "join-request").unwrap(), bounds(cx, "join-back").unwrap(), bounds(cx, "join-title").unwrap());
    assert_eq!((request.right(), title.left()), (card.right(), card.left()), "as wide as the page before");
    assert!(title.top() >= head.top() && title.top() <= head.bottom());
    assert!(back.left() < card.left(), "Back's chevron is in line with the words, its room past them");
    after(&page, 14. * 60., cx);
    assert_eq!(codes(&stand_in), 1);
    click(cx, "join-back");
    assert!(shown(cx, "add-title") && !shown(cx, "join-request"));
}

#[gpui::test]
fn desktop_join_requires_a_valid_code_and_confirmed_membership(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-join-go");
    cx.simulate_input("K7QF-2MXD-AB2H");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "join-invalid"));
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("k7qf2mxdab2g");
    cx.run_until_parked();
    click(cx, "join-request");
    // (In capitals and groups, as the other computer shows it, however it's typed.)
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/join").map(|body| body["code"].clone()), Some(serde_json::json!("K7QF-2MXD-AB2G")));
    assert!(shown(cx, "join-waiting"));
    // It goes on while another page shows, and is what Add a Computer opens with.
    let made = codes(&stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("this", window, cx));
    cx.run_until_parked();
    click(cx, "settings-add-machine");
    assert!(shown(cx, "join-waiting"));
    stand_in.desktop_join_state("offline");
    after(&page, 2., cx);
    assert!(shown(cx, "join-check") && !shown(cx, "join-show") && !shown(cx, "join-denied"));
    stand_in.desktop_join_state("approved");
    click(cx, "join-check");
    assert!(shown(cx, "join-approved") && !shown(cx, "join-show"));
    stand_in.desktop_join_state("joined");
    after(&page, 4., cx);
    click(cx, "join-show");
    assert!(!shown(cx, "join-show"));
    assert_eq!(codes(&stand_in), made);
}

/// One that ended is said until it's put away; one that can't join isn't offered it.
#[gpui::test]
fn desktop_join_denied_expired_and_blocked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _, cx) = open(cx, stand_in.clone());
    for state in ["denied", "expired", "blocked", "offline"] {
        stand_in.desktop_join_state(state);
        click(cx, "settings-add-machine");
        if matches!(state, "blocked" | "offline") {
            assert!(shown(cx, "add-code") && !shown(cx, "add-join") && !shown(cx, "join-title"), "{state}");
        } else {
            assert!(shown(cx, &format!("join-{state}")));
            click(cx, "join-retry");
            assert!(shown(cx, "join-request"));
        }
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("this", window, cx));
        cx.run_until_parked();
    }
}
