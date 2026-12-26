//! A form a box's settings ask to be filled in before an action (PROTOCOL.md, "A box's settings",
//! `settings.flows`): a sheet over the page with the box's title, its fields in order (a line of
//! text, several, a pick, a switch, a folder, names with values, a secret, a file of this
//! computer's), the box's words under each as you type (`…/check`, a moment after typing stops,
//! never with a secret: [`for_check`]), and its button. Vault access uses a list and picker over
//! the same form. What's checked, filled in, refused and done is the box's.

mod access;
mod picks;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Render, SharedString,
    Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::settings_pages::{Changed, Check, Checked, Choice, Field, FieldKind, FieldWords, Folder, Form, MOST_FILE_BYTES, Many, Sent, WordsTone, file_value, for_check};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextField, TextFieldEvent, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu},
    small::{Switch, spinner},
    theme::{radius, space},
};
use serde_json::{Map, Value, json};

use kuvo_box::accounts::said;

use crate::confirm_you::Answer;

/// The most choices a `choice` field shows side by side; more are a menu.
const MOST_SEGMENTS: usize = 4;

/// Said, quietly, under the field, when the system's check (Touch ID, Windows Hello) couldn't ask
/// at all.
const CANT_ASK: &str = "Couldn’t check that it’s you, so it isn’t shown.";

/// Said, quietly, when a value is read from this computer's own copy but this app doesn't reach
/// Kuvo on this computer.
const NOT_HERE: &str = "This value is shown from Kuvo on this computer, which this window doesn’t reach.";

/// What's said when what a form changes was removed while it was open: there's nothing to save to.
const REMOVED: &str = "This was removed while it was open, so there’s nothing to save it to.";

/// What's said when Save found it changed, though nothing it shows did: read again, not sent.
const NOT_SAVED: &str = "This changed while it was open, so it wasn’t saved. Check it, then save again.";

/// What's said when it changed again each time it was read: it waits for Save.
const KEEPS_CHANGING: &str = "This keeps changing while it’s open. Check it, then save again.";

/// The line when a form was read again because what it shows changed while it was open: which
/// fields changed (`changed`, in the form's order), and what became of each (those in `kept` keep
/// what was typed, which takes the new value's place when it's saved; the rest show the new value).
/// None where nothing shown changed and it wasn't being saved (read again quietly).
pub fn changed_words(changed: &[String], kept: &[String], saving: bool, touched: bool) -> Option<String> {
    let joined = |names: &[String]| match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let what = match (changed.len() - kept.len(), kept.len()) {
        (0, 0) => return saving.then(|| NOT_SAVED.to_owned()),
        (1, 0) => format!("It’s shown as it is now{}", if touched { "; your changes are kept." } else { "." }),
        (_, 0) => format!("They’re shown as they are now{}", if touched { "; your changes are kept." } else { "." }),
        (0, 1) => "Yours is kept and replaces it when you save.".to_owned(),
        (0, _) => "Yours are kept and replace them when you save.".to_owned(),
        _ => format!("What you typed in {} is kept; the rest is shown as it is now.", joined(kept)),
    };
    Some(format!("Changed while this was open: {}. {what}", joined(changed)))
}

/// Where this app can make sure it's you, a form's `verified` fields are changed here, asked
/// first: each one's value as it opened kept in `verified` (one already there stays as it was).
fn asks_first(form: &mut Form, can_ask: bool, verified: &mut HashMap<String, Value>) {
    if !can_ask {
        return;
    }
    for field in form.fields.iter_mut().filter(|field| field.verified && field.why_not().is_none()) {
        verified.entry(field.id.clone()).or_insert_with(|| field.value.clone().unwrap_or(Value::Null));
        field.verified = false;
    }
}

/// A field's value as the form holds it when it opens with the box's value (a secret's, empty).
fn as_opened(field: &Field) -> Value {
    match field.kind {
        FieldKind::Text | FieldKind::Lines | FieldKind::Folder => Value::String(text_of(field.value.as_ref())),
        FieldKind::Secret => Value::String(String::new()),
        FieldKind::Pairs => Value::Array(pairs_of(field.value.as_ref()).into_iter().map(|(key, value)| json!({ "key": key, "value": value })).collect()),
        _ => field.value.clone().unwrap_or(Value::Null),
    }
}

/// How long after the last key the values are checked.
const SETTLE: Duration = Duration::from_millis(300);

/// What the sheet came to, for the page under it.
pub enum FormEvent {
    /// Sent and done: the page as the box has it now.
    Done(Changed),
    /// What it shows changed since it opened: the page as it is now (the sheet stays).
    Stale(kuvo_box::settings_pages::Page),
    Cancelled,
    /// Its button opens a sign-in sheet for what's picked, and nothing is sent.
    SignIn(Box<kuvo_box::settings_pages::AccountAction>),
    /// Its Delete: what the form changes goes, by that action of its row, which asks first.
    Deletes(String),
    /// Its button pressed on one that takes its time (`behind`): sent by the page, whose row says
    /// how it goes.
    Behind { at_revision: String, action: String, values: Map<String, Value> },
    /// A folder field's Choose…: the page's picker, starting at `start`.
    ChooseFolder { field: String, words: Folder, start: String },
}

/// Where the form's values go: the section, the row and the revision it was read at, the action.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub section: String,
    pub row: String,
    pub was: String,
    pub action: String,
}

/// A `pairs` field's rows: each name's field and its value's.
type Pairs = Vec<(Entity<TextField>, Entity<TextField>)>;

