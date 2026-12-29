//! Settings in the app on A, with B another of your computers: two real boxes joined as a real setup
//! joins (`kuvo_box/tests/two_computers/harness.rs`), B's reached over the relay as Settings reaches
//! it. Its search finding what's only on B (#5285), and each computer's integration token, which goes
//! from an open sheet once it's signed out elsewhere (#5961).
//!
//! Needs `node` and the box built (`scripts/cargo-box.sh build -p kuvo-box`), as `two_computers`.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement, Render, Styled, TestAppContext, VisualTestContext, Window, div, px, size};
use harness::TwoComputers;
use kuvo::areas::Reading;
use kuvo::confirm_you::{Answer, SeeValues};
use kuvo::settings::form::FormEvent;
use kuvo::settings::{Act, At, Pick, SettingsView, copies};
use kuvo_box::BoxClient;
use kuvo_box::areas::Computer;
use kuvo_box::local::{LocalServer, Speaker};
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

struct Host {
    settings: Entity<SettingsView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.settings.update(cx, |settings, cx| settings.sidebar(cx));
        div().size_full().flex().child(div().w(px(272.)).h_full().child(sidebar)).child(div().flex_1().h_full().child(self.settings.clone()))
    }
}

/// Lets the window, the clock and the link's threads go on until `check` holds.
fn until(cx: &mut VisualTestContext, what: &str, within: Duration, check: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + within;
    loop {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        if check(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
fn a_setting_only_on_b_is_found_from_as_page_and_opens_on_bs(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let client = two.app();
    let folder = tempfile::tempdir().unwrap();
    let kept = folder.path().join(copies::FOLDER);
    cx.update(|cx| copies::init(Some(kept.clone()), cx));
    let line = "trees-of-b";
    two.trees_of_b();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let computers = client.computers().expect("your computers, as A lists them");
    let b_name = computers.iter().find(|computer| computer.key == two.b.key).expect("B among them").name.clone();
    let (again, mut away) = (client.clone(), computers.clone());
    let (host, cx) = cx.add_window_view(|_, cx| {
        let settings = cx.new(|cx| SettingsView::new(client, true, cx));
        cx.subscribe(&settings, |host: &mut Host, _, pick: &Pick, cx| host.settings.update(cx, |settings, cx| settings.set_place(&pick.place, cx))).detach();
        Host { settings }
    });
    cx.simulate_resize(size(px(1280.), px(1000.)));
    let view = host.read_with(cx, |host, _| host.settings.clone());
    // The app on A, A's Storage open.
    view.update(cx, |view, cx| {
        view.set_computers(Reading::Ready(computers), cx);
        view.set_place("box//storage", cx);
        view.shown(cx);
    });
    until(cx, "A's Storage", Duration::from_secs(30), |cx| view.read_with(cx, |view, _| view.page_rows().iter().any(|row| row == "row-worktrees-folder")));

    let search = cx.debug_bounds("settings-search").expect("the search");
    cx.simulate_click(search.center(), Modifiers::default());
    cx.simulate_input(line);
    let found = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.page_rows().into_iter().find(|row| row == &format!("found-{}-storage-worktrees-folder", two.b.key)));
    until(cx, "B's folder among what's found", Duration::from_secs(30), |cx| found(cx).is_some());
    assert!(view.read_with(cx, |view, _| view.found_groups()).contains(&format!("{b_name} › Storage")));
    assert!(!view.read_with(cx, |view, _| view.page_rows()).iter().any(|row| row.starts_with("found-here-storage-")), "not on A");

    // Opened: B's Storage, at that row.
    let row = found(cx).unwrap();
    let at = cx.debug_bounds(Box::leak(row.clone().into_boxed_str())).expect("the result drawn");
    cx.simulate_click(at.center(), Modifiers::default());
    until(cx, "B's Storage, with its folder", Duration::from_secs(30), |cx| view.read_with(cx, |view, _| view.place() == format!("box/{}/storage", two.b.key) && view.page_words().contains(line)));
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), b_name);
    assert!(!view.read_with(cx, |view, _| view.is_searching()));
    until(cx, "its row on screen", Duration::from_secs(10), |cx| cx.debug_bounds("row-worktrees-folder").is_some());

    // Each tab of B's is kept here as B said it, within what a sandbox's first read may cost.
    let size = |tab: &str| std::fs::metadata(kept.join(&two.b.key).join(format!("{tab}.json"))).map_or(0, |file| file.len());
    for tab in ["overview", "projects", "advanced"] {
        view.update(cx, |view, cx| view.set_place(&format!("box/{}/{tab}", two.b.key), cx));
        until(cx, tab, Duration::from_secs(30), |_| size(tab) > 0);
    }
    let sizes = ["sections", "overview", "projects", "advanced"].map(size);
    println!("kept of B: {sizes:?} bytes");
    assert!(sizes.iter().sum::<u64>() < 16_000, "{sizes:?}");
    // The app opened again, B gone: its page as it was, with nothing asked of it.
    away.iter_mut().filter(|computer| computer.key == two.b.key).for_each(|computer| computer.reach = "away".into());
    let view = cx.update(|_, cx| cx.new(|cx| SettingsView::new(again, true, cx)));
    view.update(cx, |view, cx| {
        view.set_computers(Reading::Ready(away), cx);
        view.set_place(&format!("box/{}/storage", two.b.key), cx);
        view.shown(cx);
    });
    until(cx, "B's Storage from what's kept here", Duration::from_secs(10), |cx| view.read_with(cx, |view, _| view.page_words().contains(line)));
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    until(cx, selector, Duration::from_secs(30), |cx| cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some());
    let at = cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).unwrap();
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
}

