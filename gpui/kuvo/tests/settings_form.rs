//! A box's form with what's kept secret, filled in through the window: a secret hidden as it's
//! typed, a note's lines, names whose values are hidden, a file of this computer's and a pick of
//! many. Each check the box gets carries dots and a file's name and size, never what was typed or
//! the file's bytes; what's sent with the action is what was typed. Show reads a secret's kept value
//! from the vault's own route only when asked, after Touch ID or the computer's password, and hides
//! it again; a field that lets something use what's yours more asks the same before it's sent. A
//! form that changed since it opened isn't sent again. (Nothing here knows what the form is for:
//! the fields are made up, as a box could describe them.)

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size};
use kuvo::confirm_you::{Answer, SeeValues};
use kuvo::settings::form::{FormSheet, Target};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_box::settings_pages::Form;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const FORM: &str = "kuvo/settings/things/one/edit";
const SHOWN: &str = "kuvo/vault/items/v_abcdefghij/values";
const GONE: &str = "kuvo/vault/items/v_0000000000/values";

/// The stand-in box (its `kuvo/info`, so the client's gate opens), answering this form's routes
/// itself and keeping every request it's sent.
#[derive(Clone)]
struct ThingsBox {
    stand_in: StandIn,
    seen: Arc<Mutex<Vec<Request>>>,
    /// The form's row changed meanwhile: its action answers `409` with the page.
    stale: Arc<std::sync::atomic::AtomicBool>,
    /// Whether it's the box on the computer this app runs on (another computer's, false).
    elsewhere: bool,
}

fn answer(status: u16, body: Value) -> kuvo_box::Result<Response> {
    Ok(Response { status, content_type: Some("application/json".into()), body: serde_json::to_vec(&body).unwrap() })
}

impl Transport for ThingsBox {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        self.seen.lock().unwrap().push(request.clone());
        match (request.method.as_str(), request.route()) {
            ("POST", route) if route == format!("{FORM}/check") => answer(200, json!({ "fields": [], "ready": true })),
            ("POST", FORM) if self.stale.load(std::sync::atomic::Ordering::Relaxed) => answer(409, json!({ "message": "It changed since you read it.", "page": { "id": "things", "title": "Things", "groups": [] } })),
            ("POST", FORM) => answer(200, json!({ "id": "things", "title": "Things", "groups": [] })),
            ("GET", "kuvo/settings/things") if request.path.ends_with("?refresh-models=1") => answer(200, json!({
                "id": "things", "title": "Things", "groups": [{ "id": "things", "rows": [{
                    "id": "one", "title": "Thing", "kind": "actions", "revision": "r1", "actions": [{
                        "id": "edit", "title": "Edit", "form": { "title": "Edit", "submit": "Save", "fields": [{
                            "id": "model", "title": "Model", "kind": "choice", "choices": [
                                { "id": "old-choice", "title": "Old Model", "model": { "providerID": "openai", "id": "old" } },
                                { "id": "new-choice-id", "title": "New Model", "model": { "providerID": "openai", "id": "new" } }
                            ]
                        }] }
                    }]
                }] }]
            })),
            ("GET", SHOWN) => answer(200, json!({ "values": { "password": "kept pass", "other": "never shown" } })),
            _ => self.stand_in.send(request),
        }
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.stand_in.open(request, hold)
    }

    fn streams(&self) -> bool {
        false
    }

    fn describe(&self) -> String {
        "this Mac".into()
    }

    fn here(&self) -> bool {
        !self.elsewhere
    }
}

impl ThingsBox {
    fn bodies(&self, method: &str, route: &str) -> Vec<Value> {
        self.seen.lock().unwrap().iter().filter(|seen| seen.method == method && seen.route() == route).filter_map(|seen| seen.body.clone()).collect()
    }
}

fn form() -> Form {
    serde_json::from_value(json!({ "title": "Edit Thing", "submit": "Save", "fields": [
        { "id": "password", "title": "Password", "kind": "secret", "placeholder": "Unchanged", "shows": { "route": SHOWN, "field": "password", "reason": "show the password for Stripe" } },
        { "id": "pin", "title": "PIN", "kind": "secret", "placeholder": "Unchanged", "shows": { "route": GONE, "field": "pin" } },
        { "id": "note", "title": "Note", "kind": "secret", "multi": true, "placeholder": "Unchanged" },
        { "id": "env", "title": "Values", "kind": "pairs", "secret": true, "pairs": { "key": "NAME", "value": "value" } },
        { "id": "key", "title": "Key file", "kind": "file", "value": { "name": "old.pem" }, "file": { "choose": "Choose…", "none": "No file" } },
        { "id": "who", "title": "Who can use it", "kind": "text", "value": "Only me", "verified": true },
        { "id": "model", "title": "Model", "kind": "choice", "value": "a", "choices": [
            { "id": "a", "title": "Alpha" }, { "id": "b", "title": "Beta" }, { "id": "c", "title": "Gamma" }, { "id": "d", "title": "Delta" }, { "id": "e", "title": "Epsilon" }
        ] },
        { "id": "share", "title": "Shared with", "kind": "choice", "value": "me", "choices": [{ "id": "me", "title": "Me" }, { "id": "all", "title": "Everyone", "verified": true }] }
    ] }))
    .unwrap()
}

fn open(cx: &mut TestAppContext) -> (ThingsBox, Entity<FormSheet>, &mut VisualTestContext) {
    open_with(cx, None, None, None)
}

/// Opened where the app asks Touch ID or the computer's password before what lets something use
/// what's yours more (`it_is_you`: how a test answers it), its asks kept; none: where it can't ask.
fn open_where(cx: &mut TestAppContext, it_is_you: Option<(bool, Arc<Mutex<Vec<String>>>)>) -> (ThingsBox, Entity<FormSheet>, &mut VisualTestContext) {
    open_with(cx, it_is_you, None, None)
}

