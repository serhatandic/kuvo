//! A box's settings as it describes them (PROTOCOL.md, "A box's settings", `settings`): its
//! sections, each section's page of rows, a change to one row from the revision it was read at,
//! what a row offers to do, and a page followed as it changes. A client draws each row by its
//! [`Kind`], in the box's words; nothing here knows what any setting is.

pub use kuvo_protocol::settings_pages::accounts::UpdateDetails;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::{Error, Refusal, Result};
use crate::follow::{Follow, Followed, follow_lines, follow_lines_filled};
use crate::paths::segment;
use crate::transport::Request;

/// One of a box's sections, for a sidebar and search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub id: String,
    pub title: String,
    /// The heading it's under ("Agents & Tools").
    #[serde(default)]
    pub group: String,
    /// Its icon by name (`shield`, `globe`): one this client hasn't, it draws with its own.
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub line: String,
    /// What search finds it by besides its title and line.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// The computer tab for pages that belong to one.
    #[serde(default)]
    pub tab: Option<String>,
}

/// A section's page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Page {
    /// Returned only to the desktop that requested a log snapshot.
    #[serde(default, rename = "diagnosticLogs")]
    pub diagnostic_logs: Option<String>,
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    /// A flow started by this very action, whose browser return is prepared before it opens.
    #[serde(default, rename = "startedFlow")]
    pub started_flow: Option<String>,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub groups: Vec<Group>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub notes: Vec<Note>,
    /// It didn't answer in time inside a whole tab (`settings.tabs`): its heading says so, and it
    /// has nothing to change.
    #[serde(default, rename = "timedOut")]
    pub timed_out: bool,
    /// What an action that was just done leads on to (an install's sign-in), by row and action.
    #[serde(default, rename = "nextAction")]
    pub next_action: Option<NextAction>,
    /// It needs the person, in a word or two for beside its name in a sidebar ("Signed out").
    #[serde(default)]
    pub needs: Option<String>,
    /// (The Vault's.) Every bot of yours, once for all its forms ([`Page::whole`]).
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub bots: Vec<PageBot>,
}

/// One of a page's bots, as a form's choice draws it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PageBot {
    #[serde(flatten)]
    pub choice: Choice,
    /// It lives on another of your computers.
    #[serde(default)]
    pub elsewhere: bool,
}

/// What an action leads on to, on the page it answered with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NextAction {
    pub row: String,
    pub action: String,
    /// The sheet it opens, where no row offers it (yet).
    #[serde(default, rename = "accountAction")]
    pub account_action: Option<AccountAction>,
}

/// One of a computer's Settings tabs, whole (`kuvo/settings/tabs/:tab`): its sections' pages in
/// order, and how soon a client without streaming reads it again.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub id: String,
    pub sections: Vec<Page>,
    pub retry_after: Option<u64>,
    first_line: Option<String>,
    raw: Vec<Value>,
}

impl<'de> Deserialize<'de> for Tab {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Said {
            id: String,
            #[serde(default)]
            sections: Vec<Value>,
            #[serde(default)]
            retry_after: Option<u64>,
            #[serde(default)]
            first_line: Option<String>,
        }
        let said = Said::deserialize(deserializer)?;
        let sections = crate::accounts::readable(Value::Array(said.sections.clone())).map_err(serde::de::Error::custom)?;
        Ok(Tab { id: said.id, sections, retry_after: said.retry_after, first_line: said.first_line, raw: said.sections })
    }
}

impl Tab {
    /// Its sections' pages as the box said them, with what this client doesn't know: what's kept
    /// of them reads the same as when it was said.
    pub fn raw(&self) -> &[Value] {
        &self.raw
    }

    // Reassemble before the latest-value channel can coalesce the snapshot and its update.
    fn assembled(self, previous: &mut Option<Self>) -> Option<Self> {
        if let Some(line) = self.first_line {
            let tab = previous.as_mut().filter(|tab| tab.id == self.id)?;
            let raw = tab.raw.first_mut()?.as_object_mut()?;
            if line.is_empty() { raw.remove("line"); } else { raw.insert("line".into(), json!(line)); }
            tab.sections.first_mut()?.line = (!line.is_empty()).then_some(line);
        } else {
            *previous = Some(self);
        }
        previous.clone()
    }
}

/// An action that opens this client's own sign-in sheets (Accounts' Sign In, Add Another Account).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AccountAction {
    /// `signIn` or `addAccount`.
    pub kind: String,
    pub account: String,
    /// `agents` or `engine`.
    pub side: String,
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default, rename = "sheetTitle")]
    pub sheet_title: Option<String>,
    /// The computer it signs in on, by its key; absent: the one whose page it's on.
    #[serde(default)]
    pub computer: Option<String>,
    /// A line on the sheet, on whom to sign in as.
    #[serde(default)]
    pub note: Option<String>,
    /// Its agent, by service id, for the mark beside the sheet's title.
    #[serde(default)]
    pub mark: Option<String>,
}

/// How something stands, quietly beside its name: its words, and an icon's name before them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Standing {
    pub words: String,
    #[serde(default)]
    pub icon: Option<String>,
}

/// A secret row's buttons, in the box's words.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SecretWords {
    pub replace: String,
    pub remove: String,
    pub cancel: String,
}

/// A card of rows, with its heading and the words under it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Group {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub rows: Vec<Row>,
    /// With no heading of its own, still a card of its own, never part of the one before it.
    #[serde(default)]
    pub apart: bool,
    /// Whose mark its heading has (a service id): its rows don't repeat it.
    #[serde(default)]
    pub mark: Option<String>,
}

/// Words on a page, after its groups.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Note {
    pub words: String,
    #[serde(default)]
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Warning,
    /// (And one a newer box says that this client doesn't know.)
    #[default]
    #[serde(other)]
    Quiet,
}

/// What a row is drawn as. One a newer box sends that this client doesn't know is `Unknown`: its
/// title and line are drawn, with words that a newer Kuvo changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Switch,
    Choice,
    Text,
    Number,
    Folder,
    Secret,
    Status,
    Actions,
    List,
    Meter,
    Open,
    Steps,
    Custom,
    #[serde(other)]
    Unknown,
}

/// Whether a row or an action can be changed from here, or why not, in the box's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Can {
    Yes,
    No(String),
}

impl<'de> Deserialize<'de> for Can {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Can, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Yes(bool),
            No { why: String },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Yes(true) => Can::Yes,
            // (`false` isn't something a box says; read as no, with nothing to show.)
            Wire::Yes(false) => Can::No(String::new()),
            Wire::No { why } => Can::No(why),
        })
    }
}

/// What's asked first, in the box's words.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Confirm {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub button: String,
}