/// The token in the open sheet, as it's there now (none: no sheet is open).
fn in_the_sheet(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| view.form().map(|form| form.read(cx).values(cx)["token"].as_str().unwrap_or_default().to_owned()))
}

/// Both computers' tokens listed on the Vault page shown: its folded line, opened once the page has
/// read them (until then the same line says it's reading).
fn open_tokens(view: &Entity<SettingsView>, cx: &mut VisualTestContext, row: &str) {
    until(cx, "both tokens on the page", Duration::from_secs(60), |cx| view.read_with(cx, |view, _| view.row_title("row-integration-tokens")).as_deref() == Some("2 integration tokens"));
    click(cx, "row-integration-tokens");
    until(cx, "the tokens' line open", Duration::from_secs(10), |cx| drawn(cx, row));
}

/// The rows of `app`'s tokens on A and on B, once A's page lists both (A's with a value to show),
/// and your computers.
fn both_listed(two: &TwoComputers, app: &str) -> (String, String, Vec<Computer>) {
    let client = two.app();
    let (row_a, row_b) = (format!("row-integration-{app}-{}", two.a.key), format!("row-integration-{app}-{}", two.b.key));
    let computers = harness::until("both tokens on A's page", Duration::from_secs(60), || {
        let page = client.settings_page("vault").ok()?;
        let kept = page.rows().filter(|row| row.integration.as_deref() == Some(app)).count() == 2 && page.row(&row_a["row-".len()..])?.actions.first()?.form.as_ref()?.fields[0].shows.is_some();
        kept.then(|| client.computers().ok()).flatten()
    });
    (row_a, row_b, computers)
}

/// A's Vault in the app on A, reaching its box through `client`.
fn vault_on_a(cx: &mut TestAppContext, client: BoxClient, computers: Vec<Computer>) -> (Entity<SettingsView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        // Touch ID's stand-in: never the system's.
        cx.set_global(SeeValues::new(|_: &str| Answer::Yes, Instant::now));
    });
    let (host, cx) = cx.add_window_view(|_, cx| Host { settings: cx.new(|cx| SettingsView::new(client, true, cx)) });
    cx.simulate_resize(size(px(1280.), px(2400.)));
    let view = host.read_with(cx, |host, _| host.settings.clone());
    view.update(cx, |view, cx| {
        view.set_computers(Reading::Ready(computers), cx);
        view.set_place("box//vault", cx);
        view.shown(cx);
    });
    (view, cx)
}

/// Signed out on A, from the app on B.
fn signs_out_from_b(b: &BoxClient, app: &str, a_key: &str) {
    let out = b.send(&Request::post(format!("kuvo/marketplace/apps/{app}/sign-out"), json!({ "computer": a_key }))).expect("B asks A to sign out");
    assert!(out.is_success(), "{}", out.status);
}