pub struct FormSheet {
    client: BoxClient,
    live: bool,
    target: Target,
    form: Form,
    access_picker: Option<access::Picker>,
    picks: Option<picks::Picks>,
    /// The values of the fields without a text field (a pick, a switch).
    values: Map<String, Value>,
    texts: HashMap<String, Entity<TextField>>,
    pairs: HashMap<String, Pairs>,
    /// Secrets whose text shows (Show), by field. A secret's text lives only in its text field.
    revealed: HashSet<String>,
    checked: Option<Checked>,
    refused: Option<String>,
    sending: bool,
    checking: Option<Task<()>>,
    work: Option<Task<()>>,
    /// What makes sure it's you (Touch ID, or the computer's password) before Show reads a kept
    /// value, or a `verified` field's change is sent; none where this app can't ask.
    confirm: Option<crate::confirm_you::ConfirmYou>,
    /// The `verified` fields, by id, with the values they opened with: a change to one asks first.
    verified: HashMap<String, Value>,
    /// What it changes was removed while it was open: nothing's sent.
    stale: bool,
    /// What it shows changed while it was open, and it was read again: which fields, and what
    /// became of what was typed in them (a quiet line where the refusals go).
    reread: Option<(&'static str, String)>,
    /// Each field's value as it was read last (as it opened, or read again): what's been typed
    /// or picked since is what differs from it.
    opened: Map<String, Value>,
    /// Times read again in a row with no check answered between.
    rereads: u8,
    /// An add was sent again, once, after it was read again.
    resent: bool,
    /// Sent once the check that's under way says it's ready (an add read again as it was sent).
    send_when_checked: bool,
    /// The field whose kept value is being read (Show), and its read: dropped, its answer lands
    /// nowhere.
    showing: Option<(String, Task<()>)>,
    /// This computer's own box, where a shared value's copy is read (`shows.local`); none where
    /// this window doesn't reach it.
    own: Option<BoxClient>,
    /// One quiet line about Show (the check couldn't ask), under the field whose eye was pressed:
    /// never an error. It goes when Show is pressed again or something's typed.
    quiet: Option<(String, String)>,
    /// What Show read into each field, as it read it: never sent back (Save leaves a field still
    /// holding it empty, "unchanged"), and gone again on Hide, so the next Show asks again.
    read: HashMap<String, String>,
    picking: Option<Task<()>>,
    focus: FocusHandle,
    wants_focus: bool,
    subscriptions: Vec<Subscription>,
    /// A pasted SSH key, checked as it's pasted through the vault's own route (its form's check is
    /// sent secrets as dots): the text checked, and what the box said of it, once it has.
    key_check: Option<(String, Option<Result<kuvo_box::vault::SshKey, String>>)>,
    checking_key: Option<Task<()>>,
    /// The last check didn't reach the box (not its answer): asked again, not kept.
    key_retry: bool,
    /// Add was pressed before the key's check came: it goes once the box says the key is fine.
    submit_when_checked: bool,
    /// Something was typed or picked since it opened: a click outside doesn't throw it away.
    touched: bool,
}

/// The vault's SSH key field, which the box checks as it's pasted (`vault.ssh-key-check`).
const PRIVATE_KEY: &str = "private_key";

impl EventEmitter<FormEvent> for FormSheet {}

/// The choices that aren't a model, in the order its picker has them ahead of the models. (One this
/// computer doesn't offer, still chosen, is one too.)
pub(super) fn unmodelled(choices: &[Choice]) -> impl Iterator<Item = &Choice> {
    choices.iter().filter(|choice| choice.model.is_none())
}

pub(super) fn choice_catalog(choices: &[Choice], chosen: &str) -> crate::model_picker::Catalog {
    let offered = kuvo_box::models::Offered {
        providers: choices.iter().filter_map(|choice| choice.model_provider.clone()).collect(),
        models: choices.iter().filter_map(|choice| {
            let model = choice.model.as_ref()?;
            Some(kuvo_box::models::OfferedModel { provider_id: model.provider_id.clone(), id: model.id.clone(), name: choice.title.clone(), side: kuvo_box::models::Side::Engine, efforts: Vec::new(), aliases: Vec::new(), retiring: false, hidden: false, free: false, speeds: Vec::new() })
        }).collect(),
        ..Default::default()
    };
    let mut catalog = crate::model_picker::Catalog::new(&offered, |_| true);
    for entry in &mut catalog.entries {
        let choice = choices.iter().find(|choice| choice.model.as_ref().is_some_and(|model| entry.is(&model.provider_id, &model.id)));
        if let Some(place) = choice.and_then(|choice| choice.place.as_ref()) {
            entry.detail = Some(entry.detail.as_ref().map_or_else(|| place.clone(), |detail| format!("{detail} · {place}")).into());
        }
    }
    unmodelled(choices).fold(catalog, |catalog, unset| catalog.with_unset(unset.title.clone(), unset.line.clone().unwrap_or_default(), unset.id == chosen))
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Why a field can't be changed here, drawn under it: the box's words (`can`), or that it makes
/// sure it's you first (`verified`), which this app can't yet.
fn why_of(field: &Field) -> Option<String> {
    field.why_not().filter(|why| !why.is_empty()).map(str::to_owned).or_else(|| field.verified.then(|| super::described::VERIFIED_ELSEWHERE.to_owned()))
}

/// Whether a field is drawn as it opened, not to be changed here (its value is sent as it was).
fn is_locked(field: &Field) -> bool {
    field.why_not().is_some() || field.verified
}

/// A field whose text wraps: one of lines, or a value in type to read whole and not change (a
/// public key).
fn wraps(field: &Field) -> bool {
    field.kind == FieldKind::Lines || (field.mono && is_locked(field))
}

fn pairs_of(value: Option<&Value>) -> Vec<(String, String)> {
    value.and_then(Value::as_array).map(|list| list.iter().map(|each| (text_of(each.get("key")), text_of(each.get("value")))).collect()).unwrap_or_default()
}

impl FormSheet {
    pub fn new(client: BoxClient, live: bool, target: Target, mut form: Form, cx: &mut Context<Self>) -> FormSheet {
        // Where this app can make sure it's you, a `verified` field is changed here, asked first.
        let confirm = crate::confirm_you::ConfirmYou::of(cx);
        let mut verified = HashMap::new();
        asks_first(&mut form, confirm.is_some(), &mut verified);
        let mut sheet = FormSheet {
            confirm,
            verified,
            stale: false,
            reread: None,
            opened: Map::new(),
            rereads: 0,
            resent: false,
            send_when_checked: false,
            client,
            live,
            target,
            values: Map::new(),
            texts: HashMap::new(),
            pairs: HashMap::new(),
            revealed: HashSet::new(),
            checked: None,
            refused: None,
            sending: false,
            checking: None,
            work: None,
            showing: None,
            own: None,
            quiet: None,
            read: HashMap::new(),
            picking: None,
            focus: cx.focus_handle(),
            wants_focus: true,
            subscriptions: Vec::new(),
            key_check: None,
            checking_key: None,
            key_retry: false,
            submit_when_checked: false,
            touched: false,
            form: form.clone(),
            access_picker: None,
            picks: None,
        };
        for field in &form.fields {
            sheet.set_up(field, cx);
        }
        sheet.opened = form.fields.iter().map(|field| (field.id.clone(), as_opened(field))).collect();
        sheet
    }

    /// A field's control, as it opens with the box's value.
    fn set_up(&mut self, field: &Field, cx: &mut Context<Self>) {
        match field.kind {
            FieldKind::Text | FieldKind::Lines | FieldKind::Folder => {
                let multi = wraps(field);
                let entity = self.text_field_set(field.placeholder.clone().unwrap_or_default(), multi, false, field.mono, text_of(field.value.as_ref()), is_locked(field), cx);
                // Skill instructions also arrive marked mono. Other mono lines are literal
                // commands, permission patterns or keys. Secrets have their own arm below.
                if field.kind == FieldKind::Lines && (!field.mono || field.id == "instructions") {
                    entity.update(cx, |text, cx| text.set_markdown(true, cx));
                }
                self.texts.insert(field.id.clone(), entity);
            }
            // Opens empty, its placeholder showing; hidden as it's typed (a note's lines aren't).
            FieldKind::Secret => {
                let entity = self.text_field_set(field.placeholder.clone().unwrap_or_default(), field.multi, true, field.mono, String::new(), is_locked(field), cx);
                self.texts.insert(field.id.clone(), entity);
            }
            FieldKind::Pairs => {
                let made = pairs_of(field.value.as_ref()).into_iter().map(|(key, value)| self.pair(field, key, value, cx)).collect();
                self.pairs.insert(field.id.clone(), made);
            }
            _ => {
                self.values.insert(field.id.clone(), field.value.clone().unwrap_or(Value::Null));
            }
        }
        if let Some(many) = &field.many {
            self.values.insert(many.id.clone(), json!(many.value));
        }
    }

    /// What it shows changed since it was read (`page`, the page as it is now): its form read
    /// again from there, at its new revision, keeping what was typed or picked in it. A field
    /// changed there and not here shows its new value; one changed in both keeps what was typed
    /// (sent, it takes the new one's place); the line says which. What it adds can't overwrite
    /// anything, so it goes on quietly: sent again at once where Save was pressed (once). Gone
    /// from the page, it says so, and nothing's sent.
    fn read_again(&mut self, page: &kuvo_box::settings_pages::Page, saving: bool, cx: &mut Context<Self>) {
        self.rereads += 1;
        self.offers_read(page, cx);
        let found = page.action(&self.target.row, &self.target.action).and_then(|(row, action)| Some((row, page.whole(action.form.as_ref()?))));
        let Some((row, mut fresh)) = found else {
            self.stale = true;
            self.reread = None;
            self.refused = Some(REMOVED.into());
            return;
        };
        let adds = row.adds(&self.target.action);
        self.target.was = fresh.revision.clone().unwrap_or_else(|| row.revision.clone());
        asks_first(&mut fresh, self.confirm.is_some(), &mut self.verified);
        let now = self.values(cx);
        let (mut changed, mut kept, mut fill) = (Vec::new(), Vec::new(), Map::new());
        for field in &fresh.fields {
            let then = as_opened(field);
            let Some(before) = self.opened.get(&field.id).cloned() else {
                // (A field it didn't have: as the box has it.)
                self.set_up(field, cx);
                self.opened.insert(field.id.clone(), then);
                continue;
            };
            // Permission can change even if the value didn't. Update all
            // retained controls, including both sides of a key/value pair.
            let locked = is_locked(field);
            let pairs = self.pairs.get(&field.id).into_iter().flatten().flat_map(|(key, value)| [key, value]);
            for text in self.texts.get(&field.id).into_iter().chain(pairs) {
                if text.read(cx).is_disabled() != locked {
                    text.update(cx, |text, cx| text.set_disabled(locked, cx));
                }
            }
            // (A secret's or a file's kept value never comes: what's typed or chosen stays.)
            if before == then || matches!(field.kind, FieldKind::Secret | FieldKind::File) {
                continue;
            }
            changed.push(field.title.clone());
            if now.get(&field.id).is_some_and(|mine| *mine != before) {
                kept.push(field.title.clone());
            } else {
                fill.insert(field.id.clone(), then.clone());
                if let Some(opened) = self.verified.get_mut(&field.id) {
                    *opened = field.value.clone().unwrap_or(Value::Null);
                }
            }
            self.opened.insert(field.id.clone(), then);
        }
        let ids = fresh.fields.iter().flat_map(|field| std::iter::once(field.id.clone()).chain(field.many.as_ref().map(|many| many.id.clone()))).collect::<HashSet<_>>();
        self.texts.retain(|id, _| ids.contains(id));
        self.pairs.retain(|id, _| ids.contains(id));
        self.values.retain(|id, _| ids.contains(id));
        self.opened.retain(|id, _| ids.contains(id));
        self.access_picker = None;
        for field in &mut fresh.fields {
            let was = self.form.fields.iter().find(|was| was.id == field.id).and_then(|was| was.many.clone());
            if was.is_some() && let Some(many) = std::mem::replace(&mut field.many, was) {
                Self::picks_read(field, &many, &self.values);
            }
        }
        self.form = fresh;
        self.fill(fill, cx);
        self.stale = false;
        self.refused = None;
        // A Vault value isn't in the page to compare. Show the existing conflict
        // line even when a check caught the change before Save was pressed.
        let vault_edit = self.target.section == "vault" && self.target.action == "edit";
        if vault_edit {
            self.submit_when_checked = false;
        }
        self.reread = if adds {
            None
        } else if vault_edit && !saving && changed.is_empty() {
            Some(("settings-form-reread", "This item changed while you were editing it. Check your changes before saving.".into()))
        } else {
            let selector = if saving && changed.is_empty() { "settings-form-not-saved" } else { "settings-form-reread" };
            changed_words(&changed, &kept, saving, self.touched).map(|words| (selector, words))
        };
        // (Read again twice in a row and changed again: it's changing as it's read. It says so, and
        // waits for what's typed next, or Save, rather than reading on and on.)
        if self.rereads > 2 {
            self.reread = Some(("settings-form-reread", KEEPS_CHANGING.into()));
            return;
        }
        self.send_when_checked = adds && saving && !std::mem::replace(&mut self.resent, true);
        self.check_now(cx);
    }

    fn text_field(&mut self, placeholder: String, multi: bool, masked: bool, text: String, disabled: bool, cx: &mut Context<Self>) -> Entity<TextField> {
        self.text_field_set(placeholder, multi, masked, false, text, disabled, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn text_field_set(&mut self, placeholder: String, multi: bool, secret: bool, mono: bool, text: String, disabled: bool, cx: &mut Context<Self>) -> Entity<TextField> {
        let entity = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().placeholder(placeholder);
            if mono {
                field = field.mono();
            }
            if multi {
                field = field.multi_line(2, 6).submits_on_enter(false);
            }
            if secret {
                field = field.secret(!multi);
            }
            field.set_text(text, cx);
            field.set_disabled(disabled, cx);
            field
        });
        self.subscriptions.push(cx.subscribe(&entity, |this: &mut FormSheet, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => this.changed(cx),
            TextFieldEvent::Submit(_) => this.submit(cx),
            TextFieldEvent::Cancel => this.cancel(cx),
        }));
        entity
    }

    fn pair(&mut self, field: &Field, key: String, value: String, cx: &mut Context<Self>) -> (Entity<TextField>, Entity<TextField>) {
        let words = field.pairs.clone();
        let (key_words, value_words) = words.map_or((String::new(), String::new()), |words| (words.key, words.value));
        let disabled = is_locked(field);
        (self.text_field(key_words, false, false, key, disabled, cx), self.text_field(value_words, false, field.secret, value, disabled, cx))
    }

    /// This computer's own box, where a shared value is read from (`shows.local`).
    pub fn with_own(mut self, own: Option<BoxClient>) -> Self {
        self.own = own;
        self
    }

    /// The quiet line about Show, if any: the field it's under, and its words.
    pub fn quiet(&self) -> Option<(&str, &str)> {
        self.quiet.as_ref().map(|(field, words)| (field.as_str(), words.as_str()))
    }

    /// Checks the values as they are now, at once (as it opens; and in tests and shots).
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.check_now(cx);
    }