/// A stand-in for the system's check before a value is shown (never a real prompt), answering
/// as it's told, on a clock the test moves.
#[derive(Clone)]
struct Check {
    seeing: SeeValues,
    asked: Arc<Mutex<Vec<String>>>,
    clock: Arc<Mutex<Instant>>,
}

impl Check {
    fn answering(answer: Answer) -> Check {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let clock = Arc::new(Mutex::new(Instant::now()));
        let (heard, now) = (asked.clone(), clock.clone());
        let seeing = SeeValues::new(move |reason: &str| {
            heard.lock().unwrap().push(reason.to_owned());
            answer
        }, move || *now.lock().unwrap());
        Check { seeing, asked, clock }
    }

    fn seeing(&self) -> SeeValues {
        self.seeing.clone()
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn later(&self, by: Duration) {
        *self.clock.lock().unwrap() += by;
    }
}

/// Opened with what makes sure it's you (`it_is_you`, before what lets something use what's yours
/// more; `seeing`, before a value is shown), and, for `own`, as another computer's page whose
/// values are read from this computer's box (`shows.local`): the box this window reaches here, or
/// none.
fn open_with(cx: &mut TestAppContext, it_is_you: Option<(bool, Arc<Mutex<Vec<String>>>)>, seeing: Option<SeeValues>, own: Option<Option<ThingsBox>>) -> (ThingsBox, Entity<FormSheet>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        if let Some((answer, asked)) = it_is_you {
            cx.set_global(kuvo::confirm_you::ConfirmYou(Arc::new(move |reason: &str| {
                asked.lock().unwrap().push(reason.to_owned());
                answer
            })));
        }
        if let Some(seeing) = seeing {
            cx.set_global(seeing);
        }
    });
    let the_box = ThingsBox { stand_in: StandIn::at(Replies::Never, NOW), seen: Arc::default(), stale: Arc::default(), elsewhere: false };
    let client = BoxClient::new(the_box.clone());
    let target = Target { section: "things".into(), row: "one".into(), was: "r1".into(), action: "edit".into() };
    let mut form = form();
    if own.is_some() {
        for field in &mut form.fields {
            if let Some(shows) = field.shows.as_mut() {
                shows.local = true;
            }
        }
    }
    let own = own.flatten().map(BoxClient::new);
    let window = cx.add_window(move |_, cx| FormSheet::new(client, false, target, form, cx).with_own(own));
    let sheet = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(800.), px(1000.)));
    sheet.update(cx, |sheet, cx| sheet.start(cx));
    cx.run_until_parked();
    (the_box, sheet, cx)
}

/// Opened as an older box on another computer's page (no `local`), with this computer's box `own`.
fn open_with_box(cx: &mut TestAppContext, seeing: Option<SeeValues>, elsewhere: bool, own: ThingsBox) -> (ThingsBox, Entity<FormSheet>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        if let Some(seeing) = seeing {
            cx.set_global(seeing);
        }
    });
    let the_box = ThingsBox { stand_in: StandIn::at(Replies::Never, NOW), seen: Arc::default(), stale: Arc::default(), elsewhere };
    let client = BoxClient::new(the_box.clone());
    let target = Target { section: "things".into(), row: "one".into(), was: "r1".into(), action: "edit".into() };
    let own = Some(BoxClient::new(own));
    let window = cx.add_window(move |_, cx| FormSheet::new(client, false, target, form(), cx).with_own(own));
    let sheet = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(800.), px(1000.)));
    sheet.update(cx, |sheet, cx| sheet.start(cx));
    cx.run_until_parked();
    (the_box, sheet, cx)
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
}

/// Scrolls the sheet's fields to their end, as the wheel over them would.
fn scroll_fields(cx: &mut VisualTestContext) {
    let at = cx.debug_bounds("settings-form-password-field").expect("the sheet's fields").center();
    cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Pixels(point(px(0.), px(-1000.))), ..Default::default() });
    cx.run_until_parked();
}

fn value(sheet: &Entity<FormSheet>, cx: &mut VisualTestContext, field: &str) -> Value {
    sheet.read_with(cx, |sheet, cx| sheet.values(cx).get(field).cloned().unwrap_or_default())
}

#[gpui::test]
fn a_forms_picker_refreshes_choices_and_sends_the_new_choices_id(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let the_box = ThingsBox { stand_in: StandIn::at(Replies::Never, NOW), seen: Arc::default(), stale: Arc::default(), elsewhere: false };
    let client = BoxClient::new(the_box.clone());
    let target = Target { section: "things".into(), row: "one".into(), was: "r1".into(), action: "edit".into() };
    let form: Form = serde_json::from_value(json!({ "title": "Edit", "submit": "Save", "fields": [{
        "id": "model", "title": "Model", "kind": "choice", "value": "old-choice", "choices": [
            { "id": "old-choice", "title": "Old Model", "model": { "providerID": "openai", "id": "old" } }
        ]
    }] })).unwrap();
    let window = cx.add_window(move |_, cx| FormSheet::new(client, false, target, form, cx));
    let sheet = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(800.), px(700.)));
    sheet.update(cx, |sheet, cx| sheet.start(cx));
    cx.run_until_parked();
    click(cx, "settings-form-model-menu");
    click(cx, "model-row-openai/new");
    assert_eq!(value(&sheet, cx, "model"), json!("new-choice-id"));
    sheet.update(cx, |sheet, cx| sheet.submit(cx));
    assert_eq!(the_box.bodies("POST", FORM)[0]["values"]["model"], json!("new-choice-id"));
}