/// The same integration with a token of its own on A and on B. The app on A shows A's over the Vault
/// page after the check; B's has nothing to show, from A's page or from B's own. Turned to B, or to
/// B's row, while A's token is being read: the late answer shows nowhere.
#[gpui::test]
fn each_computers_integration_token_shows_only_on_its_own_and_never_after_a_switch(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let (on_a, on_b) = ("dummy-a-5961-only-for-this-test", "dummy-b-5961-only-for-this-test");
    let app = two.integration_tokens(on_a, on_b);
    let (row_a, row_b, computers) = both_listed(&two, app);
    let client = two.app();
    let page = client.settings_page("vault").unwrap();
    let [a_row, b_row] = [&row_a, &row_b].map(|row| page.row(&row["row-".len()..]).cloned().unwrap());
    // Touch ID's stand-in: never the system's. Each is a fresh check, counted as it's asked.
    let asked = Arc::new(AtomicUsize::new(0));
    let check = |cx: &mut VisualTestContext| {
        let count = asked.clone();
        cx.update(|_, cx| cx.set_global(SeeValues::new(move |_: &str| { count.fetch_add(1, Ordering::SeqCst); Answer::Yes }, Instant::now)));
    };
    // The current topic surfaces refused sign-ins only. No healthy token
    // or Show action may leak into it, even when both are listed on A.
    let tab = client.settings_tab("vault").unwrap();
    assert!(tab.sections.iter().all(|page| page.row("integration-tokens").is_none()
        && page.rows().all(|row| row.integration.as_deref() != Some(app))));
    let (view, cx) = vault_on_a(cx, BoxClient::new(Held::legacy(&two)), computers);
    check(cx);
    open_tokens(&view, cx, &row_a);
    click(cx, &row_a);
    assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""), "nothing read as it opens");
    click(cx, "settings-form-token-show");
    until(cx, "A's token", Duration::from_secs(30), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));
    assert_eq!(view.read_with(cx, |view, _| view.place()), "yours/vault");
    click(cx, "settings-form-cancel");
    click(cx, &row_b);
    assert!(drawn(cx, "settings-form") && !drawn(cx, "settings-form-token-show"), "B's isn't shown on A");
    assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""));
    click(cx, "settings-form-cancel");

    // A's token asked for, the check passed and the value read, its answer on its way to the sheet.
    let on_its_way = |cx: &mut VisualTestContext| {
        click(cx, &row_a);
        check(cx);
        let before = asked.load(Ordering::SeqCst);
        view.update(cx, |view, cx| view.form().expect("A's sheet").clone().update(cx, |form, cx| form.show_or_hide("token", cx)));
        while asked.load(Ordering::SeqCst) == before {
            assert!(cx.executor().tick(), "the check is asked");
        }
        assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""), "not in the sheet yet");
    };
    // Everything that's left goes on, a step at a time: no token is in a sheet at any of them.
    let nothing_shows = |cx: &mut VisualTestContext| {
        for _ in 0..20_000 {
            assert!(in_the_sheet(&view, cx).is_none_or(|token| token.is_empty()), "a late token shows");
            if !cx.executor().tick() {
                break;
            }
        }
    };
    // (With the sheet left open, it does arrive.)
    on_its_way(cx);
    until(cx, "the answer on its way", Duration::from_secs(10), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));
    click(cx, "settings-form-cancel");
    // Closed and opened again at once: the same token's new sheet takes no answer but its own.
    on_its_way(cx);
    view.read_with(cx, |view, _| view.form().expect("A's sheet").clone()).update(cx, |_, cx| cx.emit(FormEvent::Cancelled));
    assert!(in_the_sheet(&view, cx).is_none(), "closed");
    view.update(cx, |view, cx| view.act(Act::Form { at: At::of("vault", &a_row), action: "show".into(), form: a_row.actions[0].form.clone().unwrap().into() }, cx));
    nothing_shows(cx);
    assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""), "open again, with nothing in it");
    click(cx, "settings-form-token-show");
    until(cx, "its own answer", Duration::from_secs(10), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));
    click(cx, "settings-form-cancel");

    on_its_way(cx);
    view.update(cx, |view, cx| view.act(Act::Form { at: At::of("vault", &b_row), action: "show".into(), form: b_row.actions[0].form.clone().unwrap().into() }, cx));
    nothing_shows(cx);
    assert!(drawn(cx, "settings-form") && in_the_sheet(&view, cx).as_deref() == Some(""), "B's sheet, without A's token");
    click(cx, "settings-form-cancel");

    on_its_way(cx);
    view.update(cx, |view, cx| view.set_place(&format!("box/{}/overview", two.b.key), cx));
    nothing_shows(cx);
    assert!(in_the_sheet(&view, cx).is_none(), "A's sheet went with its page");
    // B's older section, reached over the relay, cannot grant Show for
    // either token. A computer link now opens the shared topic on A.
    let remote = two.b_from_a();
    let page = harness::until("both tokens listed on B", Duration::from_secs(60), || {
        let page = remote.settings_page("vault").ok()?;
        (page.rows().filter(|r| r.integration.as_deref() == Some(app)).count() == 2).then_some(page)
    });
    for row in [&row_b, &row_a] {
        let token = page.row(&row["row-".len()..]).unwrap();
        assert!(token.actions.iter().filter_map(|a| a.form.as_ref()).flat_map(|form| &form.fields).all(|field| field.shows.is_none()));
    }
    view.update(cx, |view, cx| view.set_place(&format!("box/{}/vault", two.b.key), cx));
    assert_eq!(view.read_with(cx, |view, _| view.place()), "yours/vault");
    nothing_shows(cx);
    assert!(in_the_sheet(&view, cx).is_none(), "nor is it there on the way back");
}

