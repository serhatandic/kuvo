//! The Computers area as someone uses it, against the stand-in box (nothing real is reached): only
//! this Mac; this Mac with a machine at work, a Mac that can't be reached, one on an older Kuvo Code
//! and a machine; a long list; a computer's page and what it says; Add a Computer. Clicks go
//! through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext, px, size};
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
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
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
    // This Mac's page: connected, the Mac you're on, its session at work, which opens; its facts
    // folded under Details.
    click(cx, "settings-computer-here");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
    assert!(shown(cx, "computer-head-name") && shown(cx, "computer-page") && !shown(cx, "notice-away") && !shown(cx, "notice-older"));
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some("Connected · the Mac you’re on"));
    assert!(!shown(cx, "fact-system"), "Details is folded");
    // (Its Kuvo is the one installed, never an older app's version it once said: beta.12 on beta.67.)
    assert_eq!(said(&page, cx, "computer-version").map(|(title, _)| title), Some(format!("Kuvo {}", kuvo::stand_in::areas::HERE_KUVO)));
    click(cx, "computer-details");
    assert_eq!(said(&page, cx, "fact-system").map(|(_, value)| value).as_deref(), Some("macOS 15.1"));
    assert!(said(&page, cx, "fact-version").is_none() && said(&page, cx, "fact-kind").is_none());
    assert!(!shown(cx, "action-remove"), "this window's own computer isn't removed from here");
    assert_eq!(said(&page, cx, "work-ses_limits").map(|(title, _)| title).as_deref(), Some("Plan limits"));
    click(cx, "work-ses_limits");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Sessions);
}

#[gpui::test]
fn overview_groups_the_update_with_details_after_running_here(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_update(serde_json::json!({
        "state": "up-to-date", "version": kuvo::stand_in::areas::HERE_KUVO, "away": [], "behind": []
    }));
    let (_, page, cx) = open(cx, stand_in);
    let update = bounds(cx, "setup-update").unwrap();
    assert!(bounds(cx, "work-ses_limits").unwrap().bottom() < update.top());
    assert_eq!(update.bottom(), bounds(cx, "computer-details").unwrap().top());
    assert_eq!(said(&page, cx, "computer-details").unwrap().1, "macOS 15.1");
    assert!(!shown(cx, "computer-version"));
    click(cx, "settings-computer-key_devbox");
    assert!(!shown(cx, "setup-update"));
    let version = bounds(cx, "computer-version").unwrap();
    assert!(bounds(cx, "running-summary").unwrap().bottom() < version.top());
    assert_eq!(version.bottom(), bounds(cx, "computer-details").unwrap().top());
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
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some("Connected · the computer you’re on"));
}