/// Something a row offers to do.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub confirm: Option<Confirm>,
    /// An address this client opens itself, sending nothing.
    #[serde(default)]
    pub opens: Option<String>,
    /// Absent: it can be done.
    #[serde(default)]
    pub can: Option<Can>,
    /// What it asks for before it's done (`settings.flows`).
    #[serde(default)]
    pub form: Option<Form>,
    /// It lets something use what's yours from now on: a client makes sure it's you first.
    #[serde(default)]
    pub verified: bool,
    /// Text this client puts on the clipboard, sending nothing.
    #[serde(default)]
    pub copies: Option<String>,
    /// A sheet of this client's it opens, sending nothing: `remove-kuvo`, Remove Kuvo from the
    /// computer whose page it is (`kuvo/removal`).
    #[serde(default)]
    pub sheet: Option<String>,
    /// What it offers in turn, as a menu under its button (Add…'s kinds): each one of these.
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub menu: Vec<Action>,
    /// An icon drawn beside its words in a menu, by name (the set a section's icon is from).
    #[serde(default)]
    pub icon: Option<String>,
    /// In a menu: a line drawn above it, setting it apart.
    #[serde(default)]
    pub divider: bool,
    /// In a menu: words over it, on what it and those after it are ("Sign in on").
    #[serde(default)]
    pub heading: Option<String>,
    /// In a menu: a quiet line under its words.
    #[serde(default)]
    pub detail: Option<String>,
    /// In a menu, one that's on or off: whether it's on.
    #[serde(default)]
    pub checked: Option<bool>,
    /// Where it's drawn on its row: `button`, or `menu` (the row's "…").
    #[serde(default)]
    pub placement: Option<String>,
    /// What its row says while it's done.
    #[serde(default, rename = "busyWords")]
    pub busy_words: Option<String>,
    /// The revision it's sent with, where the box gives it (a whole tab's).
    #[serde(default)]
    pub was: Option<String>,
    /// It opens this client's sign-in sheet instead of being sent.
    #[serde(default, rename = "accountAction")]
    pub account_action: Option<AccountAction>,
}

/// A bot as a row or a choice draws it: its id, and how it looks (its face).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Face {
    pub bot: String,
    #[serde(flatten)]
    pub look: crate::areas::Look,
}

/// Who asked for what a form adds, drawn under its title: their name and face, and what they did.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct From {
    pub title: String,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub face: Option<Face>,
}

/// Picks of several, drawn under a `choice` while it's `on` (some of your bots, by their faces):
/// sent as `id`, the list of the picked ones' ids.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Many {
    pub id: String,
    pub on: String,
    #[serde(default)]
    pub value: Vec<String>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub choices: Vec<Choice>,
    /// Any of the page's bots, instead of `choices`.
    #[serde(default)]
    pub all: bool,
    /// Why some may be missing (a computer that hasn't said its bots yet).
    #[serde(default)]
    pub line: Option<String>,
}

/// One of a list's filters: its items whose `filter` is its id (`all`: every one).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Filter {
    pub id: String,
    pub title: String,
}

/// A form an action asks to be filled in first: its sheet's title, its button's words, its fields
/// in order and a line under them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Form {
    /// The Add sheet's title when this form presents a Vault access list.
    #[serde(default, rename = "accessTitle")]
    pub access_title: Option<String>,
    pub title: String,
    pub submit: String,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub note: Option<String>,
    /// A form-specific revision overrides the revision of its row.
    #[serde(default)]
    pub revision: Option<String>,
    /// A line under its title, on what it's for.
    #[serde(default)]
    pub line: Option<String>,
    /// Who asked for what it adds.
    #[serde(default)]
    pub from: Option<From>,
    /// `destructive`: it takes something away for good, so it's asked as a confirmation is.
    #[serde(default)]
    pub style: Option<String>,
    /// The action of its row that takes away what the form changes: offered at its foot.
    #[serde(default)]
    pub deletes: Option<String>,
    /// Sent, its sheet closes: its row says how it goes (something that takes its time).
    #[serde(default)]
    pub behind: bool,
    /// What it offers each of the page's bots that has no field in it: those that may not use the
    /// item. (An older computer's form has a field for every bot, and no `rest`.)
    #[serde(default)]
    pub rest: Option<Rest>,
}

/// What a form offers each bot it has no field for.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rest {
    pub value: Value,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub can: Option<Can>,
    /// Only the bots of the computer whose page it is: the item is kept nowhere else.
    #[serde(default)]
    pub here: bool,
}

impl Form {
    pub fn destroys(&self) -> bool {
        self.style.as_deref() == Some("destructive")
    }

    /// The choice picked in one of its fields that says what sending the form comes to then (its
    /// button's words, its note): the form's own words are for when none does.
    pub fn picked<'a>(&'a self, values: &serde_json::Map<String, Value>) -> Option<&'a Choice> {
        self.fields.iter().filter(|field| field.is_shown(values)).find_map(|field| {
            let value = values.get(&field.id).and_then(Value::as_str)?;
            field.choices.iter().find(|choice| choice.id == value && (choice.submit.is_some() || choice.note.is_some()))
        })
    }
}

/// What a form's field is drawn as; one this client doesn't know is `Unknown` (its title is drawn,
/// with words that a newer Kuvo changes it, and its value is sent as it came).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldKind {
    Text,
    Lines,
    Choice,
    Switch,
    Folder,
    Pairs,
    /// Hidden as it's typed (several lines, with `multi`: a note's text, not hidden); it opens empty.
    Secret,
    /// A file chosen on this computer, sent as `{name, data}`.
    File,
    #[serde(other)]
    Unknown,
}

/// One of a form's fields.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Field {
    /// A bot whose permission this field edits.
    #[serde(default)]
    pub face: Option<Face>,
    pub id: String,
    pub title: String,
    pub kind: FieldKind,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub mono: bool,
    #[serde(default)]
    pub folder: Option<Folder>,
    #[serde(default)]
    pub pairs: Option<PairWords>,
    #[serde(default)]
    pub shown: Option<Shown>,
    #[serde(default)]
    pub can: Option<Can>,
    /// A `secret`'s: several lines.
    #[serde(default)]
    pub multi: bool,
    /// A `secret`'s: where the value it keeps is read when you ask to see it.
    #[serde(default)]
    pub shows: Option<Shows>,
    /// A `pairs`' values: hidden as they're typed.
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub file: Option<FileWords>,
    /// It lets something use what's yours from now on: a client makes sure it's you first.
    #[serde(default)]
    pub verified: bool,
    /// A `choice`'s picks of several, drawn under it while one of its choices is chosen.
    #[serde(default)]
    pub many: Option<Many>,
    /// A `choice`'s: `rows`, each on a line of its own with what it comes to at its end.
    #[serde(default)]
    pub look: Option<String>,
}

impl Field {
    /// Whether it's drawn with these values: always, or while the field it follows is one of its own.
    pub fn is_shown(&self, values: &serde_json::Map<String, Value>) -> bool {
        self.shown.as_ref().is_none_or(|shown| values.get(&shown.field).and_then(Value::as_str).is_some_and(|value| shown.is.iter().any(|each| each == value)))
    }

    pub fn why_not(&self) -> Option<&str> {
        match &self.can {
            Some(Can::No(why)) => Some(why),
            _ => None,
        }
    }
}

/// A `pairs` field's placeholders, for a name and its value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PairWords {
    pub key: String,
    pub value: String,
}

/// Where a `secret` field's kept value is read, only when you ask to see it: `GET route` of the
/// same box, whose `values[field]` it is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Shows {
    pub route: String,
    pub field: String,
    /// What the system's check (Touch ID, Windows Hello) says it's for: "show the password for
    /// Stripe", where supplied.
    #[serde(default)]
    pub reason: Option<String>,
    /// Read from the box on this computer (its copy here), not the box the page came from: a box
    /// sends values only to the app on its own computer (#5588).
    #[serde(default)]
    pub local: bool,
}

/// A `file` field's words: its button's, and what it says before one is chosen.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileWords {
    pub choose: String,
    pub none: String,
    /// Its button once a file is chosen (none: `choose`'s words).
    #[serde(default)]
    pub replace: Option<String>,
    /// What it says before a file is chosen, where one can be dropped on it.
    #[serde(default)]
    pub drop: Option<String>,
}