#[gpui::test]
fn checks_get_dots_and_a_files_size_and_the_action_gets_what_was_typed(cx: &mut TestAppContext) {
    let (the_box, sheet, cx) = open(cx);
    let check = format!("{FORM}/check");
    // Opens empty, with its placeholder; a file kept before shows its name, with its button.
    assert_eq!(value(&sheet, cx, "password"), json!(""));
    assert!(shown(cx, "settings-form-password-show") && shown(cx, "settings-form-key-file") && shown(cx, "settings-form-key-choose"));
    // (A note's lines show as typed: its eye only reads what's kept, and it keeps none here.)
    assert!(!shown(cx, "settings-form-note-show"));
    click(cx, "settings-form-password-field");
    cx.simulate_input("hunter2é");
    click(cx, "settings-form-note-field");
    cx.simulate_input("my note");
    click(cx, "settings-form-env-add");
    cx.simulate_input("TOKEN");
    click(cx, "settings-form-env-value-0");
    cx.simulate_input("abc123");
    sheet.update(cx, |sheet, cx| sheet.chose_file("key", "id.pem", b"PRIVATE".to_vec(), cx));
    // More than four choices: a menu (further down the sheet, scrolled to as you would).
    scroll_fields(cx);
    assert!(!shown(cx, "settings-form-model-b"));
    click(cx, "settings-form-model-menu");
    click(cx, "menu-item-Epsilon");
    assert_eq!(value(&sheet, cx, "model"), json!("e"));

    let checks = the_box.bodies("POST", &check);
    let last = &checks.last().expect("checked")["values"];
    assert_eq!(last["password"], json!("••••••••"));
    assert_eq!(last["note"], json!("•••••••"));
    assert_eq!(last["env"], json!([{ "key": "TOKEN", "value": "••••••" }]));
    assert_eq!(last["key"], json!({ "name": "id.pem", "size": 7 }));
    assert_eq!(last["model"], json!("e"));
    // No check, as it was typed, ever carried a secret or a file's bytes.
    let every = serde_json::to_string(&checks).unwrap();
    for secret in ["hunter2", "my note", "abc123", "UFJJVkFURQ", "PRIVATE"] {
        assert!(!every.contains(secret), "a check carried {secret}");
    }

    click(cx, "settings-form-submit");
    let sent = the_box.bodies("POST", FORM);
    assert_eq!(sent.len(), 1);
    let values = &sent[0]["values"];
    assert_eq!((values["password"].clone(), values["note"].clone()), (json!("hunter2é"), json!("my note")));
    assert_eq!(values["env"], json!([{ "key": "TOKEN", "value": "abc123" }]));
    assert_eq!(values["key"], json!({ "name": "id.pem", "data": "UFJJVkFURQ==" }));
    // A secret left empty sends nothing new; the box keeps what it has.
    assert_eq!(values["pin"], json!(""));
}

#[gpui::test]
fn a_file_not_chosen_goes_as_it_opened_and_one_too_big_by_its_name_and_size(cx: &mut TestAppContext) {
    let (the_box, sheet, cx) = open(cx);
    click(cx, "settings-form-submit");
    assert_eq!(the_box.bodies("POST", FORM)[0]["values"]["key"], json!({ "name": "old.pem" }));
    sheet.update(cx, |sheet, cx| sheet.chose_file("key", "huge.bin", vec![0u8; 1_000_001], cx));
    cx.run_until_parked();
    assert_eq!(value(&sheet, cx, "key"), json!({ "name": "huge.bin", "size": 1_000_001 }));
}

/// Where this computer has no check of its own (Linux, a Windows PC without Windows Hello): Show
/// reads the kept value as it is, asking nothing. What's typed shows as typed, reading nothing.
#[gpui::test]
fn show_reads_the_kept_value_where_this_computer_has_no_check(cx: &mut TestAppContext) {
    let (the_box, sheet, cx) = open(cx);
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!("kept pass"));
    assert_eq!(the_box.seen.lock().unwrap().iter().filter(|seen| seen.route() == SHOWN).count(), 1);
    click(cx, "settings-form-pin-field");
    cx.simulate_input("1234");
    click(cx, "settings-form-pin-show");
    assert!(sheet.read_with(cx, |sheet, _| sheet.reveals("pin")));
    assert!(the_box.seen.lock().unwrap().iter().all(|seen| seen.route() != GONE));
}

/// Where it can: Show asks first, naming what it's for, then reads the kept value through the
/// vault's own route and keeps only its field's. One approval is good for five minutes in this
/// app; after that, or once the screen has locked, the next Show asks again.
#[gpui::test]
fn show_asks_its_you_once_for_five_minutes_then_reads_only_its_own_kept_value(cx: &mut TestAppContext) {
    let check = Check::answering(Answer::Yes);
    let (the_box, sheet, cx) = open_with(cx, None, Some(check.seeing()), None);
    let reads = || the_box.seen.lock().unwrap().iter().filter(|seen| seen.route() == SHOWN).count();
    click(cx, "settings-form-password-show");
    assert_eq!(check.asked(), ["show the password for Stripe"]);
    assert_eq!(reads(), 1);
    assert_eq!(value(&sheet, cx, "password"), json!("kept pass"), "the kept value, and only its own");
    // What's shown is still checked as dots.
    let checks = the_box.bodies("POST", &format!("{FORM}/check"));
    assert!(!serde_json::to_string(&checks).unwrap().contains("kept pass") && !serde_json::to_string(&checks).unwrap().contains("never shown"));
    // Hide, and Show again a while later: read again, not asked.
    click(cx, "settings-form-password-show");
    assert!(!sheet.read_with(cx, |sheet, _| sheet.reveals("password")));
    // Hidden, what was read is gone from the field: shown again, it's read again.
    assert_eq!(value(&sheet, cx, "password"), json!(""));
    let show_again = |cx: &mut VisualTestContext| {
        if sheet.read_with(cx, |sheet, _| sheet.reveals("password")) {
            click(cx, "settings-form-password-show");
        }
        click(cx, "settings-form-password-show");
        assert_eq!(value(&sheet, cx, "password"), json!("kept pass"));
    };
    check.later(Duration::from_secs(4 * 60 + 59));
    show_again(cx);
    assert_eq!(check.asked().len(), 1);
    assert_eq!(reads(), 2);
    // Five minutes after it was approved: asked again.
    check.later(Duration::from_secs(1));
    show_again(cx);
    assert_eq!(check.asked().len(), 2);
    // The screen locked: asked again at once.
    check.seeing().forget();
    show_again(cx);
    assert_eq!(check.asked().len(), 3);
    assert_eq!(reads(), 4);
}