/// Add a Machine, start to end: reached from the sidebar's row and the page's button; a host the
/// box suggests fills the field; the box asks about the host's key, with its fingerprint; Trust
/// goes on, the copy says how far it's got; done, the machine is one of your computers and its
/// page opens. Only the address and the answer are sent: every word drawn is the box's.
#[gpui::test]
fn adding_a_machine_asks_about_its_key_then_shows_each_step_until_its_one_of_yours(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "add-machine-page") && shown(cx, "add-ways") && shown(cx, "add-way-code") && shown(cx, "add-way-ssh") && !shown(cx, "add-form"));
    assert_eq!(title(&workspace, cx).as_deref(), Some("Add a Computer"));
    click(cx, "add-way-ssh");
    assert!(shown(cx, "add-form") && shown(cx, "add-hosts") && !shown(cx, "add-how"));
    // Nothing typed: nothing to add, and nothing is sent.
    click(cx, "add-machine");
    assert!(stand_in.seen_at("POST", "kuvo/computers/add").is_empty());
    // A host from the box's SSH config, picked.
    click(cx, "add-host-mac-mini");
    assert_eq!(page.read_with(cx, |page, cx| page.typed_host(cx)), "mac-mini");
    assert!(!shown(cx, "add-host-mac-mini"), "what's typed already isn't suggested");
    click(cx, "add-machine");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/add").last().and_then(|seen| seen.body.clone()), Some(serde_json::json!({ "destination": "mac-mini" })));
    // The box asks: its question and the fingerprint, as it says them; the form gives way to the try.
    assert!(shown(cx, "add-question") && !shown(cx, "add-form") && !shown(cx, "add-machine"));
    let tried = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the try");
    assert_eq!(tried.title, "Adding mac-mini…");
    let question = tried.question.expect("its question");
    assert_eq!(question.title, "Is this mac-mini?");
    assert_eq!(question.facts[1].value, "SHA256:Vq0bYJx3mD2Wc7PpN1tKfUo9sLhGe5RaZi8XwCnEyTM");
    assert!(shown(cx, "add-answer-cancel") && shown(cx, "add-answer-trust"));
    click(cx, "add-answer-trust");
    assert_eq!(stand_in.seen_at("POST", &format!("kuvo/computers/add/{}/answer", tried.id)).last().and_then(|seen| seen.body.clone()), Some(serde_json::json!({ "answer": "trust", "at": question.at })));
    // Copying: each step as the box says it stands, the one under way with how far it's got.
    let tried = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the try");
    assert_eq!(tried.steps.iter().map(|step| step.state.as_str()).collect::<Vec<_>>(), ["done", "done", "now", "waiting", "waiting", "waiting"]);
    assert!(!shown(cx, "add-question") && shown(cx, "add-step-engine") && shown(cx, "add-try-cancel"));
    assert!(!shown(cx, "settings-computer-key_added_mac-mini"));
    // Done: it's one of your computers, and Show opens its page, with what the box offers for it.
    stand_in.adding_goes_on();
    page.update(cx, |page, cx| page.read_adding(cx));
    cx.run_until_parked();
    let tried = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the try");
    assert_eq!((tried.state.as_str(), tried.title.as_str()), ("done", "mac-mini is one of your computers"));
    assert!(shown(cx, "add-form"), "the form is back for another");
    click(cx, "add-try-show");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_added_mac-mini".into()));
    assert!(shown(cx, "action-setup") && shown(cx, "action-uninstall"));
    // Uninstall asks first, in the box's words, and then it's gone from your computers.
    click(cx, "action-uninstall-button");
    assert_eq!(page.read_with(cx, |page, _| page.confirm_words()).map(|(title, _, label)| (title, label)), Some(("Uninstall Kuvo Code from mac-mini?".into(), "Uninstall".into())));
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_added_mac-mini/uninstall").len(), 1);
    assert!(shown(cx, "computer-missing"));
    // What became of it is said on this computer's Overview, where its page no longer is.
    click(cx, "settings-computer-here");
    let gone = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the uninstall");
    assert_eq!((gone.kind.as_str(), gone.title.as_str()), ("uninstall", "mac-mini no longer has Kuvo Code running"));
    click(cx, "add-try-dismiss");
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty());
}

/// What can't be added is said in the box's words, where it's asked: an address that isn't one
/// keeps what was typed to mend; a host that can't be reached fails with why, and Try Again asks
/// again; Dismiss forgets it; Cancel on the question stops the try.
#[gpui::test]
fn a_machine_that_cant_be_added_says_why_and_can_be_tried_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Add);
    click(cx, "add-way-ssh");
    click(cx, "add-form");
    cx.simulate_input("host:2222");
    cx.simulate_keystrokes("enter");
    assert_eq!(said(&page, cx, "add-problem").map(|(_, words)| words).as_deref(), Some("Give a host name, or user@host. For a port or an IPv6 address, add a Host for the machine to ~/.ssh/config and give its name."));
    assert_eq!(page.read_with(cx, |page, cx| page.typed_host(cx)), "host:2222");
    // Typing again clears what was said.
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("nowhere.example");
    assert!(!shown(cx, "add-problem"));
    cx.simulate_keystrokes("enter");
    let failed = page.read_with(cx, |page, _| page.tries_drawn()).pop().expect("the try");
    assert_eq!(failed.state, "failed");
    assert!(shown(cx, "add-failure") && shown(cx, "add-form"), "what failed stays, with the form for another");
    assert!(failed.failure.as_ref().is_some_and(|failure| failure.message.starts_with("Couldn’t reach nowhere.example.")));
    click(cx, "add-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/add").len(), 3);
    click(cx, "add-try-dismiss");
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty());
    // Cancel on the box's question stops it: nothing was trusted, and the form is back.
    // (What failed stays typed, to mend; the hosts suggested go with what's typed.)
    assert_eq!(page.read_with(cx, |page, cx| page.typed_host(cx)), "nowhere.example");
    click(cx, "add-form");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("gpu");
    assert!(shown(cx, "add-host-gpu-box") && !shown(cx, "add-host-mac-mini"));
    click(cx, "add-host-gpu-box");
    click(cx, "add-machine");
    click(cx, "add-answer-cancel");
    assert!(page.read_with(cx, |page, _| page.tries_drawn()).is_empty() && shown(cx, "add-form"));
    click(cx, "add-cancel");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
}