/// Whether `route` is the vault's values route for one item (`kuvo/vault/items/v_<10>/values`),
/// the only place a `secret` field's kept value is read from.
pub fn is_values_route(route: &str) -> bool {
    let Some(id) = route.strip_prefix("kuvo/vault/items/").and_then(|rest| rest.strip_suffix("/values")) else { return false };
    id.len() == 12 && id.starts_with("v_") && id[2..].bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// The most of a chosen file a form sends; one bigger is sent as its name and size alone.
pub const MOST_FILE_BYTES: usize = 1_000_000;

/// A file chosen for a `file` field, as its value: `{name, data}` (its bytes, standard base64), or
/// for one bigger than a form sends (`size`, its real size), `{name, size}`.
pub fn file_value(name: &str, bytes: &[u8], size: u64) -> Value {
    if bytes.len() > MOST_FILE_BYTES || size > MOST_FILE_BYTES as u64 {
        return json!({ "name": name, "size": size });
    }
    use base64::Engine as _;
    json!({ "name": name, "data": base64::engine::general_purpose::STANDARD.encode(bytes) })
}

/// A form's values as a check gets them: what's secret never goes with a check (PROTOCOL.md, "A
/// box's settings"). A `secret` field's text is a `•` for each character, a `secret` pairs' values
/// too (their names as typed), and a `file` is its name and size, without its bytes.
pub fn for_check(fields: &[Field], values: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    fn dots(value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String("\u{2022}".repeat(text.chars().count())),
            // (Anything else in a secret's place is no text to count: sent as nothing.)
            _ => Value::Null,
        }
    }
    let mut checked = values.clone();
    for field in fields {
        let Some(value) = checked.get_mut(&field.id) else { continue };
        match field.kind {
            FieldKind::Secret => *value = dots(value),
            FieldKind::Pairs if field.secret => {
                if let Some(list) = value.as_array_mut() {
                    for pair in list {
                        if let Some(each) = pair.get_mut("value") {
                            *each = dots(each);
                        }
                    }
                }
            }
            FieldKind::File => {
                if let Some(file) = value.as_object() {
                    let size = file.get("size").and_then(Value::as_u64).or_else(|| file.get("data").and_then(Value::as_str).map(base64_size));
                    let mut kept = serde_json::Map::new();
                    if let Some(name) = file.get("name") {
                        kept.insert("name".into(), name.clone());
                    }
                    if let Some(size) = size {
                        kept.insert("size".into(), json!(size));
                    }
                    *value = Value::Object(kept);
                } else if !value.is_null() {
                    *value = Value::Null;
                }
            }
            _ => {}
        }
    }
    checked
}

/// How many bytes standard base64 `data` holds.
fn base64_size(data: &str) -> u64 {
    let padding = data.bytes().rev().take_while(|byte| *byte == b'=').count().min(2);
    ((data.len() / 4) * 3).saturating_sub(padding) as u64
}

/// When a field is drawn: while `field` is one of `is`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Shown {
    pub field: String,
    #[serde(default)]
    pub is: Vec<String>,
}

/// How a thing stands, beside its title.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Badge {
    pub words: String,
    #[serde(default)]
    pub tone: BadgeTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BadgeTone {
    Good,
    Busy,
    Warning,
    Failed,
    /// (And one a newer box names.)
    #[default]
    #[serde(other)]
    Quiet,
}

/// One more line under a row, set apart.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Notice {
    pub words: String,
    #[serde(default)]
    pub tone: Tone,
}

/// A flow the box leads for a row (a sign-in in the browser).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Flow {
    pub id: String,
    pub state: FlowState,
    pub title: String,
    #[serde(default)]
    pub line: String,
    /// The page to finish it on: opened by the client that started it, once.
    #[serde(default)]
    pub opens: Option<String>,
    /// Where the page you end on is pasted back, and the action that takes it.
    #[serde(default)]
    pub code: Option<FlowCode>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FlowState {
    Waiting,
    Done,
    #[serde(other)]
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FlowCode {
    pub title: String,
    pub placeholder: String,
    pub action: String,
}

/// The box's words under one of a form's fields.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FieldWords {
    pub id: String,
    pub words: String,
    #[serde(default)]
    pub tone: WordsTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WordsTone {
    Good,
    Warning,
    /// (And one a newer box names.)
    #[default]
    #[serde(other)]
    Quiet,
}

/// A form's values checked as they're typed: each field's words, whether it can be sent, and
/// values the box fills in.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Checked {
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub fields: Vec<FieldWords>,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub values: Option<serde_json::Map<String, Value>>,
}

/// What a form sent came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    /// Done, or stale: as a change.
    Changed(Changed),
    /// Its values refused: why, and each field's words (the form stays).
    Refused { message: String, fields: Vec<FieldWords> },
}

impl Action {
    /// Why it can't be done from here, where it can't.
    pub fn why_not(&self) -> Option<&str> {
        match &self.can {
            Some(Can::No(why)) => Some(why),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Choice {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    /// (A form's.) Picking it lets something use what's yours more: a client makes sure it's you
    /// first.
    #[serde(default)]
    pub verified: bool,
    /// The bot it is, where it's one: drawn by its face.
    #[serde(default)]
    pub face: Option<Face>,
    /// The model it is, where it's one: a client draws its model picker for the field.
    #[serde(default)]
    pub model: Option<crate::models::Starred>,
    /// Where it can be used, in words, for one that isn't on all of your computers; a bot's
    /// computer, as a list of them says it on every row.
    #[serde(default)]
    pub place: Option<String>,
    /// The provider's picker description, given once for its list of models.
    #[serde(default, rename = "modelProvider")]
    pub model_provider: Option<crate::models::Provider>,
    /// The service it is, where it's one (a coding agent): a client draws its mark beside it.
    #[serde(default)]
    pub mark: Option<String>,
    /// (Drawn on a line of its own.) What picking it comes to, at its end.
    #[serde(default)]
    pub aside: Option<String>,
    /// (A row's.) What's asked before it's picked.
    #[serde(default)]
    pub confirm: Option<Confirm>,
    /// In a menu: a line drawn above it, setting it apart.
    #[serde(default)]
    pub divider: bool,
    /// Absent: it can be picked.
    #[serde(default)]
    pub can: Option<Can>,
    /// (A form's.) The form's button and its note while this one is picked.
    #[serde(default)]
    pub submit: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// (A form's.) The form's button opens this client's sign-in sheet while this one is picked,
    /// instead of being sent.
    #[serde(default, rename = "accountAction")]
    pub account_action: Option<AccountAction>,
}

impl Choice {
    pub fn can_be_picked(&self) -> bool {
        !matches!(self.can, Some(Can::No(_)))
    }
}

/// How what a row tells of stands: still going on, done, or it couldn't.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Going,
    Done,
    Failed,
    /// (One a newer box says that this client doesn't know: nothing is drawn for it.)
    #[serde(other)]
    Other,
}

/// A list an `open` row opens as a page of its own, to pick several from: sent with the row's
/// action `action` as `{"trees": [ids]}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Picks {
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    pub action: String,
    /// The words before its button with none picked, and with some (`{size}`: what they take).
    #[serde(default)]
    pub none: String,
    #[serde(default)]
    pub some: String,
    /// The button's words with none picked, and with some (`{n}`: how many).
    pub button: String,
    #[serde(default, rename = "buttonSome")]
    pub button_some: String,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub items: Vec<PickItem>,
}

/// One of them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PickItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    /// Absent: it can be picked.
    #[serde(default)]
    pub can: Option<Can>,
    #[serde(default)]
    pub state: Option<State>,
    /// How much it takes, in bytes: none while it isn't measured.
    #[serde(default)]
    pub value: Option<u64>,
    #[serde(default)]
    pub aside: Option<String>,
    /// How much it takes is still being measured.
    #[serde(default)]
    pub measuring: bool,
}

