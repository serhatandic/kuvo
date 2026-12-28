//! The Marketplace (`kuvo/marketplace`, PROTOCOL.md "Marketplace"): apps, ready-made agents and
//! skills, free, for the whole setup. The box serves the catalog, its categories and counts, each
//! item's state and the words of every action; a client draws what it says and sends what you do.

pub mod about;
pub mod look;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Result;
use crate::line::{Said, Watch};
use crate::areas::{Look, lenient};
use crate::bots::Made;
use crate::models::Offered;
use crate::typed::ModelRef;
use crate::paths::segment;
use crate::transport::Request;
use crate::BoxClient;

const ROOT: &str = "kuvo/marketplace";

/// The box lists catalog integrations, links and every computer's local commands as one
/// Integrations list (`added`, `kind`, `computer`), filters it by `added`, and adds from one field.
pub const INTEGRATIONS: &str = "marketplace.integrations";

/// The box keeps each computer's sign-in and says it per computer (`signIns`, `signedIn`,
/// `checklistActions`), with the actions under `apps/:id/`; a newer one says what's missing on each
/// row too (`signedIn.dots`, `signedIn.action`, `pick`, #5571).
pub const REMOTE_SIGN_IN: &str = "marketplace.remote-sign-in";

/// Sign in on all computers in turn (`apps/:id/sign-in-all`).
pub const SIGN_IN_ALL: &str = "marketplace.sign-in-all";

/// An integration is turned off and on for one computer (`apps/:id/turn-off`, `turn-on`), and an
/// open page follows every such change made here (`turned/events`).
pub const TURN_OFF: &str = "marketplace.turn-off";

/// A skill is written and changed in a chat, on the card agents propose on (`skill-chat`).
pub const SKILL_CHAT: &str = "marketplace.skills.chat";

/// Skills can be imported from the other coding agents installed on this computer
/// (`skill-import`).
pub const SKILL_IMPORT: &str = "marketplace.skills.import";

/// The skills found in the installed agents' own folders on this computer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SkillImport {
    #[serde(default)]
    pub agents: Vec<ImportAgent>,
}