/// The setup's one update, in the box's words (`setupUpdate.reason`, `behindReasons`): the header
/// line says its reason and the behind card its computer's, as given, over what each computer's
/// own update would say.
#[gpui::test]
fn the_update_says_the_boxs_reasons_in_its_line_and_the_behind_card(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_update(serde_json::json!({
        "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_old", "name": "old-mini" }],
        "reason": "Waiting for old-mini to finish getting 0.9.0.",
        "behindReasons": { "key_old": "It’s downloading 0.9.0, 40% done." },
    }));
    let (_workspace, page, cx) = open(cx, stand_in);
    assert_eq!(said(&page, cx, "setup-update").map(|(_, words)| words).as_deref(), Some("Waiting for old-mini to finish getting 0.9.0."));
    click(cx, "settings-computer-key_old");
    assert_eq!(said(&page, cx, "notice-behind").map(|(_, words)| words).as_deref(), Some("It’s downloading 0.9.0, 40% done."));
}

/// Without them (an older box) the page words it as before.
#[gpui::test]
fn without_the_boxs_reasons_the_update_is_worded_as_before(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_update(serde_json::json!({ "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_old", "name": "old-mini" }] }));
    let (_workspace, page, cx) = open(cx, stand_in);
    let words = said(&page, cx, "setup-update").map(|(_, words)| words).unwrap_or_default();
    assert!(words.contains("old-mini") && words.contains("older version"), "{words}");
}

/// An older box says the setup updates for every computer that's only behind: nothing at work is
/// drawn for it, in the summary or on the computer's page.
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
    let (title, words) = said(&page, cx, "setup-update").expect("it's still said to be behind");
    assert!(!shown(cx, "setup-update-spin") && title != update["title"] && words.contains("devbox"), "{title}: {words}");
    click(cx, "settings-computer-key_devbox");
    assert_ne!(said(&page, cx, "notice-behind").expect("behind").1, "Getting ready…");
}

/// A box that names the computers under way is drawn at its word.
#[gpui::test]
fn the_summary_spins_only_while_the_box_names_a_computer_updating(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = serde_json::json!([{ "key": "key_devbox", "name": "devbox" }]);
    let update = |state: &str, updating: serde_json::Value| serde_json::json!({
        "state": state, "version": "0.9.0", "away": [], "behind": devbox, "updating": updating, "title": "The update’s title", "words": "The update’s words.",
    });
    stand_in.setup_update(update("updating", devbox.clone()));
    let (_workspace, _page, cx) = open(cx, stand_in);
    assert!(shown(cx, "setup-update") && shown(cx, "setup-update-spin"));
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
    list["setupUpdate"] = serde_json::json!({ "state": "ready", "version": "0.9.0", "away": [], "behind": [{ "key": "key_old", "name": "old-mini" }], "title": "The update’s title", "words": "The update’s words." });
    for row in list["computers"].as_array_mut().into_iter().flatten() {
        let key = row["key"].as_str().unwrap_or_default().to_owned();
        row["status"] = match key.as_str() {
            "key_devbox" => serde_json::json!({ "tone": "quiet" }),
            "key_studio" => serde_json::json!({ "tone": "away", "words": "Gone" }),
            // (A tone from a newer box: its words, plain.)
            _ => serde_json::json!({ "tone": "glowing", "words": format!("{key} stands") }),
        };
        row["line"] = format!("{key}’s line").into();
        if key == "key_old" {
            row["compatibilityNotice"] = serde_json::json!({ "title": "It’s older", "detail": "What that means." });
            // (Reached, and by this app's own rule it couldn't be: its Kuvo doesn't list a handover.)
            row["makeMain"] = serde_json::json!({ "label": "Lead From Here" });
        }
    }
}

/// Where the update stands, how each computer stands, what's said of an older one and who can be
/// made main are drawn as the box says them, over what the app would work out.
#[gpui::test]
fn the_computers_are_drawn_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    let (workspace, page, cx) = open(cx, Worded(stand_in.clone(), worded));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(said(&page, cx, "setup-update"), Some(("The update’s title".into(), "The update’s words.".into())));
    // Settings' rows: quiet where the box says nothing of it (at work there); else its words.
    assert!(!shown(cx, "settings-computer-key_devbox-standing"));
    assert!(shown(cx, "settings-computer-key_studio-standing") && shown(cx, "settings-computer-key_old-standing"));
    // devbox answers a handover, but the box doesn't offer it: not offered here either.
    click(cx, "settings-computer-key_devbox");
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some("key_devbox’s line"));
    assert!(!shown(cx, "role-main-button"));
    // The one it does offer is the one the sheet has, and hands over to as before.
    click(cx, "settings-computer-key_old");
    click(cx, "role-main-button");
    assert!(shown(cx, "sheet-candidate-key_old") && !shown(cx, "sheet-candidate-key_devbox") && !shown(cx, "sheet-candidate-key_studio"));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/setup/handover"), Some(serde_json::json!({ "primary": "key_old", "epoch": 3 })));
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
    click(cx, "settings-computer-here");
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some("Connected · the computer you’re on"));
    click(cx, "settings-computer-key_devbox");
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some("Connected"));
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