/// A value Show read is never sent back: Save sends it as unchanged (empty), and what's typed over
/// it goes as typed.
#[gpui::test]
fn a_shown_value_is_never_sent_back_with_save(cx: &mut TestAppContext) {
    let check = Check::answering(Answer::Yes);
    let (the_box, sheet, cx) = open_with(cx, None, Some(check.seeing()), None);
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!("kept pass"));
    click(cx, "settings-form-submit");
    let sent = the_box.bodies("POST", FORM);
    assert_eq!(sent[0]["values"]["password"], json!(""));
    assert!(!serde_json::to_string(&sent).unwrap().contains("kept pass"));
}

/// A secret whose value is kept on another computer has nothing to show here: no eye, and the
/// box's line under it says why. What's typed over it can be shown.
#[gpui::test]
fn a_value_kept_on_another_computer_has_no_eye_until_something_is_typed(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let the_box = ThingsBox { stand_in: StandIn::at(Replies::Never, NOW), seen: Arc::default(), stale: Arc::default(), elsewhere: false };
    let client = BoxClient::new(the_box.clone());
    let target = Target { section: "things".into(), row: "one".into(), was: "r1".into(), action: "edit".into() };
    let form: Form = serde_json::from_value(json!({ "title": "Stripe", "submit": "Save", "fields": [
        { "id": "password", "title": "Password", "kind": "secret", "placeholder": "Unchanged", "line": "Kept only on hetzner, so it can’t be shown here." }
    ] })).unwrap();
    let window = cx.add_window(move |_, cx| FormSheet::new(client, false, target, form, cx));
    let sheet = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(800.), px(700.)));
    sheet.update(cx, |sheet, cx| sheet.start(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "settings-form-password-show"));
    click(cx, "settings-form-password-field");
    cx.simulate_input("new-pass");
    assert!(shown(cx, "settings-form-password-show"));
    assert!(the_box.seen.lock().unwrap().iter().all(|seen| !seen.route().ends_with("/values")));
}

/// Cancelled, or not you: nothing's read, nothing shows, and nothing's said (no error).
#[gpui::test]
fn show_cancelled_reads_nothing_and_says_nothing(cx: &mut TestAppContext) {
    let check = Check::answering(Answer::No);
    let (the_box, sheet, cx) = open_with(cx, None, Some(check.seeing()), None);
    click(cx, "settings-form-password-show");
    assert_eq!(check.asked().len(), 1);
    assert!(the_box.seen.lock().unwrap().iter().all(|seen| seen.route() != SHOWN), "nothing read");
    assert_eq!(value(&sheet, cx, "password"), json!(""));
    assert!(!sheet.read_with(cx, |sheet, _| sheet.reveals("password")));
    assert_eq!(sheet.read_with(cx, |sheet, _| (sheet.refused().map(str::to_owned), sheet.quiet().is_some())), (None, false));
    // (And it isn't approved for later.)
    click(cx, "settings-form-password-show");
    assert_eq!(check.asked().len(), 2);
}

/// The check couldn't ask at all: nothing's read, and one quiet line says so.
#[gpui::test]
fn show_says_quietly_when_the_check_cant_ask(cx: &mut TestAppContext) {
    let check = Check::answering(Answer::CantAsk);
    let (the_box, sheet, cx) = open_with(cx, None, Some(check.seeing()), None);
    click(cx, "settings-form-password-show");
    assert!(the_box.seen.lock().unwrap().iter().all(|seen| seen.route() != SHOWN), "nothing read");
    assert_eq!(value(&sheet, cx, "password"), json!(""));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.refused().map(str::to_owned)), None);
    // Under the field whose eye was pressed, not in the footer; gone once something's typed.
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.quiet().map(|(at, words)| (at.to_owned(), words.to_owned()))), Some(("password".to_owned(), "Couldn’t check that it’s you, so it isn’t shown.".to_owned())));
    assert!(shown(cx, "settings-form-quiet"));
    click(cx, "settings-form-password-field");
    cx.simulate_input("x");
    assert!(sheet.read_with(cx, |sheet, _| sheet.quiet().is_none()) && !shown(cx, "settings-form-quiet"));
}

/// A Mac without a password has nothing to ask with: the value shows as it would without one.
#[gpui::test]
fn show_reads_the_kept_value_on_a_mac_without_a_password(cx: &mut TestAppContext) {
    let check = Check::answering(Answer::NoCheck);
    let (_, sheet, cx) = open_with(cx, None, Some(check.seeing()), None);
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!("kept pass"));
}

/// A shared value on another computer's page is read from this computer's own copy, never from
/// that computer (it sends values only to the app on itself); where this window doesn't reach
/// Kuvo on this computer, nothing's read and one quiet line says why.
#[gpui::test]
fn a_shared_value_on_another_computers_page_is_read_from_this_computers_copy(cx: &mut TestAppContext) {
    let own = ThingsBox { stand_in: StandIn::at(Replies::Never, NOW), seen: Arc::default(), stale: Arc::default(), elsewhere: false };
    let check = Check::answering(Answer::Yes);
    let (there, sheet, cx) = open_with(cx, None, Some(check.seeing()), Some(Some(own.clone())));
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!("kept pass"));
    assert_eq!(own.seen.lock().unwrap().iter().filter(|seen| seen.route() == SHOWN).count(), 1, "read here");
    assert!(there.seen.lock().unwrap().iter().all(|seen| seen.route() != SHOWN), "never from the other computer");
}