impl PickItem {
    pub fn can_be_picked(&self) -> bool {
        !matches!(self.can, Some(Can::No(_)))
    }
}

/// One of a `meter` row's windows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Window {
    pub title: String,
    /// How much is used, 0 to 1.
    #[serde(default)]
    pub used: f64,
    /// When it starts over (ms since 1970).
    #[serde(default)]
    pub resets: Option<f64>,
    /// How much is used, in the box's words ("40% used").
    #[serde(default)]
    pub words: Option<String>,
    #[serde(default)]
    pub level: Option<crate::areas::Level>,
    /// When it starts over, in the box's words.
    #[serde(default, rename = "resetWords")]
    pub reset_words: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Lines { pub min: usize, pub max: usize }
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Folder {
    pub choose: String,
    pub clear: String,
    pub prompt: String,
    pub message: String,
    /// Its row's one button, which chooses another: the folder is then said in the row's line,
    /// and there's no field to type it in.
    #[serde(default)]
    pub button: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Search { pub placeholder: String, pub empty: String }
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Suggestion { pub value: f64, pub title: String }

/// One part of a `meter` row's whole (what Kuvo keeps on a computer): its name, how much, its words,
/// and what it's made of.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Part {
    #[serde(default)]
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub value: f64,
    #[serde(default)]
    pub words: String,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Unit { pub name: String, pub factor: f64, pub decimals: usize, pub rounding: Rounding }
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Rounding { Nearest }

impl Unit {
    pub fn number(&self, value: f64) -> String {
        let scale = 10_f64.powi(self.decimals as i32);
        let number = match self.rounding { Rounding::Nearest => (value / self.factor * scale).round() / scale };
        let number = if number == 0.0 { 0.0 } else { number };
        let text = format!("{:.*}", self.decimals, number);
        if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
    }
    pub fn display(&self, value: f64) -> String { format!("{} {}", self.number(value), self.name) }
}

/// `bytes` in words, to a tenth, as a box says a size: "5.2 GB".
pub fn file_size(bytes: u64) -> String {
    let unit = |step: usize| Unit { name: ["bytes", "KB", "MB", "GB", "TB"][step].into(), factor: 1000_f64.powi(step as i32), decimals: 1, rounding: Rounding::Nearest };
    let step = (0..4).find(|step| (bytes as f64 / unit(*step).factor * 10.).round() < 10_000.).unwrap_or(4);
    unit(step).display(bytes as f64)
}

/// What's said of a row's value, apart from its line.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Said {
    pub words: String,
    #[serde(default)]
    pub undo: Option<Undo>,
}

/// The value a row had before, to choose again.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Undo {
    pub title: String,
    pub value: Value,
}

/// A row, with its kind's fields (those of other kinds are left empty).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub computer: Option<crate::areas::SetupComputer>,
    #[serde(default)]
    pub away: bool,
    #[serde(rename = "lastSeen")]
    pub last_seen: Option<u64>,
    #[serde(default)]
    pub line: Option<String>,
    /// Who changed what counts on every computer, or that a change waits.
    #[serde(default)]
    pub said: Option<Said>,
    #[serde(default)]
    pub tone: Tone,
    pub kind: Kind,
    #[serde(default)]
    pub value: Option<Value>,
    /// None for a row with nothing to change.
    #[serde(default)]
    pub can: Option<Can>,
    /// Sent back as `was` with a change to it.
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub confirm: Option<Confirm>,
    #[serde(default)]
    pub busy: Option<String>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub choices: Vec<Choice>,
    /// A `choice`'s: `rows` has them one under the other, each with its line.
    #[serde(default)]
    pub look: Option<String>,
    /// Its title is what someone typed (a command, a file).
    #[serde(default)]
    pub mono: bool,
    #[serde(default)]
    pub lines: Option<Lines>,
    #[serde(default)]
    pub folder: Option<Folder>,
    #[serde(default)]
    pub search: Option<Search>,
    #[serde(default)]
    pub unit: Option<Unit>,
    #[serde(default)]
    pub suggestions: Vec<Suggestion>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// A `secret`'s: whether one is set.
    #[serde(default)]
    pub set: bool,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub actions: Vec<Action>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub windows: Vec<Window>,
    /// A `meter`'s parts of a whole, instead of windows.
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub parts: Vec<Part>,
    /// What those parts are of, where they aren't all of it: the rest of its bar is free.
    #[serde(default)]
    pub whole: Option<f64>,
    #[serde(default)]
    pub state: Option<State>,
    /// An `open` row's: the list it opens, to pick several from.
    #[serde(default)]
    pub pick: Option<Picks>,
    #[serde(default)]
    pub section: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
    /// An `open` row's integration, by its id: its sheet in Marketplace, which this
    /// client opens itself (the Vault's Integration Tokens, #5638).
    #[serde(default)]
    pub integration: Option<String>,
    /// The computer whose sign-in an `integration` row is, by its key: the sheet opens at its row.
    #[serde(default, rename = "integrationComputer")]
    pub integration_computer: Option<String>,
    /// A picture drawn before its title (an integration's), read from this route of the same box.
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub start: Option<Action>,
    #[serde(default)]
    pub name: Option<String>,
    /// A `list`'s rows.
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub items: Vec<Row>,
    #[serde(default)]
    pub add: Option<Action>,
    #[serde(default)]
    pub empty: Option<String>,
    /// How it stands, beside its title (`settings.flows`).
    #[serde(default)]
    pub badge: Option<Badge>,
    #[serde(default)]
    pub notice: Option<Notice>,
    #[serde(default)]
    pub flow: Option<Flow>,
    /// An icon drawn before its title, by name (the set a section's icon is from): what kind of
    /// thing it is.
    #[serde(default)]
    pub icon: Option<String>,
    /// Its icon by itself, in no tile.
    #[serde(default, rename = "plainIcon")]
    pub plain_icon: bool,
    /// The bot it's about, drawn by its face before its title.
    #[serde(default)]
    pub face: Option<Face>,
    /// Quiet words before its control, each apart (only what isn't as usual: "Asks first").
    #[serde(default)]
    pub tags: Vec<String>,
    /// Quiet words at its end, before its control.
    #[serde(default)]
    pub aside: Option<String>,
    /// They aren't known yet: how much it takes is being measured.
    #[serde(default)]
    pub measuring: bool,
    /// A list's item: which of the list's filters it's under.
    #[serde(default)]
    pub filter: Option<String>,
    /// A list's: its filters, "all" first.
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub filters: Vec<Filter>,
    /// A list's: how many it holds, beside its title.
    #[serde(default)]
    pub count: Option<u64>,
    /// A list's: folded to its one line (its title), opened to show its items.
    #[serde(default)]
    pub folded: bool,
    /// A list's: what it offers while it has nothing, under its `empty` words.
    #[serde(default, rename = "emptyActions", deserialize_with = "crate::accounts::readable")]
    pub empty_actions: Vec<Action>,
    /// The service it's for, by the box's id: its mark drawn before its title (an account's).
    #[serde(default)]
    pub mark: Option<String>,
    /// A program's version, or that it's being checked: a slot of its own beside the row, never
    /// part of its line.
    #[serde(default, rename = "versionWords")]
    pub version_words: Option<String>,
    /// How a program's version stands, as last checked ("Up to date"), beside it.
    #[serde(default)]
    pub standing: Option<Standing>,
    /// What a choice shows, in the box's words (a model with its thinking).
    #[serde(default, rename = "words")]
    pub shown: Option<String>,
    #[serde(default, rename = "secretWords")]
    pub secret_words: Option<SecretWords>,
}

