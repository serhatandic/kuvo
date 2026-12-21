//! Bringing bots over from another bot app (docs/architecture/bot-import.md, `bots.import`): the
//! sources a computer found (`kuvo/bot-import/sources`), a preview of them grouped by app
//! (`…/preview`), starting and following a background import run (`…/apply`, `…/run`,
//! `…/run/events`, `…/run/retry`, `…/run/done`), saving a missing Vault key inline for the bots
//! that need it (`kuvo/vault/items`, `vault.run`), and a bot's reminder of what it still needs (`…/reminders`,
//! `bots.import.reminders`). The box reads the sources, decides faces, states, counts and words;
//! this reads and sends.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::areas::Look;
use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::follow::{Follow, Followed, follow_lines};
use crate::transport::Request;

/// What a computer advertises when it can bring bots over.
pub const FEATURE: &str = "bots.import";
/// What a computer advertises when an imported bot's chat can say what it still needs.
pub const REMINDERS: &str = "bots.import.reminders";
/// The source a picked ZIP is previewed as: the box recognises what it holds.
pub const FILE: &str = "file";
/// The source of Grok Bot's export, which has no folder of its own.
pub const GROK: &str = "grok-bot";
/// The apply refusal's reason when its preview expired or was replaced.
const EXPIRED: &str = "previewExpired";

/// A source the computer found, at its usual place.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Source {
    pub source: String,
    pub name: String,
    pub path: String,
}

#[derive(Deserialize)]
struct Sources {
    sources: Vec<Source>,
}

/// A source to preview: a known one, or [`FILE`], at a path (none: where it was found).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub source: String,
    pub path: Option<String>,
}

/// How an item stands in a preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemState {
    Ready,
    Skipped,
    #[serde(other)]
    Other,
}

/// One thing a bot would bring, with why it stands as it does.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub state: ItemState,
    pub reason: String,
    /// A wake-up's schedule and what it asks.
    #[serde(default)]
    pub detail: Option<String>,
    /// The bot it was brought over as has it already.
    #[serde(default)]
    pub have: bool,
}

/// How a bot stands against what's in Kuvo already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Standing {
    /// Not brought over before.
    New,
    /// Brought over before, with something it hasn't yet.
    Update,
    /// Brought over before, with nothing new.
    UpToDate,
    #[serde(other)]
    Other,
}

/// A bot in a preview.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Bot {
    pub key: String,
    pub name: String,
    /// The bot's face, picked by the box at preview and kept when made.
    #[serde(default)]
    pub look: Option<Look>,
    /// The bot it was brought over as before.
    #[serde(default, rename = "existingBot")]
    pub existing_bot: Option<String>,
    /// The pill of one brought over before ("Already in Kuvo").
    #[serde(default)]
    pub badge: Option<String>,
    pub state: Standing,
    /// What shows in place of its toggle, where it has nothing new ("Up to date").
    #[serde(default)]
    pub status: Option<String>,
    /// Whether it starts picked (true for new bots and updates).
    pub selected: bool,
    /// What comes over, non-zero only ("Persona", "12 memories"); for an update only what's
    /// missing ("+3 memories").
    #[serde(default)]
    pub chips: Vec<String>,
    /// The quiet line of what's left to do or stays out ("2 Vault keys · 1 left out").
    #[serde(default)]
    pub note: Option<String>,
    pub items: Vec<Item>,
}

impl Bot {
    /// The choice that brings it over: imported, or the bot it was brought over as updated.
    pub fn bring(&self) -> Choice {
        let decision = if self.existing_bot.is_some() { Decision::Update } else { Decision::Import };
        Choice { key: self.key.clone(), decision }
    }
}

/// A source's group: "OpenClaw · 3 bots", its history note said once, and its bots, new first.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Group {
    #[serde(default)]
    pub source: Option<String>,
    pub name: String,
    pub title: String,
    /// Heading for the Choose step ("OpenClaw · 3 bots", or just "OpenClaw" when only updates).
    #[serde(default, rename = "chooseTitle")]
    pub choose_title: Option<String>,
    #[serde(default)]
    pub history: Option<String>,
    /// History note for Choose (absent when a group has only updates).
    #[serde(default, rename = "chooseHistory")]
    pub choose_history: Option<String>,
    /// Why this source couldn't be read (its bots are none).
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub bots: Vec<Bot>,
}