/// A box that doesn't add computers (a member of a setup) says so in its words: the field takes
/// no typing, and nothing is sent.
#[gpui::test]
fn a_box_that_doesnt_add_machines_says_where_to_add_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cannot_add("Add and remove computers from Studio.");
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert_eq!(said(&page, cx, "add-cannot"), Some(("Computers aren’t added from This Mac".into(), "Add and remove computers from Studio.".into())));
    assert!(!shown(cx, "add-hosts"));
    click(cx, "add-way-ssh");
    assert!(!shown(cx, "add-hosts"));
    click(cx, "add-form");
    cx.simulate_input("studio");
    assert_eq!(page.read_with(cx, |page, cx| page.typed_host(cx)), "");
    click(cx, "add-machine");
    assert!(stand_in.seen_at("POST", "kuvo/computers/add").is_empty());
    assert!(stand_in.seen_at("POST", "kuvo/computers/add/code").is_empty(), "no code is asked for when it can't add");
}

/// Add a Computer with a setup code: the main computer makes a short-lived, single-use code; the
/// page shows the one-line install command (which never carries the code) and the code, each with
/// Copy, waits with its expiry, and says when the server joins; the new computer is in the list.
#[gpui::test]
fn adding_by_setup_code_shows_the_command_and_code_then_updates_when_the_server_joins(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "add-way-code") && shown(cx, "add-way-ssh"));
    assert!(shown(cx, "setup-code-ready") && shown(cx, "setup-code-command-copy") && shown(cx, "setup-code-value-copy") && shown(cx, "setup-code-status"));
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/add/code").len(), 1);
    let (code, expires) = stand_in.setup_code_now().expect("the box made a setup code");
    assert_eq!(expires, NOW + 15.0 * 60_000.0);
    // The command reads the code from stdin; it never carries it as an argument.
    click(cx, "setup-code-command-copy");
    let command = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert_eq!(command, "curl -fsSL https://kuvo.run/install.sh | sh -s -- --server");
    assert!(!command.contains(&code));
    click(cx, "setup-code-value-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(code.as_str()));
    assert!(code.len() == 14 && !shown(cx, "setup-code-long"));
    stand_in.request_setup_approval("lokum");
    page.update(cx, |page, cx| page.set_now(NOW + 2000., cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-request") && shown(cx, "setup-code-deny"));
    assert!(!shown(cx, "setup-code-value-copy") && !shown(cx, "setup-code-command-copy") && !shown(cx, "setup-code-long"));
    click(cx, "setup-code-approve");
    assert!(shown(cx, "setup-code-approved") && !shown(cx, "setup-code-joined"));
    stand_in.server_joined("unrelated");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "setup-code-joined"));
    // The server joins: the page says so, stops showing the code, and the computer is listed.
    stand_in.server_joined("lokum");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-joined") && !shown(cx, "setup-code-ready") && !shown(cx, "setup-code-value-copy") && !shown(cx, "setup-code-command-copy"));
    assert!(shown(cx, "settings-computer-key_added_lokum"));
    click(cx, "add-code-show");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_added_lokum".into()));
}

#[gpui::test]
fn denying_a_setup_code_hides_the_request_and_spent_code(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    stand_in.request_setup_approval("unknown");
    page.update(cx, |page, cx| page.set_now(NOW + 2000., cx));
    cx.run_until_parked();
    click(cx, "setup-code-deny");
    assert!(shown(cx, "setup-code-denied"));
    assert!(!shown(cx, "setup-code-approve") && !shown(cx, "setup-code-value-copy"));
}

#[gpui::test]
fn a_setup_code_without_an_approval_ticket_is_never_offered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.legacy_setup_codes(true);
    let (_, _, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "setup-code-unavailable"));
    assert!(!shown(cx, "setup-code-value-copy") && !shown(cx, "setup-code-long"));
    stand_in.legacy_setup_codes(false);
    click(cx, "setup-code-unavailable-action");
    assert!(shown(cx, "setup-code-value-copy") && !shown(cx, "setup-code-long"));
}