/// A's token shown in the app on A: it stays through an ordinary change to the Vault, and goes with
/// its sheet once it's signed out from B.
#[gpui::test]
fn a_shown_token_goes_once_its_signed_out_from_another_computer(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let (on_a, on_b) = ("dummy-a-5961-only-for-this-test", "dummy-b-5961-only-for-this-test");
    let app = two.integration_tokens(on_a, on_b);
    let (row_a, row_b, computers) = both_listed(&two, app);
    let client = two.app();
    let (view, cx) = vault_on_a(cx, BoxClient::new(Held::legacy(&two)), computers);
    open_tokens(&view, cx, &row_a);
    click(cx, &row_a);
    click(cx, "settings-form-token-show");
    until(cx, "A's token", Duration::from_secs(30), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));

    // A key added meanwhile: the page under the sheet is read again, its row and value as they were.
    let page = client.settings_page("vault").expect("A's Vault");
    let items = page.row("items").expect("its items");
    let was = items.find_action("add-key").and_then(|add| add.form.as_ref()?.revision.clone()).unwrap_or_else(|| items.revision.clone());
    let key = json!({ "name": "ORDINARY_KEY", "value": "dummy-key-only-for-this-test", "who": "nobody" });
    let added = client.setting_form_at("vault", "items", &was, "add-key", key.as_object().unwrap()).expect("a key added");
    assert!(matches!(added, kuvo_box::settings_pages::Sent::Changed(kuvo_box::settings_pages::Changed::Done(_))), "a key added");
    until(cx, "the key on the page", Duration::from_secs(30), |cx| view.read_with(cx, |view, _| view.page_words()).contains("ORDINARY_KEY"));
    assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(on_a), "an ordinary change takes nothing away");

    signs_out_from_b(&two.on_b(), app, &two.a.key);
    // A checks its local item on every read. The list across computers refreshes separately.
    until(cx, "A's row gone", Duration::from_secs(90), |cx| {
        let rows = view.read_with(cx, |view, _| view.page_rows());
        assert!(rows.contains(&row_b), "B's own is still listed: {rows:?}");
        !rows.contains(&row_a)
    });
    assert!(in_the_sheet(&view, cx).is_none() && !drawn(cx, "settings-form"), "the sheet went with or before its row");
}

/// The Vault's tab as the app asks for it whole.
const VAULT_TAB: &str = "kuvo/settings/tabs/vault";

/// A's box as the app on A reaches it, asked rather than followed. The Vault's tab can be held back,
/// and something can happen between a value's being read and its answer's reaching the app.
#[derive(Clone)]
struct Held(Arc<Holding>);

