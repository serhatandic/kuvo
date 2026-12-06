//! Bringing bots over from another bot app (docs/architecture/bot-import.md, `bots.import`): the
//! sources a computer found (`kuvo/bot-import/sources`), a preview of them grouped by app
//! (`…/preview`), applying it with each bot's choice (`…/apply`), Still to do merged across the bots
//! brought over (`…/todo`, `bots.import.todo`), and a bot's reminder of what it still needs
//! (`…/reminders`, `bots.import.reminders`). The box reads the sources, decides what comes over and
//! how each bot stands, and words every chip, line and row; this reads and sends.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::transport::Request;

/// What a computer advertises when it can bring bots over.
pub const FEATURE: &str = "bots.import";
/// What a computer advertises when an imported bot's page can say what it still needs.
pub const REMINDERS: &str = "bots.import.reminders";
/// What a computer advertises when it says Still to do.
pub const TODO: &str = "bots.import.todo";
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
    /// Whether it starts picked.
    pub selected: bool,
    /// What comes over, non-zero only ("Persona", "12 memories"); for an update only what's
    /// missing ("+3 memories").
    #[serde(default)]
    pub chips: Vec<String>,
    /// The quiet line of what's left to do or stays out ("2 Vault keys · Telegram to reconnect").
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
    #[serde(default)]
    pub history: Option<String>,
    /// Why this source couldn't be read (its bots are none).
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub bots: Vec<Bot>,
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
}

impl Preview {
    /// Whether two previews show the same: the same groups, bots and items, whatever the token.
    pub fn same_as(&self, other: &Preview) -> bool {
        self.source == other.source && self.groups == other.groups && self.bots == other.bots
    }
}

/// What's done with a bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Import,
    Update,
    Leave,
}

impl Decision {
    fn word(self) -> &'static str {
        match self {
            Decision::Import => "import",
            Decision::Update => "update",
            Decision::Leave => "leave",
        }
    }
}

/// A bot's choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub key: String,
    pub decision: Decision,
}

/// How a bot came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Imported,
    Updated,
    Left,
    Failed,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Done {
    pub key: String,
    pub name: String,
    pub state: Outcome,
    #[serde(default, rename = "botId")]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// What an apply did.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Applied {
    pub bots: Vec<Done>,
}

/// Whether a key or channel left to set up is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NeedState {
    Todo,
    Done,
    #[serde(other)]
    Other,
}

/// A key to add to the Vault or a channel to connect again, with its row's words.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Need {
    /// `key` (for the Vault) or `channel` (to connect again).
    pub kind: String,
    pub name: String,
    /// "Add OPENAI_API_KEY to Vault".
    pub title: String,
    /// The button's words: "Add", "Connect".
    pub action: String,
    pub state: NeedState,
    /// Still to do's row: its id, and the bots that need it ("Herald, Sage").
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub bots: Vec<String>,
}

impl Need {
    pub fn done(&self) -> bool {
        self.state == NeedState::Done
    }
}

/// Still to do: its rows, and their count as it's said ("2 left", "All done").
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Todo {
    pub items: Vec<Need>,
    #[serde(default)]
    pub said: Option<String>,
}

/// An imported bot's reminder of what it still needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reminder {
    pub bot: String,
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

    /// Applies the preview `token` with each bot's choice.
    pub fn bot_import_apply(&self, token: &str, choices: &[Choice]) -> Result<Applied> {
        let bots: Vec<Value> = choices
            .iter()
            .map(|choice| json!({ "key": choice.key, "decision": choice.decision.word() }))
            .collect();
        self.value(&Request::post("kuvo/bot-import/apply", json!({ "token": token, "bots": bots })))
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
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| Error::BadAnswer("The export skill couldn’t be read.".into()))?;
        String::from_utf8(bytes).map_err(|_| Error::BadAnswer("The export skill couldn’t be read.".into()))
    }

    /// Still to do: each key and channel the bots brought over still need, once, with whether
    /// it's done (none from a computer without it).
    pub fn bot_import_todo(&self) -> Result<Todo> {
        if !self.has_feature(TODO)? {
            return Ok(Todo::default());
        }
        self.get("kuvo/bot-import/todo")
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