/// A setup code that ran out says so, hides what can't be used again, and can be made afresh.
#[gpui::test]
fn an_expired_setup_code_says_so_and_can_be_made_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "setup-code-ready") && !shown(cx, "setup-code-expired"));
    let first = stand_in.setup_code_now().unwrap().0;
    let later = NOW + 15.0 * 60_000.0 + 1000.0;
    workspace.update_in(cx, |workspace, _, cx| workspace.set_now(later, cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-expired") && !shown(cx, "setup-code-ready") && !shown(cx, "setup-code-value-copy") && !shown(cx, "setup-code-command-copy"));
    stand_in.advance_clock(later - NOW);
    click(cx, "setup-code-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/add/code").len(), 2);
    assert!(shown(cx, "setup-code-ready") && !shown(cx, "setup-code-expired"));
    assert_ne!(stand_in.setup_code_now().unwrap().0, first);
}

/// A fleet update doesn't pin the setup-code clock: after one while the code is live, time
/// passing still moves the countdown to Expired.
#[gpui::test]
fn the_setup_code_countdown_reaches_expired_after_a_fleet_update(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "setup-code-ready") && !shown(cx, "setup-code-expired"));
    page.update(cx, |page, cx| page.set_fleet(std::collections::HashMap::new(), cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-ready"));
    let later = NOW + 15.0 * 60_000.0 + 1000.0;
    workspace.update_in(cx, |workspace, _, cx| workspace.set_now(later, cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-expired") && !shown(cx, "setup-code-ready") && !shown(cx, "setup-code-value-copy"));
}

/// An Add update arriving while the joined screen shows keeps it, and doesn't make a new code.
#[gpui::test]
fn an_add_update_after_setup_code_approval_keeps_the_joined_screen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "setup-code-ready"));
    stand_in.request_setup_approval("lokum");
    page.update(cx, |page, cx| page.set_now(NOW + 2000., cx));
    cx.run_until_parked();
    click(cx, "setup-code-approve");
    stand_in.server_joined("lokum");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-joined") && !shown(cx, "setup-code-ready"));
    // Another add try changes what `kuvo/computers/add` and its events say.
    stand_in.adding_at("nowhere.example", "asking");
    page.update(cx, |page, cx| page.read_adding(cx));
    cx.run_until_parked();
    assert!(shown(cx, "setup-code-joined") && !shown(cx, "setup-code-ready"));
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/add/code").len(), 1, "no new code is made while joined");
}

/// A setup code the main computer won't make is said in its words, and Try Again asks again.
#[gpui::test]
fn a_setup_code_that_cant_be_made_says_why_and_can_be_tried_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_code_refused(Some("This computer can't reach your relay yet."));
    let (_workspace, _page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "add-another");
    assert!(shown(cx, "setup-code-error") && !shown(cx, "setup-code-ready"));
    stand_in.setup_code_refused(None);
    click(cx, "setup-code-error-action");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/add/code").len(), 2);
    assert!(shown(cx, "setup-code-ready") && !shown(cx, "setup-code-error"));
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
    // A machine at work: connected, each session at work a row that opens it, named in the title
    // bar's one place.
    click(cx, "settings-computer-key_devbox");
    assert!(title(&workspace, cx).is_some());
    assert_eq!(said(&page, cx, "work-ses_dev_1"), Some(("Migrate the billing tables".into(), "Claude Code · 4m".into())));
    assert!(!shown(cx, "at-work-elsewhere"), "never sent to a menu that isn't there");
    // (How it's reached isn't said: every app request goes through the relay, #5067.)
    click(cx, "computer-details");
    assert!(said(&page, cx, "fact-reached").is_none());
    assert!(shown(cx, "action-remove") && !shown(cx, "action-reconnect"));
    // Away: when it was last heard from, why in the box's words once, and what waits for it.
    click(cx, "settings-computer-key_studio");
    // (#994: the line under the head says it's offline and since when; the head doesn't again.)
    assert_eq!(said(&page, cx, "computer-head-line").map(|(line, _)| line).as_deref(), Some(""));
    // (#994) The box's quiet line under its head, with Try Again, in place of a card.
    assert!(said(&page, cx, "computer-stale").is_some_and(|(words, _)| words.starts_with("studio-mini is offline · showing data from ") && words.ends_with(" · changes aren’t available while it’s offline")));
    assert!(!shown(cx, "notice-away"));
    assert_eq!(said(&page, cx, "work-ses_scout"), Some(("Scout".into(), "Watches CI · waiting 2h".into())));
    assert!(!shown(cx, "fact-at-work") && !shown(cx, "at-work-none"));
    // Try Again is the line's own button.
    assert!(shown(cx, "computer-stale-retry") && !shown(cx, "action-reconnect"));
    // Older, but with what this app can't do without: used as it is, and says so.
    click(cx, "settings-computer-key_old");
    let (held_title, _) = held_words(Some("old-mini"), false);
    assert_eq!(said(&page, cx, "notice-behind"), Some((held_title, kuvo::workspace::behind_words().to_owned())));
    assert!(!shown(cx, "notice-older"), "never said to wait for its update");
    assert_eq!(said(&page, cx, "fact-version"), None, "no version said per computer");
    assert!(!shown(cx, "at-work-none"), "an older computer's count isn't claimed");
    // This one again, from the sidebar's first computer.
    click(cx, "settings-computer-here");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::This);
}