/// An older box on another computer (one that doesn't say `local`) isn't asked for a value over
/// the relay either: it's read from this computer's copy.
#[gpui::test]
fn an_older_box_elsewhere_isnt_asked_for_a_value(cx: &mut TestAppContext) {
    let own = ThingsBox { stand_in: StandIn::at(Replies::Never, NOW), seen: Arc::default(), stale: Arc::default(), elsewhere: false };
    let check = Check::answering(Answer::Yes);
    let (there, sheet, cx) = open_with_box(cx, Some(check.seeing()), true, own.clone());
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!("kept pass"));
    assert_eq!(own.seen.lock().unwrap().iter().filter(|seen| seen.route() == SHOWN).count(), 1, "read here");
    assert!(there.seen.lock().unwrap().iter().all(|seen| seen.route() != SHOWN), "never from the other computer");
}

#[gpui::test]
fn a_shared_value_isnt_read_where_this_window_doesnt_reach_this_computer(cx: &mut TestAppContext) {
    let check = Check::answering(Answer::Yes);
    let (there, sheet, cx) = open_with(cx, None, Some(check.seeing()), Some(None));
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!(""));
    assert!(check.asked().is_empty() && there.seen.lock().unwrap().iter().all(|seen| seen.route() != SHOWN));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.quiet().map(|(_, words)| words.to_owned())).as_deref(), Some("This value is shown from Kuvo on this computer, which this window doesn’t reach."));
}

#[gpui::test]
fn a_field_that_makes_sure_its_you_first_says_why_and_goes_as_it_opened(cx: &mut TestAppContext) {
    let (the_box, sheet, cx) = open(cx);
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.field_why("who")).as_deref(), Some(if cfg!(target_os = "macos") { "This needs Touch ID or your computer’s password, which this app can’t ask for here yet." } else { "This needs your computer’s password, which this app can’t ask for here yet." }));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.field_why("password")), None);
    click(cx, "settings-form-who-field");
    cx.simulate_input("Everyone");
    click(cx, "settings-form-submit");
    assert_eq!(the_box.bodies("POST", FORM)[0]["values"]["who"], json!("Only me"));
}

/// Where the app can ask: a field, or a choice, that lets something use what's yours more asks
/// before it's sent; what doesn't asks nothing; not you, nothing's sent.
#[gpui::test]
fn what_lets_it_be_used_more_asks_its_you_before_its_sent(cx: &mut TestAppContext) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (the_box, sheet, cx) = open_where(cx, Some((false, asked.clone())));
    // Nothing more: sent, nothing asked.
    click(cx, "settings-form-submit");
    assert!(asked.lock().unwrap().is_empty());
    assert_eq!(the_box.bodies("POST", FORM).len(), 1);
    // Everyone (a verified choice): asked; not you, not sent.
    sheet.update(cx, |sheet, cx| sheet.pick("share", json!("all"), cx));
    cx.run_until_parked();
    click(cx, "settings-form-submit");
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert_eq!(the_box.bodies("POST", FORM).len(), 1, "not you: nothing sent");
    assert!(sheet.read_with(cx, |sheet, _| sheet.refused().is_some_and(|said| said.contains("wasn’t confirmed"))));
}

/// An item deleted on another computer while its sheet shows its kept password: the password goes
/// from the sheet as it finds out, and what was typed stays.
#[gpui::test]
fn a_shown_value_goes_with_the_item_it_was_read_from(cx: &mut TestAppContext) {
    let mut page = vault_page("l1", Some(("GitHub", "octo@example.com", "e1")), 0);
    page["groups"][0]["rows"][0]["items"][0]["actions"][0]["form"]["fields"][2]["shows"] = json!({ "route": SHOWN, "field": "password" });
    let (vault, sheet, cx) = open_vault(cx, Appearance::Light, page, "item-v_abcdefghij", "edit");
    vault.stand_in.show_vault();
    type_in(&sheet, cx, "username", "me@example.com");
    click(cx, "settings-form-password-show");
    assert_eq!(value(&sheet, cx, "password"), json!("stand-in-password-abcdefghij"));
    vault.becomes(vault_page("l2", None, 0));
    click(cx, "settings-form-submit");
    assert!(sheet.read_with(cx, |sheet, _| sheet.is_stale() && !sheet.reveals("password")));
    assert_eq!((value(&sheet, cx, "password"), value(&sheet, cx, "username")), (json!(""), json!("me@example.com")));
    assert!(!shown(cx, "settings-form-password-show"), "nothing to read again");
}

/// A form whose row was removed while it was open (another computer deleted the item) says so and
/// sends nothing, then or later.
#[gpui::test]
fn a_form_whose_row_was_removed_says_so_and_sends_nothing(cx: &mut TestAppContext) {
    let (the_box, sheet, cx) = open(cx);
    the_box.stale.store(true, std::sync::atomic::Ordering::Relaxed);
    click(cx, "settings-form-submit");
    assert!(sheet.read_with(cx, |sheet, _| sheet.is_stale()));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.refused().map(str::to_owned)).as_deref(), Some("This was removed while it was open, so there’s nothing to save it to."));
    assert!(!sheet.read_with(cx, |sheet, _| sheet.is_ready()));
    the_box.stale.store(false, std::sync::atomic::Ordering::Relaxed);
    sheet.update(cx, |sheet, cx| sheet.submit(cx));
    cx.run_until_parked();
    assert_eq!(the_box.bodies("POST", FORM).len(), 1, "sent once: there's nothing to send it to");
    // Typing keeps saying so.
    click(cx, "settings-form-pin-field");
    cx.simulate_input("12345");
    assert!(sheet.read_with(cx, |sheet, _| sheet.refused().is_some_and(|said| said.contains("nothing to save it to"))));
}

/// A stand-in Vault whose page changes while a sheet is open (another computer, a bot): each save
/// and check is held to the revision its form is at now (the form's own, else its row's), and
/// refused `409` with the page as it is, as a box does. Its add sheets have no revision of their
/// own, as a box from before #5844 sent them, so they're held to the whole list's.
#[derive(Clone)]
struct MovingVault {
    stand_in: StandIn,
    page: Arc<Mutex<Value>>,
    seen: Arc<Mutex<Vec<Request>>>,
}

const VAULT: &str = "kuvo/settings/vault/";