impl SkillImport {
    pub fn has_skills(&self) -> bool {
        self.agents.iter().any(|agent| !agent.skills.is_empty() || !agent.blocked.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportAgent {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub skills: Vec<ImportSkill>,
    #[serde(default)]
    pub blocked: Vec<ImportBlocked>,
}

/// Why a skill found in another agent's folder can't be imported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportState {
    Linked,
    TooLarge,
    ContainsLink,
    Unreadable,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportBlocked {
    pub reason: Option<String>,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub state: ImportState,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportSkill {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub clash: bool,
    #[serde(default)]
    pub alternative: Option<String>,
    /// Its name as the lists show it, and the other name's.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, rename = "alternativeTitle")]
    pub alternative_title: Option<String>,
}

impl ImportSkill {
    pub fn shown(&self) -> &str { self.title.as_deref().unwrap_or(&self.name) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportPick {
    pub agent: String,
    pub skill: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportResult {
    #[serde(default)]
    pub copied: Vec<ImportCopied>,
    #[serde(default)]
    pub skipped: Vec<ImportSkipped>,
    #[serde(default)]
    pub failed: Vec<ImportFailed>,
    #[serde(default, rename = "notTried")]
    pub not_tried: Vec<ImportSkipped>,
    #[serde(default)]
    pub problems: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportCopied {
    pub agent: String,
    pub source: String,
    pub name: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportSkipped {
    pub agent: String,
    pub source: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ImportFailed {
    pub agent: String,
    pub source: String,
    pub name: String,
    pub reason: String,
    #[serde(default)]
    pub title: Option<String>,
}

/// What the Marketplace shows now: its computers and its three areas (Apps, Agents, Skills).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Market {
    pub title: String,
    #[serde(default)]
    pub computers: Vec<MarketComputer>,
    #[serde(default, rename = "searchPlaceholder")]
    pub search_placeholder: String,
    #[serde(default)]
    pub areas: Vec<MarketArea>,
    /// The box is still completing the page (starting, or asking the main computer): read it
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// again after this many milliseconds. Older boxes don't say.
    #[serde(default, rename = "readAgainIn")]
    pub read_again_in: Option<u64>,
    /// Whether the list is confirmed with the main computer: `confirmed`, `checking`, or
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// `unanswered` (the main didn't answer: the page offers Try Again). Older boxes don't say,
    /// and their list is as confirmed.
    #[serde(default, rename = "listState")]
    pub list_state: Option<String>,
    /// The page's rows, as the box says them (`marketplace.look`). Older boxes say only `areas`.
    #[serde(default)]
    pub page: Option<look::Page>,
}

impl Market {
    /// The main computer didn't answer: the list may be missing what was added elsewhere.
    pub fn unanswered(&self) -> bool {
        self.list_state.as_deref() == Some("unanswered")
    }

    /// None while the box can't say yet what it lists: it's still loading.
    pub fn area(&self, id: &str) -> Option<&MarketArea> {
        self.areas.iter().find(|area| area.id == id)
    }

    /// Why the bot catalog couldn't be read, where no bots are known: there may be some, so it
    /// isn't an empty catalog.
    pub fn bots_problem(&self) -> Option<&str> {
        self.area("agents")?.here.as_ref()?.problem.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MarketComputer {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub here: bool,
    #[serde(default)]
    pub available: bool,
    /// Whether a local integration can be added there.
    pub integrations: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Category {
    pub title: String,
    pub count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct MarketArea {
    pub id: String,
    pub title: String,
    /// The quiet line under its title.
    #[serde(default)]
    pub line: String,
    pub count: usize,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub items: Vec<MarketItem>,
    #[serde(default)]
    pub actions: Vec<MarketAction>,
    #[serde(default)]
    pub filters: Vec<MarketAction>,
    #[serde(default)]
    pub empty: String,
    /// The filtered list in words, where the box has confirmed it.
    #[serde(default, rename = "filteredLine")]
    pub filtered_line: Option<String>,
    /// Skills: this computer's own (each skill's switch, Recently Deleted, Other Places). Bots: only
    /// its problem ([`Market::bots_problem`]).
    #[serde(default)]
    pub here: Option<SkillsHere>,
}

impl MarketArea {
    pub fn action(&self, id: &str) -> Option<&MarketAction> {
        self.actions.iter().find(|action| action.id == id)
    }

    /// Integrations' Add Integration as the box advertises it: `custom`, one field (`input`) for a
    /// link or a command.
    pub fn add_integration(&self) -> Option<&MarketAction> {
        self.action("custom").filter(|action| action.form.as_ref().is_some_and(|form| matches!(form.fields.as_slice(), [field] if field.id == "input")))
    }
}

/// Words with a tone (`good`, `warning`), shown as they are.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Status {
    pub words: String,
    #[serde(default)]
    pub tone: String,
}

impl Status {
    pub fn good(&self) -> bool {
        self.tone == "good"
    }
}

/// One computer's sign-in to an integration, as the box says it: its state (`signed-in`,
/// `not-signed-in`, `signing-in`, `refused`, `away`, `cant-keep`, `waiting-for-integration`,
/// `waiting-for-key`, `vault-locked`), its words, a quiet line beside them and what can be done there.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SignInRow {
    pub computer: String,
    pub name: String,
    #[serde(default)]
    pub here: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub words: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub actions: Vec<MarketAction>,
    /// Removed from this computer only: it isn't asked to sign in.
    #[serde(default, rename = "removedHere")]
    pub removed_here: bool,
    /// Its checkbox on the sheet, where something's missing (#5571): ticked to start with, and
    /// whether it can be changed.
    #[serde(default)]
    pub pick: Option<Tick>,
    /// The sheet was opened for this computer's sign-in (its row in the Vault, #5638).
    #[serde(default)]
    pub focus: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Tick {
    #[serde(default)]
    pub ticked: bool,
    #[serde(default)]
    pub enabled: bool,
}

impl SignInRow {
    pub fn action(&self, id: &str) -> Option<&MarketAction> {
        self.actions.iter().find(|action| action.id == id)
    }
}

/// How many computers are signed in (`words`: "Signed in on 2 of 5 computers"), and where some
/// aren't, what the row shows of it (#5571): a dot per computer (up to five; past that `short`,
/// "1 of 8 computers") and the button that names what's missing ("Sign In on hetzner").
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SignedIn {
    pub count: usize,
    pub of: usize,
    #[serde(default)]
    pub words: String,
    #[serde(default)]
    pub dots: Vec<Dot>,
    #[serde(default)]
    pub short: Option<String>,
    #[serde(default)]
    pub action: Option<MarketAction>,
}

/// One computer's dot on an integration's row: `signed-in`, `not-yet`, `refused`, `away` or
/// `problem`, with its name and state in words for hover and for VoiceOver ("hetzner · Refused").
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Dot {
    pub computer: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub label: String,
}

/// The sheet's words for picking computers (#5571): its line, the primary button for several or
/// one ticked (`{count}`, `{name}` filled in), and the computers that wait to be back.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Pick {
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub go: Option<String>,
    #[serde(default, rename = "goOne")]
    pub go_one: Option<String>,
    #[serde(default)]
    pub later: Option<String>,
    /// A token integration's one field (pasted once, saved on each computer ticked), and what the
    /// computers being saved on say meanwhile.
    #[serde(default)]
    pub field: Option<FormField>,
    #[serde(default)]
    pub saving: Option<String>,
    /// The sheet's words as a token goes: checked with the service, then saved on the computers
    /// ticked (`{count}`; `{name}` for one).
    #[serde(default)]
    pub checking: Option<String>,
    #[serde(default, rename = "savingMany")]
    pub saving_many: Option<String>,
    #[serde(default, rename = "savingOne")]
    pub saving_one: Option<String>,
}

/// One computer's outcome of a token saved on the computers ticked (`save-token`): `signed-in`,
/// or `failed` with that computer's reason and what can be done.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SavedToken {
    pub computer: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub words: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub actions: Vec<MarketAction>,
    /// In place of Try Again once the token is no longer in the sheet's field.
    #[serde(default, rename = "pasteAgain")]
    pub paste_again: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SavedTokens {
    #[serde(default)]
    pub computers: Vec<SavedToken>,
}

impl Pick {
    /// What the sheet says while the token is saved on these computers.
    pub fn saving_on(&self, ticked: &[&str]) -> Option<String> {
        match ticked {
            [one] => self.saving_one.clone().or_else(|| self.saving_many.clone()).map(|words| words.replace("{name}", one).replace("{count}", "1")),
            many => self.saving_many.clone().map(|words| words.replace("{count}", &many.len().to_string())),
        }
    }

    /// The primary button's words for these computers ticked (none: there's no button).
    pub fn button(&self, ticked: &[&str]) -> Option<String> {
        match ticked {
            [] => self.go.clone().map(|go| go.replace("{count}", "0")),
            [one] => self.go_one.clone().or_else(|| self.go.clone()).map(|go| go.replace("{name}", one).replace("{count}", "1")),
            many => self.go.clone().map(|go| go.replace("{count}", &many.len().to_string())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Routine {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub every: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub enabled: bool,
}

/// One app, agent or skill as a list shows it: what's common, and each kind's own.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct MarketItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub installed: bool,
    /// An app's logo, a route answering PNG.
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub actions: Vec<MarketAction>,
    /// An agent's words under its name (what it needs, its bots added).
    #[serde(default)]
    pub detail: Option<String>,
    /// An agent's own look, where the catalog gives it one (an older box's list doesn't say).
    #[serde(default, deserialize_with = "lenient")]
    pub look: Option<Look>,
    #[serde(default)]
    pub version: Option<String>,
    /// Names an integration's or a bot's entry in Kuvo's list as it's shown here, sent back to add
    /// it. (A box from before that says none.)
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub routines: Vec<Routine>,
    /// A skill on this computer: whether it's on, and why it can't be switched where it can't.
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default, rename = "switchWhy")]
    pub switch_why: Option<String>,
    /// A skill found in another folder: where (a path, or "Built in").
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub source: Option<Value>,
    /// An integration: `web` (a link, for every computer) or `local` (a command on one computer).
    #[serde(default)]
    pub kind: Option<String>,
    /// An integration added to the setup (connected, or one of your own).
    #[serde(default)]
    pub added: bool,
    /// A local integration's computer (its key, and its name to show).
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default, rename = "computerName")]
    pub computer_name: Option<String>,
    /// A link of your own: where it is (its web address's origin only).
    #[serde(default)]
    pub address: Option<String>,
    /// A link of your own: its host, as the server named itself or its address says.
    #[serde(default)]
    pub host: Option<String>,
    /// Each computer's own sign-in, in the box's words (an integration that asks for one; a box
    /// from before says none).
    #[serde(default, rename = "signIns")]
    pub sign_ins: Vec<SignInRow>,
    /// How many computers are signed in, in the box's words.
    #[serde(default, rename = "signedIn")]
    pub signed_in: Option<SignedIn>,
    /// What can be done to the integration as a whole: Sign In on All, Rename, Remove…
    #[serde(default, rename = "checklistActions")]
    pub checklist_actions: Vec<MarketAction>,
    /// The sheet's words for picking computers, where something's missing (#5571).
    #[serde(default)]
    pub pick: Option<Pick>,
    /// Where it's turned off.
    #[serde(default)]
    pub off: Option<Off>,
}

/// Where an integration is off, in the box's words ("Off on hetzner"), and whether that's every
/// computer it could be on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Off {
    pub words: String,
    #[serde(default)]
    pub everywhere: bool,
}

/// An integration turned off or on: its page and its row as they are then (a box that can't say
/// leaves them out: read again).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Turned {
    #[serde(default)]
    pub app: Option<AppDetails>,
    #[serde(default)]
    pub row: Option<look::Row>,
}

/// A page hears what's turned off or on for as long as this is kept.
pub struct FollowsTurned(#[allow(dead_code)] Watch);

/// What an open page is told as something is turned off or on: how often that was, by the box (`n`),
/// and right after it, which (`id`) and how it is then. Only `n` as it's opened: a page that knew
/// another missed something and reads again, unless the box started since and nothing was (0).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Told {
    pub n: u64,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub app: Option<AppDetails>,
    #[serde(default)]
    pub row: Option<look::Row>,
}

impl MarketItem {
    /// The checklist action `id`, as the box offers it now.
    pub fn checklist_action(&self, id: &str) -> Option<&MarketAction> {
        self.checklist_actions.iter().find(|action| action.id == id)
    }

    pub fn is_local(&self) -> bool {
        self.kind.as_deref() == Some("local")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct MarketAction {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub form: Option<MarketForm>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// `destructive` for what removes something.
    #[serde(default)]
    pub style: Option<String>,
    /// Asked first, in these words.
    #[serde(default)]
    pub confirm: Option<Confirm>,
    /// A filter's count (Added).
    #[serde(default)]
    pub count: Option<usize>,
    /// Where a removal can go (this computer only, all computers), and which is offered first.
    #[serde(default)]
    pub scopes: Vec<Choice>,
    #[serde(default, rename = "defaultScope")]
    pub default_scope: Option<String>,
    /// The computer it's for, where that has to be said.
    #[serde(default)]
    pub on: Option<String>,
    /// Why it can't be done now.
    #[serde(default)]
    pub why: Option<String>,
}

impl MarketAction {
    pub fn destructive(&self) -> bool {
        self.style.as_deref() == Some("destructive")
    }
}

/// A confirm in the box's words: its question, what it comes to, and the button that goes ahead.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub button: String,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct MarketForm {
    pub title: String,
    pub submit: String,
    #[serde(default)]
    pub fields: Vec<FormField>,
    /// Where to get what's asked (a token's page).
    #[serde(default)]
    pub help: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct FormField {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub placeholder: Option<String>,
    /// `lines` (several lines), `password`; none: one line of text.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub mono: bool,
    /// What's there now.
    #[serde(default)]
    pub value: Option<String>,
    /// The words under it.
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub id: String,
    pub title: String,
}

/// This computer's skills, as Settings › Skills had them.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SkillsHere {
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub computer: String,
    #[serde(default, rename = "switchTitle")]
    pub switch_title: String,
    #[serde(default)]
    pub deleted: Option<Deleted>,
    #[serde(default)]
    pub places: Option<Places>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Deleted {
    pub title: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub items: Vec<MarketItem>,
    pub action: MarketAction,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Places {
    pub title: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub items: Vec<Place>,
    pub add: MarketAction,
    pub remove: MarketAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Place {
    pub id: String,
    pub title: String,
}

/// Your own integration as typed: a link or a command, its name, where a command runs, and the
/// advanced settings (headers for a link, variables for a command, Code Mode).
#[derive(Default)]
pub struct AddIntegration {
    pub key: Option<Value>,
    pub input: String,
    pub title: String,
    pub computer: Option<String>,
    pub headers: std::collections::BTreeMap<String, String>,
    pub environment: std::collections::BTreeMap<String, String>,
    pub codemode: bool,
    /// Sign in on every computer from the sheet, not on this one as it's added.
    pub sign_in_all: bool,
}

fn wipe_pasted_key(key: &mut Value) {
    if let Some(Value::String(value)) = key.get_mut("value") {
        zeroize::Zeroize::zeroize(value);
    }
}

impl Drop for AddIntegration {
    fn drop(&mut self) {
        if let Some(key) = &mut self.key {
            wipe_pasted_key(key);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct KeySuggestion {
    pub id: String,
    pub name: String,
    pub changed: u64,
    pub shared: bool,
    pub computer: Option<String>,
}

/// What the box made of a link or a command: its kind (`web`, `local`), the name it suggests, where
/// it runs; once added, its id and a sign-in to open where it asks for one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct IntegrationAdded {
    #[serde(default, rename = "needsKey")]
    pub needs_key: bool,
    #[serde(default, rename = "keySupported")]
    pub key_supported: bool,
    pub host: Option<String>,
    #[serde(rename = "suggestedKey")]
    pub suggested_key: Option<KeySuggestion>,
    #[serde(rename = "savedKey")]
    pub saved_key: Option<KeySuggestion>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default, rename = "computerName")]
    pub computer_name: Option<String>,
    #[serde(default, rename = "signIn")]
    pub sign_in: Option<SignIn>,
    #[serde(default, rename = "signInError")]
    pub sign_in_error: Option<String>,
    /// The integration was saved, but turning it on for this computer failed.
    #[serde(default, rename = "enableError")]
    pub enable_error: Option<String>,
    /// Checked: the name is taken there already (a newer box says so beside its kind; an older
    /// one refused the check instead).
    #[serde(default, rename = "nameTaken")]
    pub name_taken: bool,
}

/// An app's details: its card, and what connecting asks.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AppDetails {
    #[serde(flatten)]
    pub item: MarketItem,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub auth: Option<String>,
    #[serde(default)]
    pub form: Option<MarketForm>,
    /// Not in a list the main computer has confirmed yet: read it again after this many
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// milliseconds. Older boxes don't say.
    #[serde(default, rename = "readAgainIn")]
    pub read_again_in: Option<u64>,
    /// What its page says over its actions.
    #[serde(default)]
    pub about: Option<about::About>,
}

/// What Connect answered: connected (or still to sign in), or a sign-in to open in the browser.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Connected {
    SignIn(SignIn),
    Done {
        #[serde(default)]
        connection: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SignIn {
    pub attempt: String,
    pub opens: String,
    pub title: String,
    #[serde(rename = "callbackLabel")]
    pub callback_label: String,
    pub submit: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SignInState {
    pub state: String,
}

/// Signing in on every computer in turn: where it is, and the one computer being asked now.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SignInAll {
    #[serde(default)]
    pub attempt: String,
    /// `running`, `finished` or `cancelled`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub computers: Vec<FleetRow>,
    #[serde(default)]
    pub current: Option<Current>,
    /// A computer where cancelling couldn't be confirmed.
    #[serde(default, rename = "cancelPending")]
    pub cancel_pending: Option<String>,
    /// The walk in words (#5571): "Signing in for mini · 1 of 3", "Next: lokum", and once it's
    /// finished, "All signed in" or what's left.
    #[serde(default)]
    pub step: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub done: Option<String>,
    /// `good` once every computer picked is signed in, else `warning`.
    #[serde(default, rename = "doneTone")]
    pub done_tone: Option<String>,
}

impl SignInAll {
    pub fn running(&self) -> bool {
        self.state == "running"
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct FleetRow {
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub skipped: bool,
    /// Not picked for this walk.
    #[serde(default, rename = "leftOut")]
    pub left_out: bool,
}

/// The computer being asked now. Its sign-in page opens here; what's pasted or cancelled goes to
/// `callback_computer`. A token integration has no page: its token is typed on that computer.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Current {
    pub computer: String,
    #[serde(default, rename = "callbackComputer")]
    pub callback_computer: Option<String>,
    #[serde(default, rename = "signIn")]
    pub sign_in: Option<SignIn>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AgentBot {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub computer: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AgentLabels {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub apps: Option<String>,
    #[serde(default)]
    pub routines: Option<String>,
    #[serde(default)]
    pub skills: Option<String>,
    #[serde(default)]
    pub off: Option<String>,
}

/// An agent's details: its card, the bots made from it, the computers it can run on and the Add
/// sheet's words.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AgentDetails {
    #[serde(flatten)]
    pub item: MarketItem,
    #[serde(default)]
    pub bots: Vec<AgentBot>,
    #[serde(default)]
    pub computers: Vec<MarketComputer>,
    #[serde(default)]
    pub labels: AgentLabels,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MissingApp {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub connect: bool,
    #[serde(default)]
    pub words: String,
}

/// What Add offers on a computer: its models and accounts, the apps still to connect there and
/// the agent's routines (each off).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AgentOptions {
    #[serde(flatten)]
    pub offered: Offered,
    #[serde(default)]
    pub missing: Vec<MissingApp>,
    #[serde(default)]
    pub routines: Vec<Routine>,
    #[serde(default)]
    pub blocked: Option<String>,
}

/// An agent added: on a computer, with a model, its routines turned on, under a name.
#[derive(Clone, Debug, PartialEq)]
pub struct AddAgent {
    pub computer: String,
    pub model: ModelRef,
    pub version: String,
    /// The list's entry as its details showed it.
    pub digest: Option<String>,
    pub name: String,
    pub routines: Vec<String>,
    /// The same for a retry, so the bot is made once.
    pub request: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SkillFile {
    pub path: String,
    pub data: String,
    #[serde(default)]
    pub sha256: String,
}

impl SkillFile {
    /// Its text, where it is text.
    pub fn text(&self) -> Option<String> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&self.data).ok()?;
        String::from_utf8(bytes).ok()
    }
}

/// A skill's preview: what's in it, exactly as it will be installed.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SkillPreview {
    pub preview: String,
    pub skill: PreviewSkill,
    #[serde(default)]
    pub files: Vec<SkillFile>,
    pub action: MarketAction,
    /// It's the version that's installed: nothing newer is out.
    #[serde(default)]
    pub current: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct PreviewSkill {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub source: Option<SkillSource>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SkillSource {
    pub repository: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub commit: String,
}

/// A skill's details: its card, its files, what's installed and what's available.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SkillDetails {
    #[serde(flatten)]
    pub item: MarketItem,
    #[serde(default)]
    pub files: Vec<SkillFile>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub available: Option<Available>,
    #[serde(default)]
    pub description: Option<String>,
    /// A local skill's whole text (`kuvo/skills/<id>`).
    #[serde(default)]
    pub text: Option<String>,
    /// What its page says over its files.
    #[serde(default)]
    pub about: Option<about::About>,
    /// It can be changed in a chat (a box with `SKILL_CHAT`).
    #[serde(default)]
    pub changes: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Available {
    pub version: String,
    pub revision: String,
    #[serde(default)]
    pub files: Vec<SkillFile>,
    #[serde(default)]
    pub changes: Vec<SkillChange>,
    /// A GitHub skill update's staged preview, to install those exact bytes.
    #[serde(default)]
    pub preview: Option<String>,
    /// Whose it is and which version, then what changes, in words.
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub words: Option<String>,
}

/// One file an update adds, changes or removes, with its unified diff where it's text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SkillChange {
    pub path: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub patch: String,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
}

/// The chat a skill is written or changed in (`kuvo/marketplace/skill-chat`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SkillChat {
    /// The request begun, for its message box.
    pub draft: String,
    /// Where the skill waits on its card. None: a new one's, which the app opens.
    #[serde(default)]
    pub session: Option<String>,
    /// What that chat is called.
    #[serde(default)]
    pub chat: Option<String>,
}

/// A step of signing in on every computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInStep<'a> {
    Start,
    /// Start with only these computers (the ones ticked); the others are passed by.
    StartOn(&'a [String]),
    Next { attempt: &'a str, computer: Option<&'a str> },
    Skip { attempt: &'a str, computer: &'a str },
    Cancel { attempt: &'a str },
}

/// What the Marketplace is asked for: search words, a category, and only what's
/// added (Integrations).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarketQuery {
    pub words: String,
    pub category: Option<String>,
    pub added: bool,
    /// Only what's still to sign in on some computer (Not Signed In).
    pub missing: bool,
}

impl MarketQuery {
    fn route(&self) -> String {
        let mut parts = Vec::new();
        let words = self.words.trim();
        if !words.is_empty() {
            parts.push(format!("q={}", segment(words)));
        }
        if let Some(category) = &self.category {
            parts.push(format!("category={}", segment(category)));
        }
        if self.added {
            parts.push("added=true".to_owned());
        }
        if self.missing {
            parts.push("missing=true".to_owned());
        }
        if parts.is_empty() { ROOT.to_owned() } else { format!("{ROOT}?{}", parts.join("&")) }
    }
}

impl BoxClient {
    /// The Marketplace as it is now, narrowed as asked (the box decides what matches).
    pub fn marketplace(&self, query: &MarketQuery) -> Result<Market> {
        self.get(&query.route())
    }

    /// Has the box check the catalog now. That the check failed is an answer too: the page read
    /// after it says so.
    pub fn refresh_marketplace(&self) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/refresh"), json!({})))
    }

    /// Your own integration from one field, a link or a command (`check`: what the box makes of it,
    /// nothing added).
    pub fn add_integration(&self, add: &AddIntegration, check: bool) -> Result<IntegrationAdded> {
        let mut body = json!({ "input": add.input, "check": check });
        if !add.title.trim().is_empty() {
            body["title"] = json!(add.title.trim());
        }
        if let Some(computer) = &add.computer {
            body["computer"] = json!(computer);
        }
        if !add.headers.is_empty() {
            body["headers"] = json!(add.headers);
        }
        if !add.environment.is_empty() {
            body["environment"] = json!(add.environment);
        }
        if add.codemode {
            body["codemode"] = json!(true);
        }
        if add.sign_in_all {
            body["signInAll"] = json!(true);
        }
        if !check && let Some(key) = &add.key {
            body["apiKey"] = key.clone();
        }
        let mut request = Request::post(format!("{ROOT}/apps/custom"), body);
        let result = self.send(&request);
        if let Some(key) = request.body.as_mut().and_then(|body| body.get_mut("apiKey")) {
            wipe_pasted_key(key);
        }
        let response = result?;
        if response.status == 409 && let Ok(answer) = crate::client::read::<IntegrationAdded>(&request, &response)
            && (answer.needs_key || answer.saved_key.is_some()) {
            return Ok(answer);
        }
        crate::client::decode(&request, &response)
    }

    /// An app's logo (PNG).
    pub fn marketplace_logo(&self, route: &str) -> Result<Vec<u8>> {
        let response = self.send(&Request::get(route))?;
        if response.is_success() {
            Ok(response.body)
        } else {
            Err(crate::Error::Refused(crate::Refusal::from_answer(response.status, &response.body)))
        }
    }

    pub fn marketplace_app(&self, id: &str) -> Result<AppDetails> {
        self.marketplace_app_on(id, None)
    }

    /// An app's details; with `computer`, as its sheet opens for that computer's sign-in (its row
    /// in the Vault): that row has `focus`, and nothing is picked.
    pub fn marketplace_app_on(&self, id: &str, computer: Option<&str>) -> Result<AppDetails> {
        match computer {
            Some(computer) => self.get(&format!("{ROOT}/apps/{}?computer={}", segment(id), segment(computer))),
            None => self.get(&format!("{ROOT}/apps/{}", segment(id))),
        }
    }

    /// Adds one of Kuvo's list as it was shown (`digest`, on its card): changed since, it isn't added.
    pub fn add_marketplace_app(&self, id: &str, digest: Option<&str>) -> Result<Value> {
        let body = digest.map_or_else(|| json!({}), |digest| json!({ "digest": digest }));
        self.value(&Request::post(format!("{ROOT}/apps/{}/add", segment(id)), body))
    }

    pub fn connect_marketplace_app(&self, id: &str, token: Option<&str>) -> Result<Connected> {
        let body = token.map_or_else(|| json!({}), |token| json!({ "token": token }));
        self.value(&Request::post(format!("{ROOT}/apps/{}/connect", segment(id)), body))
    }

    pub fn marketplace_sign_in(&self, id: &str, attempt: &str) -> Result<SignInState> {
        self.get(&format!("{ROOT}/apps/{}/status?attempt={}", segment(id), segment(attempt)))
    }

    /// Finishes a sign-in from another computer's browser with the address it ended on.
    pub fn finish_marketplace_sign_in(&self, id: &str, attempt: &str, address: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/apps/{}/finish", segment(id)), json!({ "attempt": attempt, "address": address })))
    }

    pub fn cancel_marketplace_sign_in(&self, id: &str, attempt: &str) -> Result<()> {
        self.done(&Request::post(format!("{ROOT}/apps/{}/cancel", segment(id)), json!({ "attempt": attempt })))
    }

    pub fn disconnect_marketplace_app(&self, id: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/apps/{}/disconnect", segment(id)), json!({})))
    }

    /// One computer's sign-in action (`sign-in`, `sign-in-again`, `try-again`, `sign-out`), with
    /// the token a token integration's form asked for. A page to open, or done.
    pub fn app_sign_in_on(&self, id: &str, action: &str, computer: &str, token: Option<&str>) -> Result<Connected> {
        let mut body = json!({ "computer": computer });
        if let Some(token) = token {
            body["token"] = json!(token);
        }
        self.value(&Request::post(format!("{ROOT}/apps/{}/{}", segment(id), segment(action)), body))
    }

    /// What's turned off or on by this box or on it, as it happens: `hears` each time, in order.
    pub fn follow_turned(&self, hears: impl Fn(Told) + Send + Sync + 'static) -> FollowsTurned {
        FollowsTurned(self.line().watch("kuvo/marketplace/turned/events".into(), move |said| {
            if let Said::Data(said) = said
                && let Ok(told) = Told::deserialize(said)
            {
                hears(told);
            }
        }))
    }

    /// Turns an integration off or on for one computer (none: the one that answers). Its sign-in
    /// there stays.
    pub fn turn_marketplace_app(&self, id: &str, on: bool, computer: Option<&str>) -> Result<Turned> {
        let body = computer.map_or_else(|| json!({}), |computer| json!({ "computer": computer }));
        self.value(&if on { Request::post(format!("{ROOT}/apps/{}/turn-on", segment(id)), body) } else { Request::post(format!("{ROOT}/apps/{}/turn-off", segment(id)), body) })
    }

    /// A token pasted once, saved on each of `computers` (#5571); each computer's outcome.
    /// Checks a token with the service before it's saved anywhere (`save-token` with `check`).
    pub fn check_token(&self, id: &str, token: &str, computers: &[String]) -> Result<()> {
        self.value::<Value>(&Request::post(format!("{ROOT}/apps/{}/save-token", segment(id)), json!({ "token": token, "computers": computers, "check": true }))).map(|_| ())
    }

    pub fn save_token(&self, id: &str, token: &str, computers: &[String]) -> Result<SavedTokens> {
        self.value(&Request::post(format!("{ROOT}/apps/{}/save-token", segment(id)), json!({ "token": token, "computers": computers })))
    }

    /// Signs in on every computer in turn (`start`), or goes on (`next`, `skip`, `cancel`).
    pub fn sign_in_all(&self, id: &str, step: SignInStep<'_>) -> Result<SignInAll> {
        let body = match step {
            SignInStep::Start => json!({ "action": "start" }),
            SignInStep::StartOn(computers) => json!({ "action": "start", "computers": computers }),
            SignInStep::Next { attempt, computer: Some(computer) } => json!({ "action": "next", "attempt": attempt, "computer": computer }),
            SignInStep::Next { attempt, computer: None } => json!({ "action": "next", "attempt": attempt }),
            SignInStep::Skip { attempt, computer } => json!({ "action": "skip", "attempt": attempt, "computer": computer }),
            SignInStep::Cancel { attempt } => json!({ "action": "cancel", "attempt": attempt }),
        };
        self.value(&Request::post(format!("{ROOT}/apps/{}/sign-in-all", segment(id)), body))
    }

    /// A shared name of your own integration (not what identifies it, nor its sign-ins).
    pub fn rename_marketplace_app(&self, id: &str, name: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/apps/{}/rename", segment(id)), json!({ "name": name })))
    }

    /// Removes it from this computer only (`here`) or from every computer (`all`).
    pub fn remove_marketplace_app_from(&self, id: &str, scope: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/apps/{}/remove", segment(id)), json!({ "scope": scope })))
    }

    pub fn remove_marketplace_app(&self, id: &str) -> Result<Value> {
        self.value(&Request::delete(format!("{ROOT}/apps/{}", segment(id))))
    }

    pub fn marketplace_agent(&self, id: &str) -> Result<AgentDetails> {
        self.get(&format!("{ROOT}/agents/{}", segment(id)))
    }

    pub fn agent_options(&self, id: &str, computer: &str) -> Result<AgentOptions> {
        self.get(&format!("{ROOT}/agents/{}/options?computer={}", segment(id), segment(computer)))
    }

    pub fn add_marketplace_agent(&self, id: &str, add: &AddAgent) -> Result<Made> {
        let model = json!({ "providerID": add.model.provider_id, "id": add.model.id });
        let mut body = json!({ "computer": add.computer, "model": model, "version": add.version, "request": add.request, "name": add.name, "routines": add.routines });
        if let Some(digest) = &add.digest {
            body["digest"] = json!(digest);
        }
        self.value(&Request::post(format!("{ROOT}/agents/{}/add", segment(id)), body))
    }

    /// The skills found in the installed coding agents' own folders on this computer. Nothing is
    /// read until this is asked.
    pub fn skill_import(&self) -> Result<SkillImport> {
        self.get(&format!("{ROOT}/skill-import"))
    }

    /// Copies the picked skills into Kuvo's skills on this computer.
    pub fn import_skills(&self, picks: &[ImportPick]) -> Result<ImportResult> {
        self.value(&Request::post(format!("{ROOT}/skill-import"), json!({ "picks": picks })))
    }

    /// A skill's preview from what was typed or pasted: a GitHub link, or a folder (the box tells
    /// which).
    pub fn preview_skill(&self, from: &str) -> Result<SkillPreview> {
        self.value(&Request::post(format!("{ROOT}/skills/preview"), json!({ "from": from })))
    }

    /// An installed GitHub skill's newest version, previewed.
    pub fn preview_skill_update(&self, id: &str) -> Result<SkillPreview> {
        self.value(&Request::post(format!("{ROOT}/skills/{}/update-preview", segment(id)), json!({})))
    }

    /// Installs exactly the bytes previewed (`was`: the revision an update replaces).
    pub fn install_skill(&self, preview: &str, was: Option<&str>) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/skills/install"), json!({ "preview": preview, "was": was })))
    }

    pub fn marketplace_skill(&self, id: &str) -> Result<SkillDetails> {
        self.get(&format!("{ROOT}/skills/{}", segment(id)))
    }

    /// Installs a catalog skill at the version and revision shown.
    pub fn add_catalog_skill(&self, id: &str, available: &Available, was: Option<&str>) -> Result<Value> {
        let body = json!({ "version": available.version, "revision": available.revision, "was": was });
        self.value(&Request::post(format!("{ROOT}/skills/{}/add", segment(id)), body))
    }

    pub fn remove_skill(&self, id: &str, was: Option<&str>) -> Result<Value> {
        let mut request = Request::delete(format!("{ROOT}/skills/{}", segment(id)));
        request.body = Some(json!({ "was": was }));
        self.value(&request)
    }

    /// Turns a skill on or off on this computer.
    pub fn switch_skill(&self, id: &str, on: bool) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/skills/{}/enabled", segment(id)), json!({ "on": on })))
    }

    pub fn restore_skill(&self, id: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/skills/restore"), json!({ "id": id })))
    }

    pub fn add_skill_place(&self, place: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/skills/places"), json!({ "place": place })))
    }

    pub fn remove_skill_place(&self, index: usize) -> Result<Value> {
        let mut request = Request::delete(format!("{ROOT}/skills/places"));
        request.body = Some(json!({ "index": index }));
        self.value(&request)
    }

    /// Begins a chat to write a new skill in, or to change `skill`.
    pub fn skill_chat(&self, skill: Option<&str>) -> Result<SkillChat> {
        self.value(&Request::post(format!("{ROOT}/skill-chat"), skill.map_or_else(|| json!({}), |skill| json!({ "skill": skill }))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connect_answer_reads_as_a_sign_in_or_as_done() {
        let sign_in: Connected = serde_json::from_value(json!({ "attempt": "a1", "opens": "https://x.test/auth", "title": "Sign in to Linear", "callbackLabel": "Paste", "submit": "Finish Sign-in" })).unwrap();
        assert!(matches!(sign_in, Connected::SignIn(SignIn { ref attempt, .. }) if attempt == "a1"));
        let done: Connected = serde_json::from_value(json!({ "connection": "ready", "problems": [] })).unwrap();
        assert_eq!(done, Connected::Done { connection: Some("ready".into()) });
    }

    #[test]
    fn a_bot_catalog_that_is_loading_empty_or_unread_is_told_apart() {
        let read = |areas: Value| serde_json::from_value::<Market>(json!({ "title": "Marketplace", "areas": areas })).unwrap();
        let bots = |here: Option<Value>| {
            let mut area = json!({ "id": "agents", "title": "Bots", "count": 0, "empty": "No ready-made bots yet." });
            if let Some(here) = here { area["here"] = here; }
            json!([area])
        };
        let loading = read(json!([]));
        assert!(loading.area("agents").is_none() && loading.bots_problem().is_none());
        let empty = read(bots(None));
        assert!(empty.area("agents").is_some() && empty.bots_problem().is_none());
        assert_eq!(read(bots(Some(json!({ "problem": "The catalog download failed." })))).bots_problem(), Some("The catalog download failed."));
    }

    #[test]
    fn integrations_are_asked_for_by_category_and_added() {
        let query = MarketQuery { category: Some("Code".into()), added: true, ..MarketQuery::default() };
        assert_eq!(query.route(), "kuvo/marketplace?category=Code&added=true");
        let local: MarketItem = serde_json::from_value(json!({ "id": "local:mini:files", "title": "files", "kind": "local", "added": true, "computer": "mini", "computerName": "mini-local" })).unwrap();
        assert!(local.is_local() && local.added && local.computer_name.as_deref() == Some("mini-local"));
    }

    #[test]
    fn a_bots_look_is_read_from_its_row_and_its_details_where_the_box_gives_one() {
        let look = json!({ "color": "mint", "shape": "squircle", "face": "happy" });
        let read = |given: Option<Value>| {
            let mut card = json!({ "id": "garden-log", "title": "Garden Log" });
            if let Some(given) = given {
                card["look"] = given;
            }
            let row: MarketItem = serde_json::from_value(card.clone()).unwrap();
            let details: AgentDetails = serde_json::from_value(card).unwrap();
            assert_eq!(row.look, details.item.look);
            row.look
        };
        assert_eq!(read(Some(look)), Some(Look { color: "mint".into(), shape: "squircle".into(), face: "happy".into(), material: None }));
        assert_eq!(read(None), None, "an older box, or a bot without one");
        assert_eq!(read(Some(Value::Null)), None);
        assert_eq!(read(Some(json!("striped"))), None, "one this can't read is none, not the bot");
    }
}