/// An up-to-date bot folded into the disclosure line.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FoldedBot {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub look: Option<Look>,
    #[serde(rename = "sourceName")]
    pub source_name: String,
}

/// Up-to-date bots folded into one line ("4 bots already in Kuvo").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpToDate {
    pub count: usize,
    pub label: String,
    #[serde(default)]
    pub bots: Vec<FoldedBot>,
}

/// A preview: one snapshot, used once by its token.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Preview {
    pub token: String,
    /// The source, where one was read.
    #[serde(default)]
    pub source: Option<String>,
    /// The source as people name it ("OpenClaw").
    #[serde(default, rename = "sourceName")]
    pub source_name: Option<String>,
    /// By app, in the order asked, new bots first in each.
    pub groups: Vec<Group>,
    pub bots: Vec<Bot>,
    /// Up-to-date bots folded into one line.
    #[serde(default, rename = "upToDate")]
    pub up_to_date: Option<UpToDate>,
    /// Quiet line when every bot found on this computer is up to date.
    #[serde(default, rename = "nothingNew")]
    pub nothing_new: Option<String>,
}

impl Preview {
    /// Whether two previews show the same: the same groups, bots and items, whatever the token.
    pub fn same_as(&self, other: &Preview) -> bool {
        self.source == other.source && self.groups == other.groups && self.bots == other.bots
    }
}

/// What's done with a bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Import,
    Update,
    Leave,
    #[serde(other)]
    Other,
}

impl Decision {
    fn word(self) -> &'static str {
        match self {
            Decision::Import => "import",
            Decision::Update => "update",
            Decision::Leave | Decision::Other => "leave",
        }
    }
}

/// A bot's choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub key: String,
    pub decision: Decision,
}

/// A bot named in a shared-key description ("Clears this step for Herald and Sage.").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SharedBot {
    /// The bot's id in Kuvo: the key added for it is given to it by this (`who`).
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub look: Option<Look>,
}

/// A Vault API key still needed by a finished bot in a run.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunNeed {
    /// `key`.
    pub kind: String,
    pub name: String,
    /// Button text ("Add OPENAI_API_KEY").
    pub label: String,
    /// Every bot in the run that still needs this key.
    #[serde(default)]
    pub bots: Vec<SharedBot>,
}

/// How an import run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunState {
    Running,
    Done,
    #[serde(other)]
    Other,
}

/// How one bot in an import run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunBotState {
    Waiting,
    Working,
    Imported,
    Updated,
    Failed,
    #[serde(other)]
    Other,
}

/// One bot inside a running or completed import run.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunBot {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub look: Option<Look>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default, rename = "sourceName")]
    pub source_name: Option<String>,
    pub decision: Decision,
    pub state: RunBotState,
    /// Status word from the box ("Waiting", "Working…", "Updated").
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, rename = "botId")]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub needs: Vec<RunNeed>,
}

/// A source's group of bots inside a run.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunGroup {
    #[serde(default)]
    pub source: Option<String>,
    pub name: String,
    #[serde(default)]
    pub bots: Vec<RunBot>,
}

/// A background import run, worded and kept by the box.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Run {
    pub id: String,
    pub state: RunState,
    pub title: String,
    pub subtitle: String,
    #[serde(default, rename = "firstRunSubtitle")]
    pub first_run_subtitle: Option<String>,
    #[serde(default, rename = "firstRunNote")]
    pub first_run_note: Option<String>,
    #[serde(default, rename = "oneBot")]
    pub one_bot: bool,
    #[serde(default)]
    pub groups: Vec<RunGroup>,
    #[serde(default)]
    pub bots: Vec<RunBot>,
}

#[derive(Deserialize)]
struct RunEnvelope {
    run: Run,
}

/// One frame of `GET kuvo/bot-import/run/events` (and `GET kuvo/bot-import/run`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunFrame {
    pub run: Option<Run>,
}