impl MovingVault {
    fn now(&self) -> Value {
        self.page.lock().unwrap().clone()
    }

    fn becomes(&self, page: Value) {
        *self.page.lock().unwrap() = page;
    }

    /// What was sent to save (not to check), in order.
    fn saved(&self) -> Vec<Value> {
        self.seen.lock().unwrap().iter().filter(|seen| seen.method == "POST" && seen.route().starts_with(VAULT) && !seen.route().ends_with("/check")).filter_map(|seen| seen.body.clone()).collect()
    }
}

impl Transport for MovingVault {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        self.seen.lock().unwrap().push(request.clone());
        let Some(rest) = request.route().strip_prefix(VAULT).filter(|_| request.method == "POST").map(str::to_owned) else { return self.stand_in.send(request) };
        let (rest, checking) = rest.strip_suffix("/check").map_or((rest.as_str(), false), |rest| (rest, true));
        let (row, action) = rest.split_once('/').expect("a row and its action");
        let now = self.now();
        let page: kuvo_box::settings_pages::Page = serde_json::from_value(now.clone()).unwrap();
        let revision = page.action(row, action).and_then(|(row, action)| Some(action.form.as_ref()?.revision.clone().unwrap_or_else(|| row.revision.clone())));
        let was = request.body.as_ref().and_then(|body| body["was"].as_str()).map(str::to_owned);
        if revision.is_none() || revision != was {
            return answer(409, json!({ "message": "It changed since you read it.", "page": now }));
        }
        if checking { answer(200, json!({ "fields": [], "ready": true })) } else { answer(200, now) }
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.stand_in.open(request, hold)
    }

    fn streams(&self) -> bool {
        false
    }

    fn here(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        "this Mac".into()
    }
}

/// A Vault page: its Items list at revision `list` (Add…'s API Key with no revision of its own),
/// and GitHub's sign-in as `item` (its name and username), whose Edit… is at revision `edit`.
fn vault_page(list: &str, item: Option<(&str, &str, &str)>, more: usize) -> Value {
    let mut items: Vec<Value> = item.map(|(name, username, edit)| json!({ "id": "item-v_abcdefghij", "title": name, "kind": "actions", "revision": format!("row-{edit}"), "actions": [
        { "id": "edit", "title": "Edit…", "form": { "title": name, "submit": "Save", "revision": edit, "note": "A value left empty stays as it is.", "fields": [
            { "id": "name", "title": "Name", "kind": "text", "value": name },
            { "id": "username", "title": "Username", "kind": "text", "value": username },
            { "id": "password", "title": "Password", "kind": "secret", "placeholder": "Unchanged" }
        ] } }
    ] })).into_iter().collect();
    items.extend((0..more).map(|n| json!({ "id": format!("item-v_more{n:05}"), "title": format!("TEST_KEY_{n}"), "kind": "actions", "revision": format!("more-{n}") })));
    json!({ "id": "vault", "title": "Vault", "groups": [{ "id": "items", "title": "Items", "rows": [{
        "id": "items", "title": "Items", "kind": "list", "revision": list, "items": items,
        "add": { "id": "add", "title": "Add…", "menu": [{ "id": "add-key", "title": "API Key", "icon": "key", "form": { "title": "Add API Key", "submit": "Save", "fields": [
            { "id": "name", "title": "Name", "kind": "text", "value": "", "placeholder": "OpenAI, or OPENAI_API_KEY" },
            { "id": "value", "title": "Key", "kind": "secret", "placeholder": "Paste the key", "mono": true },
            { "id": "who", "title": "Who can use it", "kind": "choice", "value": "bots", "choices": [{ "id": "bots", "title": "My Bots" }, { "id": "nobody", "title": "Nobody for Now" }] }
        ] } }] }
    }] }] })
}

/// A sheet over the Vault page `page`, opened from its row `row`'s `action`, as the app opens one.
fn open_vault<'a>(cx: &'a mut TestAppContext, appearance: Appearance, page: Value, row: &str, action: &str) -> (MovingVault, Entity<FormSheet>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(appearance, cx);
        kuvo::bind_keys(cx);
    });
    let the_box = MovingVault { stand_in: StandIn::at(Replies::Never, NOW), page: Arc::new(Mutex::new(page.clone())), seen: Arc::default() };
    let read: kuvo_box::settings_pages::Page = serde_json::from_value(page).unwrap();
    let (at, found) = read.action(row, action).expect("the action");
    let form = found.form.clone().expect("its form");
    let target = Target { section: "vault".into(), row: row.into(), was: form.revision.clone().unwrap_or_else(|| at.revision.clone()), action: action.into() };
    let client = BoxClient::new(the_box.clone());
    let window = cx.add_window(move |_, cx| FormSheet::new(client, false, target, form, cx));
    let sheet = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(800.), px(1000.)));
    sheet.update(cx, |sheet, cx| sheet.start(cx));
    cx.run_until_parked();
    (the_box, sheet, cx)
}