impl Row {
    /// Why it can't be changed from here, where it can't.
    pub fn why_not(&self) -> Option<&str> {
        match &self.can {
            Some(Can::No(why)) => Some(why),
            _ => None,
        }
    }

    /// A `switch`'s value.
    pub fn is_on(&self) -> bool {
        self.value.as_ref().and_then(Value::as_bool).unwrap_or(false)
    }

    /// A `choice`'s chosen one, or a `status`'s words.
    pub fn words(&self) -> Option<&str> {
        self.value.as_ref().and_then(Value::as_str)
    }

    /// The choice shown now: the one whose id is the value.
    pub fn chosen(&self) -> Option<&Choice> {
        let value = self.words()?;
        self.choices.iter().find(|choice| choice.id == value)
    }
}

impl Page {
    /// A row by its id, a list's items too.
    pub fn row(&self, id: &str) -> Option<&Row> {
        self.groups.iter().flat_map(|group| &group.rows).flat_map(|row| std::iter::once(row).chain(&row.items)).find(|row| row.id == id)
    }

    /// Its rows, a list's items too.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.groups.iter().flat_map(|group| &group.rows).flat_map(|row| std::iter::once(row).chain(&row.items))
    }

    /// `form`, one of this page's, with the page's bots put in where it says it offers them: as the
    /// picks of an add sheet (those already picked first), and as a field each in an item's.
    pub fn whole(&self, form: &Form) -> Form {
        let mut form = form.clone();
        for many in form.fields.iter_mut().filter_map(|field| field.many.as_mut()).filter(|many| many.all) {
            many.choices = self.bots.iter().map(|bot| bot.choice.clone()).collect();
            many.choices.sort_by_key(|bot| !many.value.contains(&bot.id));
        }
        if let Some(rest) = form.rest.take() {
            let mut fields = Vec::new();
            for bot in &self.bots {
                let id = format!("bot-{}", bot.choice.id);
                if let Some(at) = form.fields.iter().position(|field| field.id == id) {
                    fields.push(form.fields.remove(at));
                } else if !(rest.here && bot.elsewhere) {
                    fields.push(Field {
                        face: bot.choice.face.clone(),
                        id,
                        title: bot.choice.title.clone(),
                        kind: FieldKind::Choice,
                        line: bot.choice.place.clone(),
                        value: Some(rest.value.clone()),
                        choices: rest.choices.clone(),
                        can: rest.can.clone(),
                        placeholder: None, mono: false, folder: None, pairs: None, shown: None, multi: false, shows: None,
                        secret: false, file: None, verified: false, many: None, look: None,
                    });
                }
            }
            form.fields.splice(..0, fields);
        }
        form
    }

    /// The row `row`'s action `action`, as the box finds it: the row's own, its list's Add… and
    /// Add…'s kinds, a flow's, and an empty list's first steps and their menus.
    pub fn action(&self, row: &str, action: &str) -> Option<(&Row, &Action)> {
        let row = self.row(row)?;
        row.find_action(action).map(|found| (row, found))
    }
}

impl Row {
    /// Its action `id`: its own, its list's Add… and Add…'s kinds, a flow's, and an empty list's
    /// first steps and their menus.
    pub fn find_action(&self, id: &str) -> Option<&Action> {
        fn with_menu(action: &Action) -> impl Iterator<Item = &Action> {
            std::iter::once(action).chain(&action.menu)
        }
        self.actions.iter().flat_map(with_menu)
            .chain(self.add.iter().flat_map(with_menu))
            .chain(self.flow.iter().flat_map(|flow| &flow.actions))
            .chain(self.empty_actions.iter().flat_map(with_menu))
            .find(|action| action.id == id)
    }

    /// Whether its action `id` is one of the kinds in its list's Add… menu (or an empty list's first
    /// steps): what it adds can't overwrite anything there, so the box doesn't hold it to a
    /// revision. (Add… with a form of its own, like New Agent…, is held to its form's.)
    pub fn adds(&self, id: &str) -> bool {
        let Some(found) = self.find_action(id) else { return false };
        found.form.is_some()
            && self.add.iter().flat_map(|add| &add.menu)
                .chain(self.empty_actions.iter().flat_map(|step| std::iter::once(step).chain(&step.menu)))
                .any(|kind| std::ptr::eq(kind, found))
    }
}

/// What a form's check came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// The box's words on its values, as they are.
    Checked(Checked),
    /// What the form shows changed since it was read (`409` with the page): the page as it is now,
    /// to read the form from again.
    Stale(Page),
}

/// What a change or an action came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Changed {
    /// Done: the page as it is now.
    Done(Page),
    /// Refused: the row changed since it was read (`409` with the page). The box's words, and the
    /// page as it is now, to draw instead.
    Stale { message: String, page: Page },
}

#[derive(Deserialize)]
struct Sections {
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    sections: Vec<Section>,
}

/// Something a search found in a box's settings: a section by its own words (no `row`), or a row
/// or a list's item on its page, with its words and the title of the card it's in.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Found {
    pub section: String,
    #[serde(default)]
    pub row: Option<String>,
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
}

/// What a box answered a search (`kuvo/settings?q=`): its sections, and what it found.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Searched {
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub sections: Vec<Section>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub found: Vec<Found>,
}

fn page_route(section: &str) -> String {
    format!("kuvo/settings/{}", segment(section))
}

impl BoxClient {
    fn settings_reader(&self, section: &str) -> BoxClient {
        if section == "archived" { self.setup_reader() } else { self.clone() }
    }

    /// This box's settings sections, in its order.
    pub fn settings_sections(&self) -> Result<Vec<Section>> {
        Ok(self.get::<Sections>("kuvo/settings")?.sections)
    }

    /// What `query` finds in this box's settings, as the box finds it.
    pub fn settings_search(&self, query: &str) -> Result<Searched> {
        self.get(&format!("kuvo/settings?q={}", crate::paths::query_value(query)))
    }

    /// A section's page.
    pub fn settings_page(&self, section: &str) -> Result<Page> {
        let page = self.settings_reader(section).get(&page_route(section))?;
        if section == "mcp" { self.observe_mcp_returns(&page); }
        Ok(page)
    }

    pub fn refresh_setting_model_choices(&self, section: &str, row: &str, action: &str, field: &str) -> Result<Option<Vec<Choice>>> {
        let page: Page = self.get(&format!("{}?refresh-models=1", page_route(section)))?;
        Ok(page.row(row)
            .and_then(|row| row.actions.iter().chain(row.add.iter()).find(|each| each.id == action))
            .and_then(|action| action.form.as_ref())
            .and_then(|form| form.fields.iter().find(|each| each.id == field))
            .map(|field| field.choices.clone()))
    }

    /// A computer's Settings tab, whole: each of its sections' pages, read together by the box.
    pub fn settings_tab(&self, tab: &str) -> Result<Tab> {
        self.get(&format!("kuvo/settings/tabs/{}", segment(tab)))
    }