/// A computer gone from the list while its page is open says so, rather than what it said before.
#[gpui::test]
fn a_computer_gone_from_the_list_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    stand_in.computers_alone();
    // Read again as Settings opens (where the list isn't followed).
    click(cx, "rail-sessions");
    click(cx, "rail-settings");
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
    // (What it hasn't said isn't drawn as "Not said yet".)
    assert_eq!(said(&page, cx, "fact-version"), None);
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

/// Manage offers what the box offers for each computer, in its words: Remove… opens its sheet and
/// has the box remove it; Connect has the box reach one that's away; a computer that offers
/// nothing has no Manage at all.
#[gpui::test]
fn manage_does_what_the_box_offers_and_asks_first_where_it_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert!(shown(cx, "action-rename") && shown(cx, "action-remove") && !shown(cx, "action-reconnect"));
    // Remove…: its sheet first; Cancel does nothing.
    click(cx, "action-remove-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    click(cx, "computers-sheet-cancel");
    assert!(!shown(cx, "computers-sheet") && stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty());
    // Escape closes it too, doing nothing.
    click(cx, "action-remove-button");
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "computers-sheet") && stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty());
    // Going ahead, the box removes it, and it's gone from your computers, said over them all.
    click(cx, "action-remove-button");
    click(cx, "computers-sheet-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").len(), 1);
    assert!(!shown(cx, "settings-computer-key_devbox"));
    assert_eq!(said(&page, cx, "removed").map(|(title, _)| title).as_deref(), Some("devbox was removed from your setup"));

    // Connect, for a Mac that's away: the box reaches it, and it's being connected to.
    click(cx, "settings-computer-key_studio");
    assert!(shown(cx, "computer-stale-retry") && !shown(cx, "action-remove") && !shown(cx, "action-rename"), "a Mac is neither renamed nor removed from here");
    click(cx, "computer-stale-retry");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_studio/connect").len(), 1);
    assert!(shown(cx, "notice-connecting") && !shown(cx, "action-reconnect"));

    // Offered nothing (an older Mac): no Manage; and what it never said of what's at work isn't
    // drawn.
    click(cx, "settings-computer-key_old");
    assert!(!shown(cx, "action-rename") && !shown(cx, "action-remove") && !shown(cx, "action-reconnect"));
    assert!(!shown(cx, "fact-at-work") && !shown(cx, "at-work-none"));
}

/// What the box refuses is shown in its words where it was asked (Remove's sheet), and nothing
/// changes.
#[gpui::test]
fn a_refusal_is_shown_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.manage_refused("The Mac that set devbox up isn't answering now (it may be asleep, off or offline), so nothing was changed there. Try again once it's back.");
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    click(cx, "action-remove-button");
    click(cx, "computers-sheet-go");
    assert_eq!(
        page.read_with(cx, |page, cx| page.sheet_refused(cx).map(str::to_owned)).as_deref(),
        Some("The Mac that set devbox up isn't answering now (it may be asleep, off or offline), so nothing was changed there. Try again once it's back.")
    );
    assert!(shown(cx, "sheet-problem") && shown(cx, "computers-sheet-go"), "still there, to try again");
    click(cx, "computers-sheet-cancel");
    assert!(shown(cx, "action-remove-button"), "still there");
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
    assert!(shown(cx, "action-remove"));
    assert_eq!(
        said(&page, cx, "manage-why").map(|(words, _)| words).as_deref(),
        Some("Quit the old Kuvo Code app on Stand-in Mac first: it keeps its own list of machines, and would add devbox back.")
    );
    click(cx, "action-remove-button");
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
    // Update Now is the card's own button, not a row of Manage's too.
    assert!(!shown(cx, "action-update"));
    click(cx, "notice-update-action");
    assert_eq!(page.read_with(cx, |page, _| page.confirm_words()).map(|(title, _, _)| title).as_deref(), Some("Update Kuvo on old-mini now?"));
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_old/update").is_empty());
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_old/update").len(), 1);
    assert_eq!(said(&page, cx, "notice-update").map(|(title, _)| title).as_deref(), Some("Updating Kuvo on old-mini…"));
    assert!(!shown(cx, "notice-update-action") && !shown(cx, "action-update"), "nothing to press while it runs: how it goes is in the same card");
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
    assert!(!shown(cx, "notice-update-action") && !shown(cx, "action-update-here"), "nothing to press while it runs");
}