/// Whether a Vault key left to set up is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NeedState {
    Todo,
    Done,
    #[serde(other)]
    Other,
}

/// A Vault API key still needed on a bot's chat reminder.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Need {
    /// `key` (for the Vault).
    pub kind: String,
    pub name: String,
    /// "Add OPENAI_API_KEY to Vault".
    pub title: String,
    /// "Add".
    pub action: String,
    /// Button text: "Add OPENAI_API_KEY".
    #[serde(default)]
    pub label: Option<String>,
    pub state: NeedState,
    /// Every bot that still needs this key (for the Add Key modal).
    #[serde(default)]
    pub bots: Vec<SharedBot>,
}

impl Need {
    pub fn done(&self) -> bool {
        self.state == NeedState::Done
    }

    pub fn button_label(&self) -> String {
        self.label.clone().unwrap_or_else(|| format!("Add {}", self.name))
    }
}

/// An imported bot's reminder of what it still needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reminder {
    pub bot: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub look: Option<Look>,
    pub title: String,
    pub items: Vec<Need>,
}

#[derive(Deserialize)]
struct Reminders {
    reminders: Vec<Reminder>,
}

/// Whether the box refused an apply because its preview expired (or another replaced it).
pub fn expired(error: &Error) -> bool {
    matches!(error, Error::Refused(refusal) if refusal.reason.as_deref() == Some(EXPIRED))
}

/// What a box says, refusing an Add that names who may use it, where its main computer is older
/// than `vault.run` (`kuvo_services::vault::copies`).
const MAIN_OLDER: &str = "can take who may use it as it’s added once Kuvo updates";
// COMPAT(2027-03-11): Released computers still use the former app name in this refusal.
// Goes when no supported peer sends that wording.
const MAIN_OLDER_LEGACY: &str = "can take who may use it as it’s added once its Kuvo Code updates";

impl BoxClient {
    /// Whether this computer can bring bots over, as its box last said (it isn't asked here).
    pub fn imports_bots(&self) -> bool {
        self.advertised(FEATURE)
    }

    /// What to offer when this computer is first set up: the sources it found, where it brings
    /// bots over (none where it doesn't, as the box first read says).
    pub fn bot_import_offer(&self) -> Result<Vec<Source>> {
        if !self.has_feature(FEATURE)? {
            return Ok(Vec::new());
        }
        self.bot_import_sources()
    }

    /// The sources found at their usual places on this computer.
    pub fn bot_import_sources(&self) -> Result<Vec<Source>> {
        let said: Sources = self.get("kuvo/bot-import/sources")?;
        Ok(said.sources)
    }

    /// A preview of `asked`, grouped by app.
    pub fn bot_import_preview(&self, asked: &[Asked]) -> Result<Preview> {
        let one = |asked: &Asked| {
            let mut body = json!({ "source": asked.source });
            if let Some(path) = &asked.path {
                body["path"] = json!(path);
            }
            body
        };
        let body = match asked {
            [] => return Err(Error::BadAnswer("Nothing to preview.".into())),
            [only] => one(only),
            several => json!({ "sources": several.iter().map(one).collect::<Vec<_>>() }),
        };
        self.value(&Request::post("kuvo/bot-import/preview", body))
    }

    /// Starts a background import run from preview `token` with each bot's choice.
    pub fn bot_import_apply(&self, token: &str, choices: &[Choice], first_run: bool) -> Result<Run> {
        let bots: Vec<Value> = choices
            .iter()
            .map(|choice| json!({ "key": choice.key, "decision": choice.decision.word() }))
            .collect();
        let mut body = json!({ "token": token, "bots": bots });
        if first_run {
            body["firstRun"] = json!(true);
        }
        let said: RunEnvelope = self.value(&Request::post("kuvo/bot-import/apply", body))?;
        Ok(said.run)
    }

    /// Reads the current import run (`open`: true on a fresh page open, so a finished run that
    /// was already seen clears and returns `None`).
    pub fn bot_import_run(&self, open: bool) -> Result<Option<Run>> {
        let path = if open { "kuvo/bot-import/run?open=1" } else { "kuvo/bot-import/run" };
        let frame: RunFrame = self.get(path)?;
        Ok(frame.run)
    }