    /// The same, where its answer comes by itself later ([`crate::transport::Transport::later`]).
    pub fn settings_tab_later(&self, tab: &str) -> Option<impl Future<Output = Result<Tab>> + use<>> {
        let request = Request::get(format!("kuvo/settings/tabs/{}", segment(tab)));
        let answer = self.later(&request)?;
        Some(async move {
            let answer = answer.recv().await.map_err(|_| Error::Unreachable("The connection closed.".into()))?;
            crate::client::decode(&request, &answer?)
        })
    }

    /// Follows a computer's Settings tab: whole as it is now, then whole again as it changes.
    pub fn follow_settings_tab(&self, tab: &str) -> Follow<Followed<Tab>> {
        let events = format!("kuvo/settings/tabs/{}/events", segment(tab));
        // Overview needs to withdraw permission warnings while the computer is restarting.
        if tab == "overview" {
            let mut previous = None;
            crate::follow::follow_lines_with(self, format!("{events}?lines=1"), move |tab: Tab| tab.assembled(&mut previous), true)
        } else {
            follow_lines(self, events)
        }
    }

    /// Follows a section's page: as it is now, and again as it changes.
    pub fn follow_settings_page(&self, section: &str) -> Follow<Followed<Page>> {
        let route = page_route(section);
        if section == "mcp" {
            let client = self.clone();
            follow_lines_filled(&self.settings_reader(section), format!("{route}/events"), move |page| {
                client.observe_mcp_returns(&page);
                page
            })
        } else {
            follow_lines(&self.settings_reader(section), format!("{route}/events"))
        }
    }

    /// Changes `row` to `value`, from the revision it was read at.
    pub fn change_setting(&self, section: &str, row: &Row, value: Value) -> Result<Changed> {
        self.change_setting_at(section, &row.id, &row.revision, value)
    }

    /// Changes the row `row` to `value`, from the revision (`was`) it was read at.
    pub fn change_setting_at(&self, section: &str, row: &str, was: &str, value: Value) -> Result<Changed> {
        let body = json!({ "row": row, "value": value, "was": was });
        let request = Request { method: "PATCH".into(), path: page_route(section), headers: Vec::new(), body: Some(body) };
        changed(self, &request)
    }

    /// Does what `row` offers (`action`, one that doesn't open an address), from the revision it
    /// was read at.
    pub fn setting_action(&self, section: &str, row: &Row, action: &Action) -> Result<Changed> {
        self.setting_action_at(section, &row.id, &row.revision, &action.id)
    }

    /// Does what the row `row` offers (`action`), from the revision (`was`) it was read at.
    pub fn setting_action_at(&self, section: &str, row: &str, was: &str, action: &str) -> Result<Changed> {
        let path = format!("{}/{}/{}", page_route(section), segment(row), segment(action));
        let mut request = Request::post(path, json!({ "was": was }));
        if section == "mcp" { request = crate::accounts::sign_in_client(request); }
        let result = changed(&self.settings_reader(section), &request)?;
        if section == "mcp" {
            self.after_mcp_action(&result);
        }
        Ok(result)
    }
}

impl BoxClient {
    /// Does what the row `row` offers (`action`) with its form's values (or a flow's code), from
    /// the revision (`was`) it was read at.
    pub fn setting_form_at(&self, section: &str, row: &str, was: &str, action: &str, values: &serde_json::Map<String, Value>) -> Result<Sent> {
        let path = format!("{}/{}/{}", page_route(section), segment(row), segment(action));
        let mut request = Request::post(path, json!({ "was": was, "values": values }));
        if section == "mcp" { request = crate::accounts::sign_in_client(request); }
        let response = self.send(&request)?;
        if response.status == 400 {
            #[derive(Deserialize)]
            struct Refused {
                #[serde(default)]
                message: String,
                #[serde(default, deserialize_with = "crate::accounts::readable")]
                fields: Vec<FieldWords>,
            }
            if let Ok(refused) = crate::client::read::<Refused>(&request, &response) {
                return Ok(Sent::Refused { message: refused.message, fields: refused.fields });
            }
        }
        let changed = answered(&request, &response)?;
        if section == "mcp" { self.after_mcp_action(&changed); }
        Ok(Sent::Changed(changed))
    }

    /// The value a `secret` field keeps, read only when you ask to see it (`shows`): `GET route`'s
    /// `values[field]`, the rest of the answer dropped as it's read. (Never in an error's words.)
    pub fn shown_secret(&self, shows: &Shows) -> Result<String> {
        // Only the vault's own values route, which notes that it was shown: no other, whatever a
        // box's page names.
        if !is_values_route(&shows.route) {
            return Err(Error::BadAnswer("That can't be shown here.".into()));
        }
        let mut answer: Value = self.value(&Request::get(shows.route.as_str()))?;
        let value = answer.get_mut("values").and_then(|values| values.get_mut(&shows.field)).map(Value::take);
        drop(answer);
        match value {
            Some(Value::String(text)) => Ok(text),
            _ => Err(Error::BadAnswer("There's nothing to show.".into())),
        }
    }

    /// A form's values checked as they're typed, changing nothing; or, where what it shows changed
    /// since it was read, the page as it is now.
    pub fn check_setting_form(&self, section: &str, row: &str, was: &str, action: &str, values: &serde_json::Map<String, Value>) -> Result<Check> {
        let path = format!("{}/{}/{}/check", page_route(section), segment(row), segment(action));
        let request = Request::post(path, json!({ "was": was, "values": values }));
        let response = self.send(&request)?;
        if !response.is_success() {
            return match answered(&request, &response)? {
                Changed::Stale { page, .. } => Ok(Check::Stale(page)),
                Changed::Done(_) => Err(Error::Unreadable),
            };
        }
        crate::client::decode(&request, &response).map(Check::Checked)
    }
}

fn mcp_return_key(flow: &str) -> String { format!("mcp:{flow}") }

impl BoxClient {
    /// Stop listening once the owning box says a flow is no longer pending.
    fn observe_mcp_returns(&self, page: &Page) {
        self.stop_missing_sign_in_returns("mcp:", |key| {
            page.rows().any(|row| row.flow.as_ref().is_some_and(|flow| {
                flow.state == FlowState::Waiting && mcp_return_key(&flow.id) == key
            }))
        });
    }

    fn after_mcp_action(&self, result: &Changed) {
        let page = match result {
            Changed::Done(page) => page,
            Changed::Stale { page, .. } => {
                self.observe_mcp_returns(page);
                return;
            }
        };
        self.observe_mcp_returns(page);
        let Some(started) = page.started_flow.as_deref() else { return };
        // Only a flow this action started, not other awaiting flows in the same page.
        let Some((row, flow)) = page.rows().filter_map(|row| row.flow.as_ref().map(|flow| (row, flow)))
            .find(|(_, flow)| flow.id == started && flow.state == FlowState::Waiting
                && flow.code.as_ref().is_some_and(|code| code.action == "finish")) else { return };
        let Some(opens) = flow.opens.as_deref() else { return };
        let client = self.clone();
        let row_id = row.id.clone();
        let flow_id = flow.id.clone();
        let revision = row.revision.clone();
        self.arm_sign_in_return(mcp_return_key(&flow.id), opens, move |address| {
            let values = json!({"code": address, "flowId": flow_id});
            let values = values.as_object().expect("object");
            let finish = |was: &str| client.setting_form_at("mcp", &row_id, was, "finish", values);
            match finish(&revision) {
                Ok(Sent::Changed(Changed::Done(_))) => true,
                // A stale response says no action was taken. Only retry when the same flow is
                // still pending, never on a newly started sign-in for this server.
                Ok(Sent::Changed(Changed::Stale { page, .. })) => page.row(&row_id)
                    .filter(|row| row.flow.as_ref().is_some_and(|flow| {
                        flow.id == flow_id && flow.state == FlowState::Waiting
                    }))
                    .is_some_and(|row| matches!(finish(&row.revision), Ok(Sent::Changed(Changed::Done(_))))),
                _ => false,
            }
        });
    }
}