fn type_in(sheet: &Entity<FormSheet>, cx: &mut VisualTestContext, field: &str, text: &str) {
    sheet.update(cx, |sheet, cx| sheet.set_text(field, text, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn an_older_computers_vault_offers_every_bot_it_sent(cx: &mut TestAppContext) {
    let mut page = vault_page("list", Some(("GitHub", "octo", "edit")), 0);
    page["groups"][0]["rows"][0]["items"][0]["actions"][0] = json!({
        "id": "who", "title": "Who Can Use It…", "form": { "title": "GitHub", "submit": "Save", "fields": [
            { "id": "bot-bot_fixture", "title": "Builder", "kind": "choice", "value": "ask",
              "choices": [{"id": "ask", "title": "Ask"}, {"id": "no", "title": "No"}] },
            { "id": "add-bot", "title": "Add", "kind": "choice", "value": "none",
              "choices": [{"id": "none", "title": "None"}, {"id": "bot_named", "title": "bot_fixture"}] }
        ] }
    });
    let (_, sheet, cx) = open_vault(cx, Appearance::Light, page, "item-v_abcdefghij", "who");
    click(cx, "settings-form-bot-bot_fixture-no");
    click(cx, "settings-form-add-bot-bot_named");
    let values = sheet.read_with(cx, |sheet, cx| sheet.values(cx));
    assert_eq!(values["bot-bot_fixture"], "no");
    assert_eq!(values["add-bot"], "bot_named");
}

/// #7087: with many bots, on several computers, the ones that may use a key are found by their name or
/// their computer and picked with the keyboard or a click. Who's picked is said whatever is searched
/// for, and stays picked as another computer's bots are heard of while the sheet is open.
#[gpui::test]
fn some_of_many_bots_are_searched_for_and_picked(cx: &mut TestAppContext) {
    let page = |list: &str, count: usize| {
        let mut page = vault_page(list, None, 0);
        let who = &mut page["groups"][0]["rows"][0]["add"]["menu"][0]["form"]["fields"][2];
        who["choices"] = json!([{ "id": "bots", "title": "My Bots" }, { "id": "some", "title": "Only Some" }, { "id": "nobody", "title": "Nobody for Now" }]);
        who["many"] = json!({ "id": "bots", "on": "some", "value": [], "choices": (0..count).map(|at| {
            let mut bot = json!({ "id": format!("bot_{at}"), "title": format!("Helper {at}") });
            bot["place"] = json!(if at % 4 == 0 { "Mac mini" } else { "This Mac" });
            if at % 4 == 0 { bot["line"] = json!("Mac mini"); }
            bot
        }).collect::<Vec<_>>() });
        page
    };
    // A few stand side by side, each with its computer.
    let (vault, sheet, cx) = open_vault(cx, Appearance::Light, page("l1", 6), "items", "add-key");
    type_in(&sheet, cx, "name", "OPENAI_API_KEY");
    type_in(&sheet, cx, "value", "sk-test-only");
    click(cx, "settings-form-who-some");
    assert!(cx.debug_bounds("settings-form-bots-bot_4-line").is_some());
    assert!(cx.debug_bounds("settings-form-bots-bot_1-line").is_none());
    click(cx, "settings-form-bots-bot_4");
    // Another computer's are heard of, and it's checked again: a list now, what's picked still picked.
    // (One of this computer's was deleted meanwhile: it goes. One that's picked stays to be seen.)
    let mut now = page("l2", 32);
    now["groups"][0]["rows"][0]["add"]["menu"][0]["form"]["fields"][2]["many"]["choices"].as_array_mut().unwrap().retain(|bot| bot["id"] != "bot_4" && bot["id"] != "bot_5");
    vault.becomes(now);
    type_in(&sheet, cx, "name", "OPENAI_KEY");
    let search = |cx: &mut VisualTestContext, text: &str| {
        sheet.update(cx, |sheet, cx| sheet.search_picks(text, cx));
        cx.run_until_parked();
    };
    search(cx, "helper 5");
    assert!(cx.debug_bounds("settings-form-bots-bot_5").is_none());
    search(cx, "MAC MINI");
    assert!(cx.debug_bounds("settings-form-bots-bot_8").is_some() && cx.debug_bounds("settings-form-bots-bot_9").is_none(), "found by its computer");
    search(cx, "this mac");
    assert!(cx.debug_bounds("settings-form-bots-bot_9").is_some() && cx.debug_bounds("settings-form-bots-bot_8").is_none(), "this one's too");
    search(cx, "helper 9");
    assert!(cx.debug_bounds("settings-form-bots-bot_9").is_some() && cx.debug_bounds("settings-form-bots-bot_4").is_none());
    let at = cx.debug_bounds("settings-form-picks-search").expect("its search").center();
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_keystrokes("enter");
    assert!(vault.saved().is_empty(), "Return picks, and saves nothing");
    search(cx, "helper 2");
    cx.simulate_keystrokes("down enter");
    assert_eq!(sheet.read_with(cx, |sheet, cx| sheet.values(cx))["bots"], json!(["bot_4", "bot_9", "bot_20"]));
    assert!(cx.debug_bounds("settings-form-picks-picked").is_some());
    // Escape empties the search first; the sheet stays.
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("settings-form-bots-bot_0").is_some());
    search(cx, "helper 4");
    click(cx, "settings-form-bots-bot_4");
    click(cx, "settings-form-submit");
    assert_eq!(vault.saved().last().expect("saved")["values"]["bots"], json!(["bot_9", "bot_20"]));
}

/// #5844: an API key added while the Vault changes elsewhere (another computer, a bot) saves. The
/// sheet reads its form again from the page the box answers with, quietly, keeping what was typed,
/// as it's checked and as it's saved, and it's never left with Save off; what it adds goes on top
/// of the Vault as it is.
#[gpui::test]
fn an_api_key_is_added_though_the_vault_changed_while_its_sheet_was_open(cx: &mut TestAppContext) {
    let (vault, sheet, cx) = open_vault(cx, Appearance::Light, vault_page("l1", None, 0), "items", "add-key");
    // Meanwhile a key is added on another computer: the list moves.
    vault.becomes(vault_page("l2", None, 1));
    type_in(&sheet, cx, "name", "OPENAI_API_KEY");
    type_in(&sheet, cx, "value", "sk-test-only");
    sheet.read_with(cx, |sheet, _| {
        assert_eq!((sheet.refused(), sheet.reread(), sheet.was()), (None, None, "l2"), "read again, quietly");
        assert!(sheet.is_ready(), "Save is on");
    });
    // And again, between the check and Save: it's sent again at once, from the Vault as it is.
    vault.becomes(vault_page("l3", None, 2));
    click(cx, "settings-form-submit");
    let saved = vault.saved();
    assert_eq!(saved.len(), 2, "refused once, then saved");
    assert_eq!(saved[1]["was"], "l3");
    assert_eq!((saved[1]["values"]["name"].as_str(), saved[1]["values"]["value"].as_str(), saved[1]["values"]["who"].as_str()), (Some("OPENAI_API_KEY"), Some("sk-test-only"), Some("bots")));
    sheet.read_with(cx, |sheet, _| assert_eq!((sheet.refused(), sheet.reread()), (None, None)));
}

/// #5844: an edit of an item that changed elsewhere while its sheet was open isn't sent from what
/// it opened with. It's read again: what changed there and not here shows as it is now, what was
/// typed is kept, the line says which, and Save sends it from the item as it is, nothing retyped.
#[gpui::test]
fn an_edit_that_collides_is_read_again_and_saved_without_retyping(cx: &mut TestAppContext) {
    let (vault, sheet, cx) = open_vault(cx, Appearance::Light, vault_page("l1", Some(("GitHub", "octo@example.com", "e1")), 0), "item-v_abcdefghij", "edit");
    type_in(&sheet, cx, "username", "me@example.com");
    type_in(&sheet, cx, "password", "new-test-pass");
    // Meanwhile, on another computer: renamed, and its username changed.
    vault.becomes(vault_page("l2", Some(("GitHub (work)", "hubot@example.com", "e2")), 0));
    click(cx, "settings-form-submit");
    sheet.read_with(cx, |sheet, cx| {
        assert_eq!(sheet.reread(), Some("Changed while this was open: Name and Username. What you typed in Username is kept; the rest is shown as it is now."));
        assert_eq!((sheet.refused(), sheet.was(), sheet.is_stale()), (None, "e2", false));
        let values = sheet.values(cx);
        assert_eq!((values["name"].as_str(), values["username"].as_str(), values["password"].as_str()), (Some("GitHub (work)"), Some("me@example.com"), Some("new-test-pass")));
        assert!(sheet.is_ready(), "Save is on again");
    });
    assert!(shown(cx, "settings-form-reread") && !shown(cx, "settings-form-refused"));
    assert_eq!(vault.saved().len(), 1, "not sent again by itself");
    click(cx, "settings-form-submit");
    let saved = vault.saved();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1], json!({ "was": "e2", "values": { "name": "GitHub (work)", "username": "me@example.com", "password": "new-test-pass" } }));
}