    /// Follows live updates of the current import run while the page is open.
    pub fn follow_bot_import_run(&self) -> Follow<Followed<RunFrame>> {
        follow_lines(self, "kuvo/bot-import/run/events".into())
    }

    /// Tries one failed bot again in the current run.
    pub fn bot_import_retry(&self, key: &str) -> Result<Run> {
        let said: RunEnvelope = self.value(&Request::post("kuvo/bot-import/run/retry", json!({ "key": key })))?;
        Ok(said.run)
    }

    /// Clears a finished run so the page returns to Choose.
    pub fn bot_import_done(&self) -> Result<()> {
        let _: Value = self.value(&Request::post("kuvo/bot-import/run/done", json!({})))?;
        Ok(())
    }

    /// Whether a key added on this computer can be used by its bots at all (`vault.run`): where it
    /// can't, nothing offers to add one.
    pub fn bot_import_keys_usable(&self) -> bool {
        self.advertises(crate::vault::RUN)
    }

    /// Saves a Vault API key item inline from the Add Key modal. Where the computer has
    /// `vault.run`, exactly the bots in `allow_bots` (their Kuvo ids) may use it (`who`); none
    /// leaves it to the Vault's own default. Without `vault.run`, or where its main computer is
    /// older and refuses `who`, it's sent as before.
    pub fn bot_import_save_key(&self, name: &str, value: &str, allow_bots: &[String]) -> Result<()> {
        let who: Option<Value> = (!allow_bots.is_empty() && self.has_feature(crate::vault::RUN)?)
            .then(|| allow_bots.iter().map(|bot| json!({ "bot": bot })).collect());
        let add = |who: Option<&Value>| {
            let mut body = json!({ "kind": "key", "name": name, "values": { "value": value } });
            if let Some(who) = who {
                body["who"] = who.clone();
            }
            Request::post("kuvo/vault/items", body)
        };
        match self.value::<Value>(&add(who.as_ref())) {
            // A main computer older than `vault.run` refuses an Add that says who may use it, until
            // it updates (and a refusal adds nothing): added as before, without. Only that refusal
            // (its box says only its words, from beta.61 on): any other leaves the key unsaved,
            // rather than given to more bots than were chosen.
            Err(Error::Refused(refusal)) if who.is_some() && refusal.status == 409
                && (refusal.message.contains(MAIN_OLDER) || refusal.message.contains(MAIN_OLDER_LEGACY)) => {
                let _: Value = self.value(&add(None))?;
            }
            said => {
                said?;
            }
        }
        Ok(())
    }

    /// The export skill to run in Grok Bot, as text (`kuvo/marketplace/skills/kuvo-export`).
    pub fn bot_export_skill(&self) -> Result<String> {
        use base64::Engine as _;
        let said: Value = self.get("kuvo/marketplace/skills/kuvo-export")?;
        let data = said["files"]
            .as_array()
            .and_then(|files| files.iter().find(|file| file["path"] == "SKILL.md"))
            .and_then(|file| file["data"].as_str())
            .ok_or_else(|| Error::BadAnswer("The export skill has no SKILL.md.".into()))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| Error::BadAnswer("The export skill couldn’t be read.".into()))?;
        String::from_utf8(bytes).map_err(|_| Error::BadAnswer("The export skill couldn’t be read.".into()))
    }

    /// Imported bots' reminders of what they still need (none from a box without them).
    pub fn bot_import_reminders(&self) -> Result<Vec<Reminder>> {
        if !self.has_feature(REMINDERS)? {
            return Ok(Vec::new());
        }
        let said: Reminders = self.get("kuvo/bot-import/reminders")?;
        Ok(said.reminders)
    }

    /// Dismisses `bot`'s reminder.
    pub fn dismiss_bot_import_reminder(&self, bot: &str) -> Result<()> {
        let _: Value = self.value(&Request::post("kuvo/bot-import/reminders/dismiss", json!({ "bot": bot })))?;
        Ok(())
    }
}