/// An older machine this box didn't set up over SSH: its page says so in the box's words, and its
/// button opens Add a Machine at its address, adding nothing until you say.
#[gpui::test]
fn an_older_machine_to_set_up_over_ssh_opens_add_a_machine_at_its_address(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.needs_set_up_over_ssh("key_devbox");
    let (_workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    assert_eq!(said(&page, cx, "notice-update").map(|(title, _)| title).as_deref(), Some("Kuvo on devbox needs an update"));
    click(cx, "notice-update-action");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), kuvo::computers::Shown::Add);
    assert_eq!(page.read_with(cx, |page, cx| page.typed_host(cx)), "devbox");
    assert!(shown(cx, "add-form"));
    assert!(stand_in.seen_at("POST", "kuvo/computers/add").is_empty());
    click(cx, "settings-computer-here");
    click(cx, "settings-add-machine");
    assert!(shown(cx, "add-another") && shown(cx, "join-this"));
    assert!(stand_in.setup_code_now().is_none());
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
    assert!(shown(cx, "action-rename-button") && !shown(cx, "rename-editor"));
    click(cx, "action-rename-button");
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

/// Cancel leaves the name as it was, and sends nothing.
#[gpui::test]
fn cancelling_a_rename_sends_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    click(cx, "action-rename-button");
    cx.simulate_input("other");
    click(cx, "rename-cancel");
    assert!(!shown(cx, "rename-editor"));
    assert!(stand_in.seen_at("PATCH", "kuvo/computers/key_devbox").is_empty());
}

/// Who leads your setup, over all your computers; Change… offers only the computers that can
/// take it (reached, and their Kuvo answers a handover: studio-mini is away, old-mini older), and
/// hands it to the one picked, at the setup's epoch.
#[gpui::test]
fn the_main_computer_is_handed_over_to_one_that_can_take_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    // Main is a quiet Make Main on a computer's page, not a block over all of them.
    assert!(!shown(cx, "setup-roles"));
    click(cx, "settings-computer-key_devbox");
    click(cx, "role-main-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("handover"));
    assert!(shown(cx, "sheet-candidate-key_devbox"));
    assert!(!shown(cx, "sheet-candidate-key_studio"), "one that's away isn't offered");
    assert!(!shown(cx, "sheet-candidate-key_old"), "one whose Kuvo doesn't answer a handover isn't offered");
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/setup/handover"), Some(serde_json::json!({ "primary": "key_devbox", "epoch": 3 })));
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), None);
    // devbox leads now: its Details say so, and it's no longer offered.
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    click(cx, "settings-computer-key_devbox");
    click(cx, "computer-details");
    assert_eq!(said(&page, cx, "fact-main").map(|(_, value)| value).as_deref(), Some("devbox"));
    assert!(!shown(cx, "role-main-button"));
}

/// A box that doesn't say who leads (no `kuvo/setup` setup) draws no roles and no way to change
/// them: nothing that leads nowhere.
#[gpui::test]
fn no_roles_are_drawn_where_the_box_isnt_in_a_setup(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = open(cx, stand_in);
    assert!(!shown(cx, "setup-roles"));
    click(cx, "settings-computer-key_devbox");
    assert!(!shown(cx, "role-main"));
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
    click(cx, "action-remove-button");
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
/// "Wipe This Computer" as though it were the last.
#[gpui::test]
fn the_main_of_more_is_never_offered_only_a_wipe_while_the_setup_is_unread(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    stand_in.set_first_run(|first_run| first_run.setup_fails = true);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    click(cx, "action-remove-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove"));
    assert!(shown(cx, "remove-unlink") && shown(cx, "remove-wipe") && shown(cx, "remove-hand-over"));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/key_stand_in/unlink"), Some(serde_json::json!({})));
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_stand_in/unlink-and-wipe").is_empty());
}

