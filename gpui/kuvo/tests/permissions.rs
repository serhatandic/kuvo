//! What macOS allows this Mac's agents, as someone meets it in the window once it's set up, against
//! the stand-in box (nothing asks macOS anything, and System Settings is never opened): nothing
//! brought up over the main window, and Settings › This Mac's own Allow…. The screen that asks once
//! this Mac has joined others is in `opening.rs`.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::permissions::HeadsUp;
use kuvo::stand_in::permissions::Permissions;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const SECOND: Duration = Duration::from_secs(1);

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    // (Tall enough for This Mac's Overview, under what runs on it and its details, with a laptop's
    // rows: every macOS permission on screen.)
    cx.simulate_resize(size(px(1280.), px(2000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// A Mac's own box whose helper says neither permission is allowed.
fn nothing_allowed() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_permissions(|permissions| *permissions = Permissions::nothing_allowed());
    stand_in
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

fn heads_up(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<HeadsUp> {
    workspace.read_with(cx, |workspace, _| workspace.permissions().clone())
}

fn wait(cx: &mut VisualTestContext, how_long: Duration) {
    cx.executor().advance_clock(how_long);
    cx.run_until_parked();
}

/// Settings › This Mac, open.
fn this_mac(cx: &mut VisualTestContext) {
    click(cx, "column-settings");
    click(cx, "settings-computer-here");
    click(cx, "settings-tab-overview");
}

#[gpui::test]
fn nothing_is_brought_up_over_the_main_window(cx: &mut TestAppContext) {
    // A Mac's own Kuvo whose helper says neither is allowed, past its first run: the window opens
    // on its sessions, with nothing over them and System Settings never opened.
    let (workspace, cx) = open(cx, nothing_allowed());
    assert!(shown(cx, "column-settings"));
    assert!(!shown(cx, "permissions-step") && !shown(cx, "permission-screenRecording-open"));
    assert!(heads_up(&workspace, cx).read_with(cx, |heads_up, _| heads_up.asks()), "the box still says they're not allowed");
    assert_eq!(cx.opened_url(), None);
}

/// Settings › This Mac is where a permission is looked up and allowed after setting up: its own Kuvo
/// opens System Settings, and the permission is waited for here until it's allowed.
#[gpui::test]
fn a_permission_opened_from_settings_is_waited_for(cx: &mut TestAppContext) {
    let stand_in = nothing_allowed();
    let (workspace, cx) = open(cx, stand_in.clone());
    this_mac(cx);
    let asking = |cx: &mut VisualTestContext| heads_up(&workspace, cx).read_with(cx, |heads_up, _| heads_up.asking().map(str::to_owned));
    click(cx, "row-allows-accessibility-allow");
    assert_eq!(stand_in.computer().opened_panes, ["accessibility"]);
    assert_eq!(asking(cx).as_deref(), Some("accessibility"));
    wait(cx, 3 * SECOND);
    assert_eq!(asking(cx).as_deref(), Some("accessibility"), "not allowed yet");
    // Kuvo Helper starts again (Quit & Reopen): it says nothing for a moment, which settles nothing.
    stand_in.set_permissions(|permissions| permissions.known = false);
    wait(cx, SECOND);
    assert_eq!(asking(cx).as_deref(), Some("accessibility"));
    stand_in.set_permissions(|permissions| (permissions.known, permissions.accessibility) = (true, true));
    wait(cx, SECOND);
    assert_eq!(asking(cx), None);
    // Then the box is no longer asked every second.
    let reads = stand_in.seen_at("GET", "kuvo/box/permissions").len();
    wait(cx, 5 * SECOND);
    assert_eq!(stand_in.seen_at("GET", "kuvo/box/permissions").len(), reads);
    assert_eq!(cx.windows().len(), 1);
}

/// macOS asks in System Settings whether to quit Kuvo Helper and open it again: Kuvo comes back to the
/// front only after that, as over it the question would be missed, and hold up the next list.
#[gpui::test]
fn kuvo_comes_back_only_once_quit_and_reopen_is_done(cx: &mut TestAppContext) {
    let stand_in = nothing_allowed();
    let (workspace, cx) = open(cx, stand_in.clone());
    this_mac(cx);
    let asking = |cx: &mut VisualTestContext| heads_up(&workspace, cx).read_with(cx, |heads_up, _| heads_up.asking().map(str::to_owned));
    click(cx, "row-allows-screenRecording-allow");
    // System Settings is in front, with its question.
    cx.deactivate_window();
    stand_in.set_permissions(|permissions| (permissions.screen_recording, permissions.reopens) = (true, true));
    wait(cx, 3 * SECOND);
    assert_eq!(asking(cx).as_deref(), Some("screenRecording"), "macOS's question is still open");
    stand_in.set_permissions(|permissions| permissions.reopens = false);
    wait(cx, SECOND);
    assert_eq!(asking(cx), None);
}

/// Later, chosen there, starts nothing again: coming back to Kuvo ends the wait.
#[gpui::test]
fn coming_back_yourself_ends_the_wait_for_quit_and_reopen(cx: &mut TestAppContext) {
    let stand_in = nothing_allowed();
    let (workspace, cx) = open(cx, stand_in.clone());
    this_mac(cx);
    let asking = |cx: &mut VisualTestContext| heads_up(&workspace, cx).read_with(cx, |heads_up, _| heads_up.asking().map(str::to_owned));
    click(cx, "row-allows-screenRecording-allow");
    cx.deactivate_window();
    stand_in.set_permissions(|permissions| (permissions.screen_recording, permissions.reopens) = (true, true));
    wait(cx, 3 * SECOND);
    assert_eq!(asking(cx).as_deref(), Some("screenRecording"));
    cx.update(|window, _| window.activate_window());
    wait(cx, SECOND);
    assert_eq!(asking(cx), None);
}

#[gpui::test]
fn another_computer_s_permissions_arent_asked_about_here(cx: &mut TestAppContext) {
    // System Settings can't be opened on another computer from this one.
    let stand_in = nothing_allowed();
    stand_in.set_elsewhere(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(!heads_up(&workspace, cx).read_with(cx, |heads_up, _| heads_up.asks()));
    assert!(stand_in.seen_at("GET", "kuvo/box/permissions").is_empty());
}

/// The list in System Settings that Screen Recording's button opens.
const SCREEN: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// A box that says nothing when it's told where the app is until it's asked for a permission, or for far
/// longer than the app may wait; and which of the two came first.
struct Hangs {
    stand_in: StandIn,
    came: Arc<(Mutex<Vec<&'static str>>, Condvar)>,
}

impl Transport for Hangs {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let (came, changed) = &*self.came;
        match (request.method.as_str(), request.route()) {
            ("POST", "kuvo/box/app") => changed.wait_timeout_while(came.lock().unwrap(), Duration::from_secs(20), |came| came.is_empty()).unwrap().0.push("answered"),
            ("POST", "kuvo/box/permissions") => {
                came.lock().unwrap().push("asked");
                changed.notify_all();
            }
            _ => {}
        }
        self.stand_in.send(request)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.stand_in.open(request, hold)
    }

    fn streams(&self) -> bool {
        self.stand_in.streams()
    }

    fn here(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        self.stand_in.describe()
    }
}

/// Telling the box where the app is never holds up the button for long: the permission is asked for,
/// and its list opens, while the box still says nothing.
#[gpui::test]
fn a_box_that_doesnt_answer_where_the_app_is_doesnt_hold_up_the_button(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        cx.set_global(kuvo::this_app::ThisApp("/Applications/Kuvo.app".into()));
    });
    let came = Arc::<(Mutex<Vec<&'static str>>, Condvar)>::default();
    let client = BoxClient::new(Hangs { stand_in: nothing_allowed(), came: came.clone() });
    let window = cx.add_window(move |window, cx| HeadsUp::new(client, false, window, cx));
    let permissions = window.root(cx).unwrap();
    permissions.update(cx, |permissions, cx| {
        permissions.read(cx);
        permissions.open_settings("screenRecording", cx);
    });
    cx.run_until_parked();
    assert_eq!(came.0.lock().unwrap().first(), Some(&"asked"));
    assert_eq!(cx.opened_url().as_deref(), Some(SCREEN));
}

/// The ordinary ask card is still there after Open. A changed row, arriving on the asks
/// stream, supplies Open Again and Finder. All three presses go back to the same Mac.
#[gpui::test]
fn opening_the_pane_does_not_answer_the_ask(cx: &mut TestAppContext) {
    use kuvo::ask_card::AskCard;
    use serde_json::{Value, json};

    cx.update(|cx| {
        Theme::init(Appearance::Dark, cx);
        kuvo::bind_keys(cx);
    });
    let replies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sent = replies.clone();
    let window = cx.add_window(move |_, cx| {
        AskCard::new(BoxClient::new(nothing_allowed()), "ses_one".into(), None, cx)
            .answered_by(move |id, answer| {
                assert_eq!(id, "mac_one");
                sent.lock().unwrap().push(json!(answer));
                Ok(())
            })
    });
    let card = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(550.), px(650.)));
    let take = |cx: &mut VisualTestContext, waited: bool| {
        let mut choices = vec![json!({"answer":"once","title":if waited { "Open Again" } else { "Open System Settings" }})];
        if waited { choices.push(json!({"answer":"once","item":"finder","title":"Show Kuvo Helper in Finder"})); }
        choices.push(json!({"answer":"reject","title":"Not Now"}));
        let asks = serde_json::from_value(json!({"asks":[{
            "id":"mac_one","session":"ses_one","kind":"permission","posted":true,"choices":choices,
            "message":waited.then_some("Switch on Kuvo Helper in the list."), "command":null,
            "title":"Allow Screen Recording on Studio?", "keys":{"return":"once"},
            "shown":{"about":"macPermission","title":"Allow Screen Recording on Studio?","waits":true,
                     "line":"The agent needs to check the layout.","note":"System Settings opens on Studio’s screen."}
        }]})).unwrap();
        card.update(cx, |card, cx| card.take(asks, cx));
        wait(cx, SECOND);
    };
    take(cx, false);
    click(cx, "ask-choice-once");
    assert!(shown(cx, "ask-choice-once"));
    take(cx, true);
    click(cx, "ask-choice-once-finder");
    click(cx, "ask-choice-once");
    click(cx, "ask-choice-reject");
    let got = replies.lock().unwrap();
    assert_eq!(got.iter().map(|body| body["answer"].as_str().unwrap()).collect::<Vec<_>>(), ["once", "once", "once", "reject"]);
    assert_eq!(got[1]["item"], "finder");
}