#[gpui::test]
fn a_secret_only_conflict_warns_even_during_check_and_waits_for_save(cx: &mut TestAppContext) {
    let page = |revision| vault_page("list", Some(("GitHub", "octo", revision)), 0);
    let (vault, sheet, cx) = open_vault(cx, Appearance::Light, page("e1"), "item-v_abcdefghij", "edit");
    vault.becomes(page("e2"));
    type_in(&sheet, cx, "password", "draft");
    assert!(shown(cx, "settings-form-reread"));
    assert!(!shown(cx, "settings-form-not-saved"));
    assert!(vault.saved().is_empty());
    vault.becomes(page("e3"));
    click(cx, "settings-form-submit");
    assert_eq!(vault.saved().len(), 1);
    assert!(shown(cx, "settings-form-not-saved"));
    sheet.read_with(cx, |sheet, cx| {
        assert!(sheet.is_ready());
        assert!(sheet.values(cx)["password"] == "draft");
    });
    click(cx, "settings-form-submit");
    let saved = vault.saved();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1]["was"], "e3");
    assert!(saved[1]["values"]["password"] == "draft");
}

/// The words when a form is read again: which fields changed, and what became of each.
#[test]
fn the_line_says_what_changed_and_what_became_of_what_was_typed() {
    let words = |changed: &[&str], kept: &[&str], saving: bool, touched: bool| {
        let names = |list: &[&str]| list.iter().map(|each| each.to_string()).collect::<Vec<_>>();
        kuvo::settings::form::changed_words(&names(changed), &names(kept), saving, touched)
    };
    assert_eq!(words(&["Username"], &[], false, false).as_deref(), Some("Changed while this was open: Username. It’s shown as it is now."));
    assert_eq!(words(&["Name", "Site"], &[], true, true).as_deref(), Some("Changed while this was open: Name and Site. They’re shown as they are now; your changes are kept."));
    assert_eq!(words(&["Name"], &["Name"], true, true).as_deref(), Some("Changed while this was open: Name. Yours is kept and replaces it when you save."));
    assert_eq!(words(&["Name", "Site", "Username"], &["Name", "Site", "Username"], true, true).as_deref(), Some("Changed while this was open: Name, Site and Username. Yours are kept and replace them when you save."));
    assert_eq!(words(&[], &[], true, true).as_deref(), Some("This changed while it was open, so it wasn’t saved. Check it, then save again."));
    assert_eq!(words(&["Username", "Name"], &["Name"], true, true).as_deref(), Some("Changed while this was open: Username and Name. What you typed in Name is kept; the rest is shown as it is now."), "in the form's order");
    assert_eq!(words(&[], &[], false, true), None, "nothing shown changed, nothing saved: read again quietly");
}

#[gpui::test]
fn a_field_locked_on_reread_stops_accepting_edits(cx: &mut TestAppContext) {
    let (vault, sheet, cx) = open_vault(cx, Appearance::Light, vault_page("l1", Some(("Example", "old", "e1")), 0), "item-v_abcdefghij", "edit");
    let mut fresh = vault_page("l2", Some(("Example", "old", "e2")), 0);
    fresh["groups"][0]["rows"][0]["items"][0]["actions"][0]["form"]["fields"][1]["can"] = json!({"why":"Locked"});
    vault.becomes(fresh);
    type_in(&sheet, cx, "name", "Mine");
    click(cx, "settings-form-username-field");
    cx.simulate_input("more");
    assert_eq!(value(&sheet, cx, "username"), "old");
    assert_eq!(value(&sheet, cx, "name"), "Mine");
    vault.becomes(vault_page("l3", Some(("Example", "old", "e3")), 0));
    type_in(&sheet, cx, "name", "Still mine");
    click(cx, "settings-form-username-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("editable");
    assert_eq!(value(&sheet, cx, "username"), "editable");
}