struct Holding {
    a: LocalServer,
    held: AtomicBool,
    /// The tab's reads held back, each with where its answer goes.
    waiting: Mutex<Vec<(Request, async_channel::Sender<kuvo_box::Result<Response>>)>>,
    once_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Held {
    // Exercise the supported pre-menu page with real revisions, grants,
    // value reads and sign-outs. Modern Vault no longer lists healthy tokens.
    fn legacy(two: &TwoComputers) -> Self {
        Self(Arc::new(Holding {
            a: LocalServer::recorded(two.a.home.clone(), Speaker::App, "A"),
            held: AtomicBool::default(),
            waiting: Mutex::default(),
            once_read: Mutex::default(),
        }))
    }

    fn hold(&self) {
        self.0.held.store(true, Ordering::SeqCst);
    }

    /// Has the tab's reads answered now: the app has their answers when this returns.
    fn release(&self) {
        self.0.held.store(false, Ordering::SeqCst);
        for (request, answer) in std::mem::take(&mut *self.0.waiting.lock().unwrap()) {
            let _ = answer.try_send(self.send(&request));
        }
    }
}

impl Transport for Held {
    fn later(&self, request: &Request) -> Option<async_channel::Receiver<kuvo_box::Result<Response>>> {
        if request.route() != VAULT_TAB || !self.0.held.load(Ordering::SeqCst) {
            return None;
        }
        let (send, answer) = async_channel::bounded(1);
        self.0.waiting.lock().unwrap().push((request.clone(), send));
        Some(answer)
    }

    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        if request.route() == VAULT_TAB {
            let mut read = request.clone();
            read.path = "kuvo/settings/vault".into();
            let mut answer = self.0.a.send(&read)?;
            if answer.is_success() {
                let mut page: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
                for row in kuvo_protocol::settings_pages::rows_mut(&mut page).filter(|r| r["id"] == "items") {
                    row.as_object_mut().unwrap().remove("emptyActions");
                    row["add"].as_object_mut().unwrap().remove("menu");
                }
                answer.body = serde_json::to_vec(&json!({"id":"vault","sections":[page],"retryAfter":2000})).unwrap();
            }
            return Ok(answer);
        }
        let answer = self.0.a.send(request)?;
        if kuvo_box::settings_pages::is_values_route(request.route()) {
            let then = self.0.once_read.lock().unwrap().take();
            if let Some(then) = then {
                then();
            }
        }
        Ok(answer)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.0.a.open(request, hold)
    }

    fn streams(&self) -> bool {
        false
    }

    fn here(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        "A".into()
    }
}

/// A's token read for the app on A, its answer held until the page has been read again. The page as
/// it was: the answer lands. Signed out from B meanwhile: the sheet goes, and the answer lands nowhere.
#[gpui::test]
fn a_token_on_its_way_never_lands_once_its_signed_out_from_another_computer(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let (on_a, on_b) = ("dummy-a-5961-only-for-this-test", "dummy-b-5961-only-for-this-test");
    let app = two.integration_tokens(on_a, on_b);
    let (row_a, row_b, computers) = both_listed(&two, app);
    let held = Held::legacy(&two);
    let (view, cx) = vault_on_a(cx, BoxClient::new(held.clone()), computers);
    open_tokens(&view, cx, &row_a);

    // Show pressed with the page being read again: the token's read, `meanwhile` happens, then the
    // page's answer reaches the app, and the token's after it.
    let show = |cx: &mut VisualTestContext, meanwhile: Box<dyn FnOnce() + Send>| {
        click(cx, &row_a);
        cx.run_until_parked();
        held.hold();
        view.update(cx, |view, cx| view.try_again_tab(cx));
        cx.run_until_parked();
        assert_eq!(held.0.waiting.lock().unwrap().len(), 1, "the page asked for again");
        let page = held.clone();
        *held.0.once_read.lock().unwrap() = Some(Box::new(move || {
            meanwhile();
            page.release();
        }));
        view.update(cx, |view, cx| view.form().expect("A's sheet").clone().update(cx, |form, cx| form.show_or_hide("token", cx)));
        while held.0.once_read.lock().unwrap().is_some() {
            assert!(cx.executor().tick(), "the token is read");
        }
        assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""), "not in the sheet yet");
    };
    show(cx, Box::new(|| {}));
    until(cx, "the answer on its way", Duration::from_secs(10), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));
    click(cx, "settings-form-cancel");

    let (b, a, a_key, listed) = (two.on_b(), two.app(), two.a.key.clone(), row_a["row-".len()..].to_owned());
    show(cx, Box::new(move || {
        signs_out_from_b(&b, app, &a_key);
        harness::until("A's row gone from its tab", Duration::from_secs(90), || {
            a.settings_page("vault").ok()?.row(&listed).is_none().then_some(())
        });
    }));
    // Everything that's left goes on, a step at a time: the token is in a sheet at none of them.
    for _ in 0..20_000 {
        assert!(in_the_sheet(&view, cx).is_none_or(|token| token.is_empty()), "a late token shows");
        if !cx.executor().tick() {
            break;
        }
    }
    cx.run_until_parked();
    assert!(in_the_sheet(&view, cx).is_none() && !drawn(cx, "settings-form"), "its sheet went with its row");
    let rows = view.read_with(cx, |view, _| view.page_rows());
    assert!(!rows.contains(&row_a) && rows.contains(&row_b), "B's own is still listed: {rows:?}");
}