    /// The form's values as they are now, every field's, those hidden too (kept while it's open):
    /// what's sent with the action, secrets as typed. A check gets [`for_check`]'s instead.
    pub fn values(&self, cx: &App) -> Map<String, Value> {
        let mut values = self.values.clone();
        for (id, field) in &self.texts {
            values.insert(id.clone(), Value::String(field.read(cx).text().to_owned()));
        }
        for (id, pairs) in &self.pairs {
            let list = pairs.iter().map(|(key, value)| json!({ "key": key.read(cx).text(), "value": value.read(cx).text() })).collect();
            values.insert(id.clone(), Value::Array(list));
        }
        values
    }

    /// What's typed in a field (for tests and shots).
    pub fn set_text(&mut self, field: &str, text: &str, cx: &mut Context<Self>) {
        if let Some(entity) = self.texts.get(field).cloned() {
            entity.update(cx, |field, cx| field.set_text(text, cx));
        }
        self.check_now(cx);
    }

    pub fn pick(&mut self, field: &str, value: Value, cx: &mut Context<Self>) {
        self.values.insert(field.to_owned(), value);
        self.changed(cx);
        cx.notify();
    }

    /// Whether nothing on the form can be changed from here (each field's `can` or `verified`).
    pub(crate) fn all_locked(&self) -> bool {
        !self.form.fields.is_empty() && self.form.fields.iter().all(is_locked)
    }

    /// The why drawn under a field: the box's words, or that it makes sure it's you first.
    pub fn field_why(&self, id: &str) -> Option<String> {
        self.form.fields.iter().find(|field| field.id == id).and_then(why_of)
    }

    /// Whether a secret's text shows (Show), rather than dots.
    pub fn reveals(&self, field: &str) -> bool {
        self.revealed.contains(field)
    }