fn changed(client: &BoxClient, request: &Request) -> Result<Changed> {
    answered(request, &client.send(request)?)
}

fn answered(request: &Request, response: &crate::transport::Response) -> Result<Changed> {
    // (A 409 without the page is the route underneath refusing, a settings file that can't be
    // used: a refusal in its words, like any other.)
    if response.status == 409 {
        #[derive(Deserialize)]
        struct Stale {
            page: Page,
        }
        if let Ok(stale) = crate::client::read::<Stale>(request, response) {
            return Ok(Changed::Stale { message: Refusal::from_answer(response.status, &response.body).message, page: stale.page });
        }
    }
    crate::client::decode(request, response).map(Changed::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overview_line_arrives_and_clears_without_losing_the_computers_settings() {
        let read = |value: Value| -> Tab {
            kuvo_protocol::later::answer("GET", "kuvo/settings/tabs/overview/events?lines=1", 200, &value).unwrap()
        };
        let mut previous = None;
        let snapshot = read(json!({"id":"overview", "sections":[{"id":"computer","title":"Linux",
            "groups":[{"id":"computer","rows":[{"id":"storage","title":"Storage","kind":"status"}]}]}],"retryAfter":10000}));
        let update = |line: &str| read(json!({"id":"overview","sections":[],"retryAfter":10000,"firstLine":line}));
        assert!(update("early").assembled(&mut previous).is_none());
        snapshot.clone().assembled(&mut previous).unwrap();
        let shown = update("warning").assembled(&mut previous).unwrap();
        assert_eq!(shown.sections[0].line.as_deref(), Some("warning"));
        assert!(shown.sections[0].row("storage").is_some());
        assert_eq!(update("").assembled(&mut previous), Some(snapshot));
    }

    #[test]
    fn a_page_reads_every_kind_and_keeps_a_row_of_a_kind_it_doesnt_know() {
        let page: Page = serde_json::from_value(json!({
            "id": "permissions", "title": "Permissions",
            "groups": [{ "id": "approval", "title": "Approval", "rows": [
                { "id": "full-access", "title": "Full Access", "kind": "switch", "value": false, "can": { "why": "Turn it on in a conversation." }, "revision": "r1" },
                { "id": "other", "title": "Let your other computers start work here", "kind": "switch", "value": true, "can": true, "revision": "r2" },
                { "id": "mode", "title": "New sessions start in", "kind": "status", "value": "Auto", "revision": "r3" },
                { "id": "later", "title": "Something newer", "line": "From a newer box.", "kind": "hologram", "revision": "r4" },
                { "id": "broken", "kind": "switch" }
            ] }, { "id": "never", "rows": [
                { "id": "never", "title": "Never Offered", "kind": "list", "revision": "r5", "empty": "None yet.", "items": [
                    { "id": "never-1", "title": "bank.example", "kind": "actions", "revision": "r6", "actions": [{ "id": "offer-again", "title": "Offer Again" }] }
                ] }
            ] }],
            "notes": [{ "words": "Rules aren't on this page yet.", "tone": "quiet" }, { "words": "Later", "tone": "glowing" }]
        }))
        .unwrap();
        let ids: Vec<&str> = page.groups[0].rows.iter().map(|row| row.id.as_str()).collect();
        // (A row without a title can't be drawn: left out, the rest kept.)
        assert_eq!(ids, ["full-access", "other", "mode", "later"]);
        assert_eq!(page.row("full-access").unwrap().why_not(), Some("Turn it on in a conversation."));
        assert_eq!(page.row("other").unwrap().can, Some(Can::Yes));
        assert!(page.row("other").unwrap().is_on());
        assert_eq!(page.row("mode").unwrap().words(), Some("Auto"));
        assert_eq!(page.row("later").unwrap().kind, Kind::Unknown);
        assert_eq!(page.row("never-1").unwrap().actions[0].title, "Offer Again");
        assert_eq!(page.notes[1].tone, Tone::Quiet);
    }
}

#[cfg(test)]
mod row_metadata_tests {
    use super::*;
    #[test]
    fn reads_every_presentation_and_confirmation_field() {
        let row: Row = serde_json::from_value(json!({
            "id":"budget", "title":"Budget", "kind":"number", "value":2000000000,
            "unit":{"name":"GB","factor":1000000000,"decimals":2,"rounding":"nearest"}, "suggestions":[{"value":1000000000,"title":"1 GB"}],
            "folder":{"choose":"Choose…","clear":"Default","prompt":"Choose","message":"Choose a folder."},
            "lines":{"min":3,"max":8},"search":{"placeholder":"Find","empty":"Nothing for {query}"}
        })).unwrap();
        assert_eq!(row.unit.as_ref().unwrap().name,"GB");
        assert_eq!(row.suggestions[0].title,"1 GB");
        assert_eq!(row.folder.unwrap().prompt,"Choose");
        assert_eq!(row.lines.unwrap().min,3);
        assert_eq!(row.search.unwrap().empty,"Nothing for {query}");
    }

    #[test]
    fn formats_units_with_nearest_rounding_and_trimmed_trailing_zeroes() {
        let gb = Unit { name: "GB".into(), factor: 1_000_000_000.0, decimals: 2, rounding: Rounding::Nearest };
        assert_eq!(gb.number(1073741824.0), "1.07");
        assert_eq!(gb.display(500000000.0), "0.5 GB");
        assert_eq!(gb.display(250000000.0), "0.25 GB");
        assert_eq!(gb.number(-0.0), "0");
        let tenths = Unit { name: "GB".into(), factor: 1_000_000_000.0, decimals: 1, rounding: Rounding::Nearest };
        assert_eq!(tenths.display(1342177280.0), "1.3 GB");
    }
}

#[cfg(test)]
mod form_field_tests {
    use super::*;

    fn form() -> Form {
        serde_json::from_value(json!({ "title": "Edit", "submit": "Save", "fields": [
            { "id": "password", "title": "Password", "kind": "secret", "placeholder": "Unchanged", "shows": { "route": "/kuvo/things/1/shown", "field": "password" } },
            { "id": "note", "title": "Note", "kind": "secret", "multi": true },
            { "id": "env", "title": "Values", "kind": "pairs", "secret": true, "pairs": { "key": "NAME", "value": "value" } },
            { "id": "headers", "title": "Headers", "kind": "pairs", "pairs": { "key": "Header", "value": "value" } },
            { "id": "key", "title": "Key file", "kind": "file", "file": { "choose": "Choose…", "none": "No file" } },
            { "id": "name", "title": "Name", "kind": "text" },
            { "id": "later", "title": "Later", "kind": "hologram" },
            { "id": "who", "title": "Who can use it", "kind": "choice", "verified": true, "choices": [] }
        ] }))
        .unwrap()
    }

    #[test]
    fn a_kept_value_is_read_only_from_the_vaults_values_route() {
        assert!(is_values_route("kuvo/vault/items/v_abcdefghij/values"));
        for route in ["kuvo/config", "/kuvo/vault/items/v_abcdefghij/values", "kuvo/vault/items/v_abcdefghij/values?x=1", "kuvo/vault/items/v_ABCDEFGHIJ/values", "kuvo/vault/items/v_abc/values", "kuvo/vault/items/../values", "kuvo/vault/items/v_abcdefghij/same"] {
            assert!(!is_values_route(route), "{route}");
        }
    }

    #[test]
    fn a_form_reads_secrets_files_and_what_an_older_box_leaves_out() {
        let form = form();
        let kinds: Vec<FieldKind> = form.fields.iter().map(|field| field.kind).collect();
        assert_eq!(kinds, [FieldKind::Secret, FieldKind::Secret, FieldKind::Pairs, FieldKind::Pairs, FieldKind::File, FieldKind::Text, FieldKind::Unknown, FieldKind::Choice]);
        assert!(form.fields[7].verified && !form.fields[0].verified);
        assert_eq!(form.fields[0].shows, Some(Shows { route: "/kuvo/things/1/shown".into(), field: "password".into(), reason: None, local: false }));
        assert!(!form.fields[0].multi && form.fields[1].multi);
        assert!(form.fields[2].secret && !form.fields[3].secret);
        assert_eq!(form.fields[4].file, Some(FileWords { choose: "Choose…".into(), none: "No file".into(), replace: None, drop: None }));
        let name = &form.fields[5];
        assert!(!name.multi && !name.secret && !name.verified && name.shows.is_none() && name.file.is_none());
        let actions: Vec<Action> = serde_json::from_value(json!([{ "id": "grant", "title": "Let It Use…", "verified": true }, { "id": "remove", "title": "Remove" }])).unwrap();
        assert!(actions[0].verified && !actions[1].verified);
    }

    #[test]
    fn a_check_gets_dots_for_secrets_and_a_files_name_and_size_and_the_values_stay_as_typed() {
        let form = form();
        let values = json!({
            "password": "hunter2é",
            "note": "line one\nline two",
            "env": [{ "key": "TOKEN", "value": "abc123" }, { "key": "EMPTY", "value": "" }],
            "headers": [{ "key": "Accept", "value": "text/plain" }],
            "key": file_value("id_ed25519", b"secret bytes", 12),
            "name": "Mine",
            "later": { "kept": true }
        });
        let values = values.as_object().unwrap().clone();
        let checked = for_check(&form.fields, &values);
        assert_eq!(checked["password"], json!("••••••••"));
        assert_eq!(checked["note"], json!("•".repeat(17)));
        assert_eq!(checked["env"], json!([{ "key": "TOKEN", "value": "••••••" }, { "key": "EMPTY", "value": "" }]));
        assert_eq!(checked["headers"], values["headers"]);
        assert_eq!(checked["key"], json!({ "name": "id_ed25519", "size": 12 }));
        assert_eq!((checked["name"].clone(), checked["later"].clone()), (json!("Mine"), json!({ "kept": true })));
        // What's sent with the action itself is what was typed.
        assert_eq!(values["key"], json!({ "name": "id_ed25519", "data": "c2VjcmV0IGJ5dGVz" }));
        assert!(!serde_json::to_string(&checked).unwrap().contains("hunter2") && !serde_json::to_string(&checked).unwrap().contains("abc123"));
    }

    /// The Vault's page has each bot once. An item's form gets a field for each that may be added,
    /// among those that have one, and an add sheet the picks; an older computer's form stays as it is.
    #[test]
    fn a_pages_bots_are_put_into_its_forms() {
        let bot = |id: &str, title: &str| json!({ "id": id, "title": title, "place": "This Mac" });
        let mut far = bot("bot_b", "Bee");
        far["elsewhere"] = json!(true);
        far["place"] = json!("Mini");
        let page: Page = serde_json::from_value(json!({ "id": "vault", "title": "Vault", "bots": [bot("bot_a", "Ant"), far, bot("bot_c", "Cat")] })).unwrap();
        let field = |id: &str, value: &str| json!({ "id": id, "title": id, "kind": "choice", "value": value, "choices": [{ "id": "no", "title": "Remove" }] });
        let form = |rest: Value| {
            let mut form = json!({ "title": "Who", "submit": "Save", "fields": [field("bot-bot_c", "own"), field("bot-bot_gone", "ask"), field("everyone", "no")] });
            if !rest.is_null() { form["rest"] = rest; }
            serde_json::from_value::<Form>(form).unwrap()
        };
        let rest = |here: bool| json!({ "value": "no", "choices": [{ "id": "own", "title": "Without asking", "verified": true }], "can": { "why": "Update Kuvo." }, "here": here });
        let ids = |form: &Form| form.fields.iter().map(|field| field.id.clone()).collect::<Vec<_>>();
        let whole = page.whole(&form(rest(false)));
        assert_eq!(ids(&whole), ["bot-bot_a", "bot-bot_b", "bot-bot_c", "bot-bot_gone", "everyone"]);
        let added = &whole.fields[1];
        assert_eq!((added.title.as_str(), added.line.as_deref(), &added.value, added.choices[0].verified, added.why_not()), ("Bee", Some("Mini"), &Some(json!("no")), true, Some("Update Kuvo.")));
        assert_eq!(whole.fields[2].value, Some(json!("own")), "what one may do already stays");
        assert_eq!(ids(&page.whole(&form(rest(true)))), ["bot-bot_a", "bot-bot_c", "bot-bot_gone", "everyone"], "kept only here: none of another computer");
        assert_eq!(page.whole(&form(Value::Null)), form(Value::Null), "an older computer's");

        let add = |many: Value| serde_json::from_value::<Form>(json!({ "title": "Add", "submit": "Save", "fields": [{ "id": "who", "title": "Who", "kind": "choice", "many": many }] })).unwrap();
        let picks = |form: &Form| form.fields[0].many.as_ref().unwrap().choices.iter().map(|choice| choice.id.clone()).collect::<Vec<_>>();
        assert_eq!(picks(&page.whole(&add(json!({ "id": "bots", "on": "some", "value": ["bot_c"], "choices": [], "all": true })))), ["bot_c", "bot_a", "bot_b"], "the one who asked first");
        assert_eq!(picks(&page.whole(&add(json!({ "id": "bots", "on": "some", "value": [], "choices": [{ "id": "bot_x", "title": "Old" }] })))), ["bot_x"]);
    }

    #[test]
    fn a_files_size_is_counted_from_its_data_and_one_too_big_goes_without_it() {
        for size in 0..7usize {
            let bytes = vec![7u8; size];
            let value = file_value("f", &bytes, size as u64);
            let checked = for_check(&form().fields, json!({ "key": value }).as_object().unwrap());
            assert_eq!(checked["key"]["size"], json!(size), "{size} bytes");
        }
        let big = file_value("big.bin", &vec![0u8; MOST_FILE_BYTES + 1], 5_000_000);
        assert_eq!(big, json!({ "name": "big.bin", "size": 5_000_000 }));
        // As the form opened (a file kept before, named): its name, as it was.
        let kept = for_check(&form().fields, json!({ "key": { "name": "old.pem" } }).as_object().unwrap());
        assert_eq!(kept["key"], json!({ "name": "old.pem" }));
        let none = for_check(&form().fields, json!({ "key": null }).as_object().unwrap());
        assert_eq!(none["key"], Value::Null);
    }
}