/// The last computer: it's wiped, and the box's reinstall offer goes on to the installer.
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
    click(cx, "action-remove-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove-last"));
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
    click(cx, "action-remove-button");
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
    click(cx, "action-remove-button");
    cx.simulate_keystrokes("escape");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), None);
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink").is_empty());
}

/// The relay lease picks the main computer, so no computer is a standby: Setup roles shows the
/// main computer alone, with Change…, and no computer's page shows or offers a standby, even where
/// an older box still names one.
#[gpui::test]
fn no_standby_is_shown_or_chosen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    stand_in.names_a_standby("key_devbox");
    stand_in.more_computers(3);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "roles-standby") && !shown(cx, "roles-standby-button"));
    // (Tall enough for its role under its head.)
    cx.simulate_resize(size(px(1200.), px(2000.)));
    click(cx, "settings-computer-key_devbox");
    assert!(!shown(cx, "role-standby") && !shown(cx, "role-standby-button") && !shown(cx, "role-chip-standby"));
    assert!(shown(cx, "role-main-button"), "devbox can be made the main computer");
    click(cx, "role-main-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("handover"));
    assert!(stand_in.seen_at("POST", "kuvo/setup/standby").is_empty());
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
    let stand_in = StandIn::at(Replies::Never, NOW);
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
    click(cx, "settings-tab-browser");
    wait_for_tab(cx, |cx| shown(cx, "row-never-staging.example"));
    assert_eq!(title(&workspace, cx).as_deref(), Some("devbox · Browser"));
    // The Settings button, from elsewhere, opens Settings as it was left.
    click(cx, "rail-sessions");
    click(cx, "rail-settings");
    assert!(shown(cx, "row-never-staging.example"), "devbox's Browser, as it was left");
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

#[gpui::test]
fn desktop_join_opens_without_making_a_code(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    assert!(stand_in.setup_code_now().is_none());
    click(cx, "join-this");
    assert!(shown(cx, "join-request"));
    click(cx, "join-back");
    assert!(shown(cx, "add-another"));
}

/// 12-21: from its second step on it was a raised card in the middle of the page.
#[gpui::test]
fn joining_from_settings_stays_the_plain_page_it_starts_as(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    let page = bounds(cx, "other").expect("the first choice");
    click(cx, "join-this");
    let request = bounds(cx, "join-request").unwrap();
    assert_eq!(request.right(), page.right(), "as wide as the step before");
    let back = bounds(cx, "join-back").unwrap();
    assert!(back.left() < page.left(), "Back's chevron is in line with the words, its room past them");
    // Its first line is where the first step's was.
    let title = bounds(cx, "join-title").unwrap().top();
    click(cx, "join-back");
    assert_eq!(bounds(cx, "join-title").unwrap().top(), title);
}

#[gpui::test]
fn desktop_join_requires_a_valid_code_and_confirmed_membership(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-add-machine");
    click(cx, "join-this");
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
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("this", window, cx));
    cx.run_until_parked();
    click(cx, "settings-add-machine");
    assert!(shown(cx, "join-waiting"));
    stand_in.desktop_join_state("offline");
    page.update(cx, |page,cx| page.set_now(NOW + 2000.,cx));
    cx.run_until_parked();
    assert!(shown(cx,"join-check") && !shown(cx,"join-show") && !shown(cx,"join-denied"));
    stand_in.desktop_join_state("approved");
    click(cx, "join-check");
    assert!(shown(cx,"join-approved") && !shown(cx,"join-show"));
    stand_in.desktop_join_state("joined");
    page.update(cx, |page,cx| page.set_now(NOW + 4000.,cx));
    cx.run_until_parked();
    click(cx, "join-show");
    assert!(!shown(cx,"join-show"));
    assert!(stand_in.setup_code_now().is_none());
}

#[gpui::test]
fn desktop_join_denied_expired_and_blocked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _, cx) = open(cx, stand_in.clone());
    for state in ["denied","expired","blocked"] {
        stand_in.desktop_join_state(state);
        click(cx, "settings-add-machine");
        if state == "blocked" {
            click(cx, "join-this");
            assert!(!shown(cx, "join-request"));
        } else {
            assert!(shown(cx, &format!("join-{state}")));
            click(cx, "join-retry");
            assert!(shown(cx,"join-request"));
        }
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("this", window, cx));
        cx.run_until_parked();
    }
}