    /// A secret's eye: hides what shows; else shows what's typed, or, with nothing typed, reads
    /// the value it keeps from the box (`shows`) and shows that. (A note's lines always show: its
    /// eye only reads.)
    pub fn show_or_hide(&mut self, id: &str, cx: &mut Context<Self>) {
        let (Some(entity), Some(field)) = (self.texts.get(id).cloned(), self.form.fields.iter().find(|field| field.id == id).cloned()) else { return };
        if self.revealed.contains(id) {
            return self.hide(id, cx);
        }
        // (One read at a time: a second Show waits for the first's answer.)
        if self.showing.is_some() && field.shows.is_some() && entity.read(cx).text().is_empty() {
            return;
        }
        let Some(shows) = field.shows.clone().filter(|_| entity.read(cx).text().is_empty()) else {
            if !field.multi {
                entity.update(cx, |text, cx| text.set_masked(false, cx));
                self.revealed.insert(id.to_owned());
                cx.notify();
            }
            return;
        };
        self.quiet = None;
        // A shared value from another computer's page: read from this computer's copy (a box
        // sends values only to the app on its own computer).
        // (So is any value on a page from another computer's box, an older one's too: no value is
        // read over the relay.)
        let client = if shows.local || !self.client.here() { self.own.clone() } else { Some(self.client.clone()) };
        let Some(client) = client else {
            self.quiet = Some((id.to_owned(), NOT_HERE.into()));
            cx.notify();
            return;
        };
        // The system's check first (Touch ID, Windows Hello), once for five minutes: cancelled or
        // not you, nothing's read and nothing's said; none on this computer, it's read as it is.
        let seeing = crate::confirm_you::SeeValues::of(cx);
        let reason = shows.reason.clone().unwrap_or_else(|| format!("show what “{}” keeps", field.title));
        let work = move || -> kuvo_box::Result<Option<Result<String, &'static str>>> {
            match seeing.as_ref().map_or(Answer::NoCheck, |seeing| seeing.check(&reason)) {
                Answer::Yes | Answer::NoCheck => {}
                Answer::No => return Ok(None),
                Answer::CantAsk => return Ok(Some(Err(CANT_ASK))),
            }
            client.shown_secret(&shows).map(|text| Some(Ok(text)))
        };
        let (id, asked) = (id.to_owned(), id.to_owned());
        let then = move |this: &mut FormSheet, done: kuvo_box::Result<Option<Result<String, &'static str>>>, cx: &mut Context<FormSheet>| {
            this.showing = None;
            match done {
                Ok(Some(Ok(text))) => {
                    if let Some(entity) = this.texts.get(&id).cloned() {
                        this.read.insert(id.clone(), text.clone());
                        entity.update(cx, |field, cx| {
                            field.set_text(text, cx);
                            field.set_masked(false, cx);
                        });
                        this.revealed.insert(id.clone());
                    }
                }
                Ok(Some(Err(quiet))) => this.quiet = Some((id.clone(), quiet.into())),
                Ok(None) => {}
                Err(error) => this.refused = Some(said(&error)),
            }
            cx.notify();
        };
        if !self.live {
            let done = work();
            then(self, done, cx);
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        });
        self.showing = Some((asked, task));
    }

    /// Hides a secret. A value Show read goes with it: shown again, it's asked for again.
    fn hide(&mut self, id: &str, cx: &mut Context<Self>) {
        self.revealed.remove(id);
        let read = self.read.remove(id);
        let Some(entity) = self.texts.get(id).cloned() else { return };
        let read = read.is_some_and(|read| entity.read(cx).text() == read);
        let multi = self.form.fields.iter().any(|field| field.id == id && field.multi);
        entity.update(cx, |text, cx| {
            if read {
                text.set_text(String::new(), cx);
            }
            text.set_masked(!multi, cx);
        });
        cx.notify();
    }

    /// Whether it changes `row` of `section`.
    pub(super) fn is_of(&self, section: &str, row: &str) -> bool {
        self.target.section == section && self.target.row == row
    }

    /// The page under it was read again (`page`). A kept value is shown only while the page still
    /// offers it from the same place: its row or action gone, or its value kept elsewhere now, what
    /// Show read goes from the sheet, and one still on its way never lands. Whether nothing's left
    /// to look at: a sheet with nothing to change here, whose row went or whose value moved.
    pub(super) fn page_read(&mut self, page: &kuvo_box::settings_pages::Page, cx: &mut Context<Self>) -> bool {
        self.access_read(page, cx);
        self.offers_read(page, cx)
    }

    /// Who may use an item, as the page has it now, under its open sheet: a row the person hasn't
    /// touched is as it is now, one they changed keeps their choice, and bots heard of or gone since
    /// come and go. Unless one they changed was changed there too (Save says so then), it's saved
    /// against what it shows now.
    fn access_read(&mut self, page: &kuvo_box::settings_pages::Page, cx: &mut Context<Self>) {
        if !self.access_list() || self.sending {
            return;
        }
        let Some((row, action)) = page.action(&self.target.row, &self.target.action) else { return };
        let Some(mut fresh) = action.form.as_ref().map(|form| page.whole(form)).filter(|form| form.access_title.is_some()) else { return };
        let was = fresh.revision.clone().unwrap_or_else(|| row.revision.clone());
        if was == self.target.was && fresh.fields == self.form.fields && fresh.line == self.form.line {
            return;
        }
        asks_first(&mut fresh, self.confirm.is_some(), &mut self.verified);
        let mut both = false;
        for field in &fresh.fields {
            let then = as_opened(field);
            let before = self.opened.get(&field.id).cloned();
            let touched = before.is_some() && self.values.get(&field.id) != before.as_ref();
            if touched {
                both |= before.as_ref() != Some(&then);
                continue;
            }
            if before.as_ref() != Some(&then) {
                if let Some(opened) = self.verified.get_mut(&field.id) {
                    *opened = field.value.clone().unwrap_or(Value::Null);
                }
                self.values.insert(field.id.clone(), then.clone());
                self.opened.insert(field.id.clone(), then);
            }
        }
        // (One that's gone and was given here stays to be seen, until it's saved or taken back.)
        for field in std::mem::take(&mut self.form.fields) {
            if fresh.fields.iter().any(|now| now.id == field.id) {
                continue;
            }
            let value = self.values.get(&field.id);
            if value != self.opened.get(&field.id) && value.is_some_and(|value| value != "no") {
                both = true;
                fresh.fields.push(field);
            } else {
                self.values.remove(&field.id);
                self.opened.remove(&field.id);
            }
        }
        if !both {
            self.target.was = was;
        }
        self.form = fresh;
        self.check_now(cx);
        cx.notify();
    }

    /// What the form's fields offer from the page (an add's bots, where a kept value is read).
    fn offers_read(&mut self, page: &kuvo_box::settings_pages::Page, cx: &mut Context<Self>) -> bool {
        // (Where it's read, not the check's words: an item renamed is still the same one.)
        fn place(shows: &Option<kuvo_box::settings_pages::Shows>) -> Option<(&str, &str, bool)> {
            shows.as_ref().map(|shows| (shows.route.as_str(), shows.field.as_str(), shows.local))
        }
        let fresh = page.action(&self.target.row, &self.target.action).and_then(|(_, action)| action.form.as_ref()).map(|form| page.whole(form));
        let fresh = fresh.as_ref();
        // A read-only token can be replaced at the same values route.
        // Its form revision covers the stored item, including same-ID edits.
        let replaced = self.all_locked() && fresh.is_some_and(|now| now.revision != self.form.revision);
        let mut moved = Vec::new();
        for field in &mut self.form.fields {
            let current = fresh.and_then(|form| form.fields.iter().find(|now| now.id == field.id));
            // Add can open before the bot list arrives, or all of it. Let the box supply
            // the picker without resetting the audience or any typed text.
            if self.target.section == "vault" && self.target.row == "items" && field.id == "who"
                && let Some(ready) = current && let Some(many) = &ready.many && field.many.as_ref().is_none_or(|was| was.choices != many.choices || was.line != many.line)
            {
                field.choices.clone_from(&ready.choices);
                Self::picks_read(field, many, &self.values);
                self.values.entry(many.id.clone()).or_insert_with(|| json!([]));
                cx.notify();
            }
            // (Which computers haven't said their bots yet, where there's none to pick.)
            if self.target.section == "vault" && field.id == "who" && let Some(ready) = current && ready.line != field.line {
                field.line.clone_from(&ready.line);
                cx.notify();
            }
            let now = current.and_then(|now| now.shows.clone());
            if place(&field.shows) != place(&now) || (replaced && field.shows.is_some()) {
                moved.push(field.id.clone());
            }
            field.shows = now;
        }
        for id in &moved {
            if self.showing.as_ref().is_some_and(|(reading, _)| reading == id) {
                self.showing = None;
            }
            if self.read.contains_key(id) {
                self.hide(id, cx);
            }
        }
        self.all_locked() && (fresh.is_none() || !moved.is_empty())
    }

    /// A file field's button: the system's picker, for one file; it's read, and sent with the
    /// action (one too big for a form, by its name and size alone).
    fn choose_file(&mut self, id: &str, cx: &mut Context<Self>) {
        let prompt = self.form.fields.iter().find(|field| field.id == id).and_then(|field| field.file.as_ref()).map(|words| SharedString::from(words.choose.trim_end_matches('…').to_owned()));
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt });
        let id = id.to_owned();
        self.picking = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let read = cx.background_executor().spawn(async move { read_chosen(&path) }).await;
            this.update(cx, |this, cx| match read {
                Ok((name, bytes, size)) => this.take_file(&id, &name, &bytes, size, cx),
                Err(why) => {
                    this.refused = Some(why);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// A file chosen for a file field (for tests and shots; the picker's goes the same way).
    pub fn chose_file(&mut self, field: &str, name: &str, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let size = bytes.len() as u64;
        self.take_file(field, name, &bytes, size, cx);
    }

    fn take_file(&mut self, field: &str, name: &str, bytes: &[u8], size: u64, cx: &mut Context<Self>) {
        self.values.insert(field.to_owned(), file_value(name, bytes, size));
        self.changed(cx);
        cx.notify();
    }

    /// A folder chosen in the page's picker.
    pub(crate) fn chose_folder(&mut self, field: &str, path: &str, cx: &mut Context<Self>) {
        if let Some(entity) = self.texts.get(field).cloned() {
            entity.update(cx, |field, cx| field.set_text(path, cx));
        }
        self.changed(cx);
    }

    pub fn checked(&self) -> Option<&Checked> {
        self.checked.as_ref()
    }

    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// The sign-in sheet its button opens for what's picked, where that's what it does.
    fn sheet(&self) -> Option<&kuvo_box::settings_pages::AccountAction> {
        self.form.fields.iter().filter(|field| field.is_shown(&self.values)).find_map(|field| {
            let picked = self.values.get(&field.id)?.as_str()?;
            field.choices.iter().find(|choice| choice.id == picked)?.account_action.as_ref()
        })
    }

    pub fn is_ready(&self) -> bool {
        // (A sheet of this app's is opened, not checked by the box.)
        if self.sheet().is_some() {
            return !self.sending && !self.stale;
        }
        !self.sending && !self.stale && self.checked.as_ref().is_some_and(|checked| checked.ready) && self.key_ready()
    }

    /// The pasted key the box checks, where this form has one shown and pasted: its text.
    fn pasted_key(&self, cx: &App) -> Option<String> {
        if self.target.section != "vault" || !self.client.advertises(kuvo_box::vault::SSH_KEY_CHECK) {
            return None;
        }
        let values = self.values(cx);
        let field = self.form.fields.iter().find(|field| field.id == PRIVATE_KEY && field.kind == FieldKind::Secret && field.is_shown(&values))?;
        values.get(&field.id).and_then(Value::as_str).filter(|text| !text.trim().is_empty()).map(str::to_owned)
    }

    /// No key pasted, or the one pasted is one the box can use.
    fn key_ready(&self) -> bool {
        match &self.key_check {
            None => true,
            Some((_, said)) => matches!(said, Some(Ok(_))),
        }
    }

    /// The pasted key checked through the vault's route, as it is now (exactly as pasted, its line
    /// breaks kept); nothing pasted, nothing asked.
    fn check_key(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.pasted_key(cx) else {
            self.key_check = None;
            self.checking_key = None;
            return;
        };
        if !self.key_retry && self.key_check.as_ref().is_some_and(|(checked, _)| *checked == text) {
            return;
        }
        self.key_retry = false;
        self.key_check = Some((text.clone(), None));
        let client = self.client.clone();
        let asked = text.clone();
        let work = move || client.check_ssh_key(&asked);
        let then = move |this: &mut FormSheet, done: kuvo_box::Result<Result<kuvo_box::vault::SshKey, String>>, cx: &mut Context<FormSheet>| {
            if this.key_check.as_ref().is_some_and(|(checked, _)| *checked == text) {
                let said = match done {
                    Ok(said) => said,
                    Err(error) => {
                        this.key_retry = true;
                        Err(said(&error))
                    }
                };
                let good = said.is_ok();
                this.key_check = Some((text.clone(), Some(said)));
                if std::mem::take(&mut this.submit_when_checked) && good {
                    this.submit(cx);
                }
            }
            cx.notify();
        };
        if !self.live {
            let done = work();
            then(self, done, cx);
            return;
        }
        self.checking_key = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
    }

    /// Whether what it changes was removed while it was open: nothing's sent.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// The line saying what changed while it was open, after it was read again.
    pub fn reread(&self) -> Option<&str> {
        self.reread.as_ref().map(|(_, words)| words.as_str())
    }

    /// The section whose page it was opened from.
    pub(super) fn section(&self) -> &str {
        &self.target.section
    }

    /// The revision it sends as `was` now (for tests).
    pub fn was(&self) -> &str {
        &self.target.was
    }

    /// Something typed: checked a moment after the last key (at once, where there's no waiting).
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.touched = true;
        // Removing a rule can now have a different result. Drop the old menu hints.
        if self.access_list() {
            self.checked = None;
        }
        self.submit_when_checked = false;
        self.quiet = None;
        // (One that changed since it opened keeps saying so: it isn't sent again.)
        if !self.stale {
            self.refused = None;
        }
        if !self.live {
            self.check_now(cx);
            return;
        }
        self.checking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| this.check_now(cx)).ok();
        }));
    }

    fn check_now(&mut self, cx: &mut Context<Self>) {
        self.check_key(cx);
        let values = for_check(&self.form.fields, &self.values(cx));
        let (client, target) = (self.client.clone(), self.target.clone());
        let work = move || client.check_setting_form(&target.section, &target.row, &target.was, &target.action, &values);
        let then = |this: &mut FormSheet, done: kuvo_box::Result<Check>, cx: &mut Context<FormSheet>| {
            match done {
                Ok(Check::Checked(checked)) => {
                    this.rereads = 0;
                    if let Some(fill) = checked.values.clone() {
                        this.fill(fill, cx);
                    }
                    let ready = checked.ready;
                    this.checked = Some(checked);
                    if std::mem::take(&mut this.send_when_checked) && ready {
                        this.submit(cx);
                    }
                }
                // What it shows changed meanwhile: read again, what's typed kept.
                Ok(Check::Stale(page)) => {
                    let saving = std::mem::take(&mut this.send_when_checked);
                    this.read_again(&page, saving, cx);
                    cx.emit(FormEvent::Stale(page));
                }
                // (One that's gone already says so.)
                Err(error) if !this.stale => this.refused = Some(said(&error)),
                Err(_) => {}
            }
            cx.notify();
        };
        if !self.live {
            let done = work();
            then(self, done, cx);
            return;
        }
        self.checking = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
    }

    /// Values the box filled in (from a setup pasted into a field), put in their fields.
    fn fill(&mut self, fill: Map<String, Value>, cx: &mut Context<Self>) {
        let fields = self.form.fields.clone();
        for (id, value) in fill {
            if let Some(entity) = self.texts.get(&id).cloned() {
                entity.update(cx, |field, cx| field.set_text(text_of(Some(&value)), cx));
            } else if let Some(field) = fields.iter().find(|field| field.id == id && field.kind == FieldKind::Pairs) {
                let made = pairs_of(Some(&value)).into_iter().map(|(key, value)| self.pair(field, key, value, cx)).collect();
                self.pairs.insert(id, made);
            } else {
                self.values.insert(id, value);
            }
        }
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        // (A key pasted since it was last checked, or whose check didn't reach the box, is checked
        // first: it goes once the box says it's fine.)
        if !self.sending && (self.key_retry || self.pasted_key(cx) != self.key_check.as_ref().map(|(checked, _)| checked.clone())) {
            self.submit_when_checked = true;
            self.check_key(cx);
            if self.key_check.is_some() {
                return;
            }
            // (Nothing pasted now: nothing to wait for.)
            self.submit_when_checked = false;
        }
        if !self.is_ready() || self.all_locked() {
            return;
        }
        if let Some(sheet) = self.sheet().cloned() {
            cx.emit(FormEvent::SignIn(Box::new(sheet)));
            return;
        }
        if self.form.behind {
            cx.emit(FormEvent::Behind { at_revision: self.target.was.clone(), action: self.target.action.clone(), values: self.values(cx) });
            return;
        }
        self.sending = true;
        let mut values = self.values(cx);
        // A value Show read and left as it was is sent as "unchanged" (empty), never back to a box.
        for (id, read) in &self.read {
            if values.get(id).and_then(Value::as_str) == Some(read.as_str()) {
                values.insert(id.clone(), Value::String(String::new()));
            }
        }
        // A `verified` field changed (more let use what's yours): Touch ID, or the computer's
        // password, first; not it, nothing's sent.
        let picked = |field: &Field| values.get(&field.id).and_then(Value::as_str).filter(|now| Some(*now) != field.value.as_ref().and_then(Value::as_str));
        let asks = self.verified.iter().any(|(id, opened)| values.get(id).is_some_and(|now| now != opened))
            || self.form.fields.iter().any(|field| picked(field).is_some_and(|now| field.choices.iter().any(|choice| choice.verified && choice.id == now)));
        let (client, target, confirm, reason) = (self.client.clone(), self.target.clone(), self.confirm.clone(), format!("save {}", self.form.title));
        let work = move || {
            if asks && !confirm.as_ref().is_some_and(|confirm| (confirm.0)(&reason)) {
                return Err(crate::settings::not_confirmed());
            }
            client.setting_form_at(&target.section, &target.row, &target.was, &target.action, &values)
        };
        let then = |this: &mut FormSheet, done: kuvo_box::Result<Sent>, cx: &mut Context<FormSheet>| {
            this.sending = false;
            match done {
                Ok(Sent::Changed(Changed::Stale { message: _, page })) => {
                    // Never sent again from what it opened with, which would put back what changed
                    // meanwhile: read again from the page as it is now, what was typed kept, and
                    // Save offered again (an add, sent again at once). The page under it is the
                    // box's now too.
                    this.read_again(&page, true, cx);
                    cx.emit(FormEvent::Stale(page));
                }
                Ok(Sent::Changed(changed)) => cx.emit(FormEvent::Done(changed)),
                Ok(Sent::Refused { message, fields }) => {
                    this.refused = Some(message);
                    this.checked = Some(Checked { fields, ready: false, values: None });
                }
                Err(error) => this.refused = Some(said(&error)),
            }
            cx.notify();
        };
        if !self.live {
            let done = work();
            then(self, done, cx);
            return;
        }
        self.work = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
        cx.notify();
    }

    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(FormEvent::Cancelled);
    }

    /// A click outside it: it goes only if nothing was typed or picked in it.
    pub(super) fn dismissed(&mut self, cx: &mut Context<Self>) {
        if !self.touched {
            self.cancel(cx);
        }
    }

    /// One of a field's picks of several (a bot, by its face) picked or not.
    pub fn toggle_many(&mut self, id: &str, pick: &str, cx: &mut Context<Self>) {
        let mut picked: Vec<String> = self.values.get(id).and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        if picked.iter().any(|each| each == pick) {
            picked.retain(|each| each != pick);
        } else {
            picked.push(pick.to_owned());
        }
        self.pick(id, json!(picked), cx);
    }

    /// A file dropped on a file field.
    fn dropped_file(&mut self, id: &str, path: std::path::PathBuf, cx: &mut Context<Self>) {
        let id = id.to_owned();
        if !self.live {
            match read_chosen(&path) {
                Ok((name, bytes, size)) => self.take_file(&id, &name, &bytes, size, cx),
                Err(why) => self.refused = Some(why),
            }
            cx.notify();
            return;
        }
        self.picking = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { read_chosen(&path) }).await;
            this.update(cx, |this, cx| match read {
                Ok((name, bytes, size)) => this.take_file(&id, &name, &bytes, size, cx),
                Err(why) => {
                    this.refused = Some(why);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn words_for(&self, id: &str) -> Vec<FieldWords> {
        let mut words: Vec<FieldWords> = self.checked.as_ref().map(|checked| checked.fields.iter().filter(|each| each.id == id).cloned().collect()).unwrap_or_default();
        if id == PRIVATE_KEY && let Some((_, said)) = &self.key_check {
            words.push(match said {
                None => FieldWords { id: id.into(), words: "Checking the key…".into(), tone: WordsTone::Quiet },
                Some(Ok(key)) => FieldWords { id: id.into(), words: key.words(), tone: WordsTone::Good },
                Some(Err(why)) => FieldWords { id: id.into(), words: why.clone(), tone: WordsTone::Warning },
            });
        }
        words
    }

    /// What the box said of the pasted key, as drawn under it (for tests).
    pub fn key_words(&self) -> Vec<String> {
        self.words_for(PRIVATE_KEY).into_iter().map(|words| words.words).collect()
    }
}

/// A chosen file's name, its bytes (none, for one bigger than a form sends) and its real size.
fn read_chosen(path: &Path) -> Result<(String, Vec<u8>, u64), String> {
    use std::io::Read as _;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let unreadable = |error: std::io::Error| format!("{name} couldn't be read: {error}");
    let file = std::fs::File::open(path).map_err(unreadable)?;
    let size = file.metadata().map(|meta| meta.len()).unwrap_or_default();
    let mut bytes = Vec::new();
    file.take(MOST_FILE_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(unreadable)?;
    let size = size.max(bytes.len() as u64);
    if bytes.len() > MOST_FILE_BYTES {
        bytes = Vec::new();
    }
    Ok((name, bytes, size))
}

/// A text field's frame, as Settings' rows draw theirs.
fn framed(selector: String, field: Entity<TextField>, multi: bool, mono: bool, _cx: &App) -> AnyElement {
    let input = kuvo_ui::TextInput::new(&field).selector(selector);
    let input = if multi { input.multi_line(2) } else { input };
    if mono { input.mono() } else { input }.into_any_element()
}

impl Render for FormSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if std::mem::take(&mut self.wants_focus) {
            let first = self.form.fields.iter().find(|field| self.texts.contains_key(&field.id) && !is_locked(field) && field.is_shown(&self.values(cx))).and_then(|field| self.texts.get(&field.id)).cloned();
            match first {
                Some(field) => window.focus(&field.focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            }
        }
        let values = self.values(cx);

        let ready = self.is_ready();
        // (Nothing here can be changed from this app: its one reason, once, and nothing to send.)
        let all_locked = self.all_locked();
        // (The one picked may say what sending it comes to: its button's words, its note.)
        let picked = self.form.picked(&values);
        let submit = picked.and_then(|choice| choice.submit.clone()).unwrap_or_else(|| self.form.submit.clone());
        let picked_note = picked.and_then(|choice| choice.note.clone());
        let footer_note = if all_locked { self.form.fields.first().and_then(why_of) } else { self.form.note.clone() };
        let footer_note = footer_note.filter(|note| !note.is_empty());
        let from = self.form.from.clone().map(|from| {
            div()
                .debug_selector(|| "settings-form-from".into())
                .flex()
                .items_center()
                .gap(space::S2)
                .child(
                    kuvo_ui::Chip::new("settings-form-from-who", from.title)
                        .pill()
                        .strong()
                        .when_some(from.face, |chip, face| chip.leading(crate::bot_face::bot_face(&face.bot, &face.look, kuvo_ui::AvatarSize::Tiny.pixels()))),
                )
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(from.line))
        });
        // One line above the buttons: why it was refused, or else what changed while it was open,
        // quietly (Save is offered again).
        let line = match (self.refused.clone(), self.reread.clone()) {
            (Some(why), _) => Some(("settings-form-refused", IconName::Warning, c.danger, why)),
            (None, Some((selector, changed))) => Some((selector, IconName::Info, c.icon, changed)),
            (None, None) => None,
        };
        let refused = line.map(|(selector, icon, tone, words)| {
            div()
                .debug_selector(move || selector.into())
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(c.text)
                .child(div().pt(px(2.)).child(Icon::new(icon).size(IconSize::Nav).color(tone)))
                .child(div().flex_1().min_w_0().child(words))
        });
        // It takes something away for good: asked as every such question is (`ConfirmDialog`), what
        // to pick between its words and its buttons.
        if self.form.destroys() {
            let fields: Vec<_> = self.form.fields.iter().filter(|field| field.is_shown(&values)).cloned().collect();
            let note = picked_note.or(footer_note);
            return kuvo_ui::Modal::new("settings-form", self.form.title.clone())
                .width(kuvo_ui::ModalWidth::Medium)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.cancel(cx);
                    }
                    kuvo_ui::tab_order::moves_focus(event, window, cx);
                }))
                .occlude()
                .children(self.form.line.clone().map(|line| div().debug_selector(|| "settings-form-line".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(line)))
                .children(fields.iter().map(|field| self.field(field, &values, cx)))
                .children(note.map(|note| div().debug_selector(|| "settings-form-note".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(note)))
                .when_some(refused, |d, refused| d.footer_top(refused))
                .button(Button::new("settings-form-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
                .button(Button::new("settings-form-submit", submit).destructive().loading(self.sending).disabled(!ready).on_click(cx.listener(|this, _, _, cx| this.submit(cx))));
        }
        let modal = kuvo_ui::Modal::new("settings-form", self.form.title.clone())
            .bars()
            .w(px(540.))
            .max_h(px(640.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.access_picker.is_some() { this.back_to_list(cx); } else { this.cancel(cx); }
                }
                kuvo_ui::tab_order::moves_focus(event, window, cx);
            }))
            .occlude()
            .title_element(div().debug_selector(|| "settings-form-title".into()).truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.form.title.clone()))
            // What it's for, and who asked for what it adds, under its title.
            .when_some(self.form.line.clone(), |d, line| d.description_element(div().debug_selector(|| "settings-form-line".into()).when(self.access_list(), |d| d.line_clamp(2)).child(line)))
            .when_some(from, |d, from| d.under_title(from))
            .when_some(refused, |d, refused| d.footer_top(refused));
        let modal = if self.access_list() {
            let modal = self.access_modal(modal, window, cx);
            if self.access_picker.is_some() {
                return modal;
            }
            modal
        } else {
            let fields: Vec<_> = self.form.fields.iter().filter(|field| field.is_shown(&values)).cloned().collect();
            let deletes = self.form.deletes.clone().map(|deletes| {
                Button::new("settings-form-delete", "Delete").removal().disabled(self.sending).on_click(cx.listener(move |_, _, _, cx| cx.emit(FormEvent::Deletes(deletes.clone()))))
            });
            // (Short choices one after the other share a line.)
            let mut lines: Vec<AnyElement> = Vec::new();
            for beside in fields.chunk_by(|one, next| is_menu(one) && is_menu(next)) {
                let mut drawn: Vec<AnyElement> = beside.iter().map(|field| self.field(field, &values, cx)).collect();
                lines.push(if drawn.len() == 1 { drawn.remove(0) } else {
                    div().flex().items_start().gap(space::S6).children(drawn.into_iter().map(|field| div().flex_1().min_w_0().child(field))).into_any_element()
                });
            }
            modal.children(lines).footer_start(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(space::S2)
                    .children(deletes)
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).children(footer_note))
                    .when(self.sending, |d| d.child(spinner("settings-form-sending", IconSize::Nav, c.text_muted))),
            )
        };
        modal.button(Button::new("settings-form-cancel", if all_locked { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
            .when(!all_locked, |d| d.button(Button::new("settings-form-submit", submit).primary().disabled(!ready).on_click(cx.listener(|this, _, _, cx| this.submit(cx)))))
    }
}

/// A choice the box wants as a menu, however few it has.
fn is_menu(field: &Field) -> bool {
    field.kind == FieldKind::Choice && field.look.as_deref() == Some("menu")
}

impl FormSheet {
    fn field(&mut self, field: &Field, values: &Map<String, Value>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = field.id.clone();
        let selector = format!("settings-form-{id}");
        // (Where none of the form can be changed here, its reason is said once, under the fields.)
        let why = if self.all_locked() { None } else { why_of(field) };
        let disabled = why.is_some() || is_locked(field);
        let control: AnyElement = match field.kind {
            FieldKind::Text | FieldKind::Lines => match self.texts.get(&id).cloned() {
                // A value to read and not change, set in type (a public key): Copy beside it.
                Some(entity) if disabled && field.mono && !entity.read(cx).text().is_empty() => {
                    let text = entity.read(cx).text().to_owned();
                    div()
                        .flex()
                        .gap(space::S2)
                        .items_start()
                        .child(div().flex_1().min_w_0().child(framed(format!("settings-form-{id}-field"), entity, wraps(field), true, cx)))
                        .child(Button::new(SharedString::from(format!("settings-form-{id}-copy")), "Copy").size(ButtonSize::Small).on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()))))
                        .into_any_element()
                }
                Some(entity) => framed(format!("settings-form-{id}-field"), entity, field.kind == FieldKind::Lines, field.mono, cx),
                None => div().into_any_element(),
            },
            FieldKind::Folder => {
                let entity = self.texts.get(&id).cloned();
                let words = field.folder.clone();
                let has = values.get(&id).and_then(Value::as_str).is_some_and(|path| !path.is_empty());
                let start = values.get(&id).and_then(Value::as_str).filter(|path| !path.is_empty()).unwrap_or("~").to_owned();
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .children(entity.map(|entity| div().flex_1().min_w_0().child(framed(format!("settings-form-{id}-field"), entity, false, false, cx))))
                    .children(words.clone().filter(|_| !disabled).map(|words| {
                        let (id, start) = (id.clone(), start.clone());
                        Button::new(SharedString::from(format!("settings-form-{id}-choose")), words.choose.clone()).size(ButtonSize::Small).on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(FormEvent::ChooseFolder { field: id.clone(), words: words.clone(), start: start.clone() });
                        }))
                    }))
                    .children(words.filter(|_| has && !disabled).map(|words| {
                        let id = id.clone();
                        Button::new(SharedString::from(format!("settings-form-{id}-clear")), words.clear).ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.chose_folder(&id, "", cx)))
                    }))
                    .into_any_element()
            }
            // Models: the model picker, its choices the box's (one that isn't a model, ahead of them).
            FieldKind::Choice if !disabled && (field.choices.iter().any(|choice| choice.model.is_some())
                || (id == "model" && self.target.section == "agents")) => {
                let chosen = values.get(&id).and_then(Value::as_str).unwrap_or_default().to_owned();
                let shown = field.choices.iter().find(|choice| choice.id == chosen).map(|choice| choice.title.clone()).unwrap_or_else(|| chosen.clone());
                let (choices, this) = (field.choices.clone(), cx.entity().downgrade());
                let (client, target) = (self.client.clone(), self.target.clone());
                let control = crate::model_picker::setting_button(
                    &format!("settings-form-{id}"),
                    shown,
                    move |window, cx| {
                        let catalog = choice_catalog(&choices, &chosen);
                        let current = choices.iter().find(|choice| choice.id == chosen).and_then(|choice| choice.model.clone()).map(|model| kuvo_box::typed::ModelRef { provider_id: model.provider_id, id: model.id, variant: None });
                        let (selection, field, on_pick) = (choices.clone(), id.clone(), this.clone());
                        let ahead: Vec<String> = unmodelled(&choices).map(|choice| choice.id.clone()).collect();
                        let (unset, unset_field) = (this.clone(), id.clone());
                        let picker = cx.new(|cx| {
                            crate::model_picker::ModelPicker::new(
                                std::sync::Arc::new(catalog),
                                None,
                                current,
                                None,
                                std::rc::Rc::new(move |picked: Option<kuvo_box::typed::ModelRef>, _, cx| {
                                    on_pick.update(cx, |this, cx| {
                                        let choices = this.form.fields.iter().find(|each| each.id == field).map(|each| &each.choices).unwrap_or(&selection);
                                        let choice = choices.iter().find(|choice| match (&choice.model, &picked) {
                                            (Some(model), Some(picked)) => model.provider_id == picked.provider_id && model.id == picked.id,
                                            (None, None) => true,
                                            _ => false,
                                        });
                                        if let Some(pick) = choice.map(|choice| choice.id.clone()) {
                                            this.pick(&field, Value::String(pick), cx);
                                        }
                                    }).ok();
                                }),
                                window,
                                cx,
                            )
                            .on_unset(std::rc::Rc::new(move |ix, _, cx| {
                                let Some(pick) = ahead.get(ix).cloned() else { return };
                                unset.update(cx, |this, cx| this.pick(&unset_field, Value::String(pick), cx)).ok();
                            }))
                        });
                        let (client, target, field) = (client.clone(), target.clone(), id.clone());
                        let requested = field.clone();
                        let read = cx.background_executor().spawn(async move {
                            client.refresh_setting_model_choices(&target.section, &target.row, &target.action, &requested).ok().flatten()
                        });
                        let (opened, form, chosen) = (picker.downgrade(), this.clone(), chosen.clone());
                        window.spawn(cx, async move |cx| {
                            let Some(choices) = read.await else { return };
                            opened.update_in(cx, |picker, window, cx| {
                                let catalog = choice_catalog(&choices, &chosen);
                                form.update(cx, |form, cx| {
                                    if let Some(each) = form.form.fields.iter_mut().find(|each| each.id == field) {
                                        each.choices = choices;
                                    }
                                    cx.notify();
                                }).ok();
                                picker.replace_catalog(catalog, window, cx);
                            }).ok();
                        }).detach();
                        picker
                    },
                    cx,
                );
                div().flex().child(control).into_any_element()
            }
            // Each on a line of its own, what it comes to at its end.
            FieldKind::Choice if field.look.as_deref() == Some("rows") => {
                let chosen = values.get(&id).and_then(Value::as_str).unwrap_or_default();
                let count = field.choices.len();
                kuvo_ui::option_list(cx)
                    .children(field.choices.iter().enumerate().map(|(ix, choice)| {
                        let (id, pick) = (id.clone(), choice.id.clone());
                        let off = disabled || !choice.can_be_picked();
                        kuvo_ui::OptionCard::row(format!("settings-form-{id}-{pick}"), choice.title.clone(), ix + 1 == count)
                            .first(ix == 0)
                            .description(choice.line.clone().unwrap_or_default())
                            .when_some(choice.aside.clone(), |card, aside| card.title_end(aside))
                            .selected(choice.id == chosen)
                            .disabled(off)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(&id, Value::String(pick.clone()), cx)))
                    }))
                    .into_any_element()
            }
            // More choices than fit side by side (a model): a menu, as a choice row's.
            // (And any whose choices have lines, which a segment can't show.)
            FieldKind::Choice if is_menu(field) || field.choices.len() > MOST_SEGMENTS || field.choices.iter().any(|choice| choice.line.is_some()) => {
                let chosen = values.get(&id).and_then(Value::as_str).unwrap_or_default().to_owned();
                let shown = field.choices.iter().find(|choice| choice.id == chosen).map(|choice| choice.title.clone()).unwrap_or_else(|| chosen.clone());
                let trigger_id = SharedString::from(format!("settings-form-{id}-menu"));
                // (Off: its value muted, as a disabled field's.)
                let trigger = kuvo_ui::Dropdown::new(trigger_id.clone(), shown).muted(disabled);
                if disabled {
                    trigger.into_any_element()
                } else {
                    let (choices, this) = (field.choices.clone(), cx.entity().downgrade());
                    let wide = choices.iter().any(|choice| choice.line.is_some());
                    PopoverMenu::new(SharedString::from(format!("settings-form-{id}-popover")), trigger, move |_, cx| {
                        let (choices, this, id, chosen) = (choices.clone(), this.clone(), id.clone(), chosen.clone());
                        cx.new(|cx| {
                            let mut menu = Menu::new(cx).width(px(if wide { 360. } else { 240. })).check_at_end();
                            for choice in choices {
                                let (this, id, pick) = (this.clone(), id.clone(), choice.id.clone());
                                let mut entry = MenuEntry::new(choice.title.clone()).checked(choice.id == chosen).on_select(move |_, cx| {
                                    this.update(cx, |this, cx| this.pick(&id, Value::String(pick.clone()), cx)).ok();
                                });
                                if let Some(line) = choice.line.clone() {
                                    entry = entry.detail(line);
                                }
                                menu = menu.entry(entry);
                            }
                            menu
                        })
                    })
                    .into_any_element()
                }
            }
            FieldKind::Choice => {
                let chosen = values.get(&id).and_then(Value::as_str).unwrap_or_default().to_owned();
                // Picks of several under it, while it's on the one they're for (some of your bots).
                let many = field.many.clone().filter(|many| many.on == chosen).map(|many| self.picks(&many, values, disabled, cx));
                div()
                    .flex()
                    .flex_col()
                    .child(kuvo_ui::Segmented::new(format!("settings-form-{id}-segments")).full_width().disabled(disabled).segments(field.choices.iter().map(|choice| {
                        let on = choice.id == chosen;
                        let (id, pick) = (id.clone(), choice.id.clone());
                        kuvo_ui::Segment::new(choice.title.clone())
                            .id(format!("settings-form-{id}-{pick}"))
                            .selected(on)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(&id, Value::String(pick.clone()), cx)))
                    })))
                    .children(many)
                    .into_any_element()
            }
            FieldKind::Switch => {
                let on = values.get(&id).and_then(Value::as_bool).unwrap_or(false);
                let this = cx.entity().downgrade();
                let switch = Switch::new(SharedString::from(format!("settings-form-{id}-switch")), on).disabled(disabled);
                let switch = if disabled {
                    switch
                } else {
                    switch.on_change(move |now, _, cx| {
                        let id = id.clone();
                        this.update(cx, |this, cx| this.pick(&id, Value::Bool(now), cx)).ok();
                    })
                };
                // A switch sits beside its title, as Settings' rows draw one.
                return div()
                    .debug_selector(move || selector)
                    .flex()
                    .items_start()
                    .gap(space::S3)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S0_5)
                            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(field.title.clone()))
                            .children(field.line.clone().map(|line| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)))
                            .children(why.map(|why| div().text_ui(TypeSize::Small).text_color(c.text_faint).child(why)))
                            .children(self.words_under(&field.id, cx)),
                    )
                    .child(div().flex_none().child(switch))
                    .into_any_element();
            }
            FieldKind::Pairs => {
                let rows: Vec<AnyElement> = self
                    .pairs
                    .get(&id)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (key, value))| {
                        let id = id.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(div().w(px(180.)).flex_none().child(framed(format!("settings-form-{id}-key-{ix}"), key, false, true, cx)))
                            .child(div().flex_1().min_w_0().child(framed(format!("settings-form-{id}-value-{ix}"), value, false, false, cx)))
                            .when(!disabled, |d| {
                                d.child(Button::icon_only(SharedString::from(format!("settings-form-{id}-remove-{ix}")), IconName::Close, "Remove").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(list) = this.pairs.get_mut(&id)
                                        && ix < list.len()
                                    {
                                        list.remove(ix);
                                    }
                                    this.changed(cx);
                                    cx.notify();
                                })))
                            })
                            .into_any_element()
                    })
                    .collect();
                let add_field = field.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .children(rows)
                    .when(!disabled, |d| {
                        d.child(div().flex().child(Button::new(SharedString::from(format!("settings-form-{id}-add")), "Add").size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| {
                            let made = this.pair(&add_field, String::new(), String::new(), cx);
                            window.focus(&made.0.focus_handle(cx), cx);
                            this.pairs.entry(add_field.id.clone()).or_default().push(made);
                            cx.notify();
                        }))))
                    })
                    .into_any_element()
            }
            FieldKind::Secret => match self.texts.get(&id).cloned() {
                Some(entity) => {
                    let revealed = self.revealed.contains(&id);
                    // (A note's lines show as they are: its eye is there only to read what's kept.)
                    // (Only where there's something to show: a kept value, or what's typed. A field
                    // whose value is kept on another computer has nothing until something's typed.)
                    let typed = !entity.read(cx).text().is_empty();
                    // (One that can't be changed here is only looked at: its eye reads it, and hides it.)
                    let eye = if disabled { field.shows.is_some() } else if field.multi { field.shows.is_some() && !typed } else { field.shows.is_some() || typed };
                    let (icon, label) = if revealed { (IconName::EyeOff, "Hide") } else { (IconName::Eye, "Show") };
                    let id = id.clone();
                    div()
                        .flex()
                        .when(field.multi, |d| d.items_start())
                        .when(!field.multi, |d| d.items_center())
                        .gap(space::S2)
                        .child(div().flex_1().min_w_0().child(framed(format!("settings-form-{id}-field"), entity, field.multi, field.mono, cx)))
                        .when(eye, |d| {
                            d.child(div().flex_none().when(field.multi, |d| d.pt(px(4.))).child(Button::icon_only(SharedString::from(format!("settings-form-{id}-show")), icon, label).ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.show_or_hide(&id, cx)))))
                        })
                        .into_any_element()
                }
                None => div().into_any_element(),
            },
            FieldKind::File => {
                let words = field.file.clone();
                let file = values.get(&id).cloned().unwrap_or(Value::Null);
                let chosen = file.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned);
                let size = file.get("size").and_then(Value::as_u64).or_else(|| file.get("data").and_then(Value::as_str).map(|data| ((data.len() / 4) * 3).saturating_sub(data.bytes().rev().take_while(|byte| *byte == b'=').count().min(2)) as u64));
                let file_selector = format!("settings-form-{id}-file");
                let button = words.clone().filter(|_| !disabled).map(|words| {
                    let id = id.clone();
                    let label = if chosen.is_some() { words.replace.clone().unwrap_or(words.choose.clone()) } else { words.choose.clone() };
                    Button::new(SharedString::from(format!("settings-form-{id}-choose")), label).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.choose_file(&id, cx)))
                });
                let drop_id = id.clone();
                let drops = words.as_ref().is_some_and(|words| words.drop.is_some()) && !disabled;
                let card = div()
                    .id(SharedString::from(file_selector.clone()))
                    .debug_selector(move || file_selector)
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .rounded(radius::POPOVER)
                    .when(drops, |d| d.drag_over::<gpui::ExternalPaths>(move |s, _, _, _| s.border_color(c.accent).bg(c.hover)).on_drop(cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                        if let Some(path) = paths.paths().first().cloned() {
                            this.dropped_file(&drop_id, path, cx);
                        }
                    })));
                match (&chosen, drops) {
                    // Chosen: the file as a card, its name and size, and Replace….
                    (Some(name), true) => card
                        .p(space::S3)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.sunken)
                        .child(div().flex().flex_none().items_center().justify_center().size(px(32.)).rounded(radius::NAV).bg(c.card).border_1().border_color(c.border).child(Icon::new(IconName::File).size(IconSize::Nav).color(c.icon)))
                        .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(div().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(name.clone())).children(size.map(|size| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_box::display_words::file_size(size)))))
                        .children(button)
                        .into_any_element(),
                    // None yet: a place to drop one, or choose it.
                    (None, true) => card
                        .px(space::S4)
                        .py(space::S4)
                        .border_1()
                        .border_dashed()
                        .border_color(c.border_strong)
                        .bg(c.sunken)
                        .child(Icon::new(IconName::File).size(IconSize::Nav).color(c.icon))
                        .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(words.as_ref().and_then(|words| words.drop.clone()).unwrap_or_default()))
                        .children(button)
                        .into_any_element(),
                    // A file field without a drop target.
                    _ => {
                        let name = chosen.clone().or_else(|| words.as_ref().map(|words| words.none.clone())).unwrap_or_default();
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(card.flex_1().min_w_0().h(px(32.)).px(space::S3).gap(space::S2).rounded(radius::NAV).border_1().border_color(c.border_strong).bg(c.card)
                                .child(Icon::new(IconName::File).size(IconSize::Nav).color(c.icon))
                                .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Body).text_color(if chosen.is_some() && !disabled { c.text } else { c.text_muted }).child(name)))
                            .children(button)
                            .into_any_element()
                    }
                }
            }
            FieldKind::Unknown => div().text_ui(TypeSize::Small).text_color(c.text_muted).child("A newer Kuvo changes this").into_any_element(),
        };
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap(space::S1_5)
            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(field.title.clone()))
            .child(control)
            .children(field.line.clone().map(|line| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)))
            .children(self.quiet.as_ref().filter(|(at, _)| *at == field.id).map(|(_, words)| div().debug_selector(|| "settings-form-quiet".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(words.clone())))
            .children(why.map(|why| div().text_ui(TypeSize::Small).text_color(c.text_faint).child(why)))
            .children(self.words_under(&field.id, cx))
            .into_any_element()
    }

    /// The box's words under a field: what it'll do, that it's there, or what's wrong.
    fn words_under(&self, id: &str, cx: &App) -> Vec<AnyElement> {
        let c = &cx.theme().colors;
        self.words_for(id)
            .into_iter()
            .enumerate()
            .map(|(ix, words)| {
                let selector = format!("settings-form-{id}-words-{ix}");
                let (icon, color) = match words.tone {
                    WordsTone::Good => (Some(IconName::Check), c.success),
                    WordsTone::Warning => (Some(IconName::Warning), c.warning),
                    WordsTone::Quiet => (None, c.text_faint),
                };
                div()
                    .debug_selector(move || selector)
                    .flex()
                    .items_start()
                    .gap(space::S1_5)
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .children(icon.map(|icon| div().pt(px(2.)).child(Icon::new(icon).size(IconSize::Nav).color(color))))
                    .child(div().flex_1().min_w_0().child(words.words))
                    .into_any_element()
            })
            .collect()
    }
}
