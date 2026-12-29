//! A box's bots, as it lists, makes, changes and deletes them (PROTOCOL.md, `kuvo/bots`): the list
//! with what's held for another computer and what one refused, what New Bot offers there
//! (`kuvo/bots/templates`), `POST kuvo/bots`, `PATCH` and `DELETE kuvo/bots/<id>`, and a bot's
//! sessions (`kuvo/work?bot=`). The box decides all of it: what a bot may be called, which looks,
//! personalities and models there are, and where an edit waits. This reads and sends.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::areas::{Bot, DeleteLine, Look, readable};
use crate::bot_words;
use crate::client::{BoxClient, decode};
use crate::error::{Error, Refusal, Result};
use crate::transport::{Request, Response};
use crate::typed::ModelRef;

/// A look at a bot's chat: how long ago you `arrived` at it (ms) and left it here before that, where
/// its box wasn't told.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Visit {
    pub arrived: Option<u64>,
    pub left: Option<u64>,
}

/// A change or a delete a box holds for the computer a bot lives on (`bots.held`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Held {
    /// The bot's id.
    pub bot: String,
    /// The name of the computer it waits for, as the box that holds it knows it.
    #[serde(default)]
    pub computer: String,
    /// The bot's name and look, as its computer last told the box (`bots.elsewhere`); none for a
    /// bot no computer of yours ever listed to it.
    #[serde(default, rename = "name")]
    pub bot_name: Option<String>,
    #[serde(default, rename = "look", deserialize_with = "lenient")]
    pub bot_look: Option<Look>,
    /// Each field as `PATCH` takes it, the last given of each.
    #[serde(default)]
    pub change: Option<Map<String, Value>>,
    /// It's a delete.
    #[serde(default)]
    pub delete: bool,
    /// When it was first held (ms).
    #[serde(default)]
    pub since: Option<f64>,
    /// Why it hasn't gone to a computer that answers, in the box's words.
    #[serde(default)]
    pub waits: Option<String>,
}

impl Held {
    /// The name it was given in what's held, if that changes it.
    pub fn name(&self) -> Option<&str> {
        self.change.as_ref()?.get("name")?.as_str()
    }

    /// The look it was given in what's held, if that changes it.
    pub fn look(&self) -> Option<Look> {
        serde_json::from_value(self.change.as_ref()?.get("look")?.clone()).ok()
    }

    /// `bot` as it will be once what's held has gone to its computer, for one that sleeps.
    pub fn show_on(&self, bot: &mut Bot) {
        let Some(change) = &self.change else { return };
        let words = |key: &str| change.get(key).and_then(Value::as_str).map(str::to_owned);
        if let Some(name) = self.name() {
            bot.name = name.to_owned();
        }
        if let Some(look) = self.look() {
            bot.look = look;
        }
        if let Some(line) = words("jobLine").or_else(|| words("job")) {
            bot.job = line;
        }
        if let Some(details) = words("jobDetails") {
            bot.job_details = details;
        }
        if change.contains_key("personality") {
            bot.personality = words("personality");
        }
        let model = change.get("model").and_then(|model| serde_json::from_value::<ModelRef>(model.clone()).ok());
        if model.is_some() || change.contains_key("effort") {
            // (Its model and effort in words are its computer's to say: they come once it has them.)
            bot.model_words = None;
        }
        if let Some(model) = model {
            bot.model = Some(model);
        }
        if let (true, Some(model)) = (change.contains_key("effort"), &mut bot.model) {
            model.variant = words("effort");
        }
    }

    /// The fields what's held changes, in Edit Bot's order (others a newer box names, after).
    pub fn fields(&self) -> Vec<String> {
        let Some(change) = &self.change else { return Vec::new() };
        let known = [
            ("name", "name"), ("look", "look"), ("job", "job"), ("jobLine", "job"),
            ("jobDetails", "instructions"), ("personality", "personality"), ("model", "model"), ("effort", "effort"),
        ];
        let mut fields: Vec<String> = known.iter()
            .filter(|(key, _)| change.contains_key(*key))
            .map(|(_, label)| (*label).to_owned())
            .collect();
        fields.dedup();
        fields.extend(change.keys().filter(|field| !known.iter().any(|(key, _)| *key == field.as_str())).cloned());
        fields
    }
}

/// What a computer refused of an edit held for it, in the last day, with the words to show.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Refused {
    pub bot: String,
    #[serde(default)]
    pub computer: String,
    /// The bot's name and look, as a held edit has them.
    #[serde(default, rename = "name")]
    pub bot_name: Option<String>,
    #[serde(default, rename = "look", deserialize_with = "lenient")]
    pub bot_look: Option<Look>,
    pub message: String,
    #[serde(default)]
    pub at: Option<f64>,
}

/// A bot that lives on another of your computers, as the box asked says it for drawing
/// (`bots.elsewhere`): as that computer last told it, and as you left it (its name and look those
/// a change the box holds gives it).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Elsewhere {
    pub id: String,
    /// The computer it lives on, by its box key.
    #[serde(default, rename = "box")]
    pub computer_key: String,
    #[serde(default)]
    pub session: String,
    /// None: one the box has no name for (no computer of yours ever listed it to it).
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub look: Option<Look>,
    /// The box holds a change or a delete for it.
    #[serde(default)]
    pub waiting: bool,
    /// Its computer refused a change, lately.
    #[serde(default)]
    pub refused: bool,
    /// No computer of yours lists it now: it's here only by what's held or was refused, and
    /// nothing more is taken for it.
    #[serde(default)]
    pub unlisted: bool,
    /// What it does, in a few words; empty where its computer said none.
    #[serde(default)]
    pub job: String,
    /// The name of the computer it lives on, as the box asked knows it.
    #[serde(default)]
    pub computer: String,
    /// What deleting it takes with it there, in the box's words.
    #[serde(default, deserialize_with = "readable")]
    pub deletes: Vec<DeleteLine>,
    /// Its computer isn't answering, as the box says it.
    #[serde(default)]
    pub away: bool,
    /// When its computer was last heard from (ms), while it's away.
    #[serde(default, rename = "lastSeen")]
    pub last_seen: Option<f64>,
    /// Its computer is only switching to a new release: not away, said to be updating.
    #[serde(default)]
    pub updating: bool,
    #[serde(default)]
    pub now: Option<crate::areas::BotNow>,
    /// Plain subtitle when the bot's last reply takes priority over activity.
    #[serde(default, rename = "lastReply", deserialize_with = "lenient")]
    pub last_reply: Option<String>,
    /// How its first work goes, as its box says it, where an agent made it from your yes.
    #[serde(default, deserialize_with = "lenient")]
    pub first: Option<First>,
    /// What its row says, where it lives with it, and the mark beside its name, in the box's
    /// words. None: no mark, or a box from before it worded them.
    #[serde(default, deserialize_with = "lenient")]
    pub line: Option<bot_words::Line>,
    #[serde(default, deserialize_with = "lenient")]
    pub mark: Option<bot_words::Mark>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub wakes: Option<f64>,
    /// Its next wake as the box words it: "in 3h" (`due now` once due), and "3h" for a badge.
    #[serde(default, rename = "wakesWords")]
    pub wakes_words: Option<String>,
    #[serde(default, rename = "wakesShort")]
    pub wakes_short: Option<String>,
    /// Its making never finished there: there only to be deleted.
    #[serde(default)]
    pub unfinished: bool,
}

/// How the first work of a bot an agent made goes: what the card it was created on says from then on.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct First {
    pub words: String,
    /// "working", "done" or "stopped": only for its mark.
    #[serde(default)]
    pub state: String,
    /// The start of what it said once it was through.
    #[serde(default)]
    pub result: Option<String>,
}

impl Elsewhere {
    /// The facts its row is worded from.
    pub fn row(&self) -> bot_words::Row<'_> {
        bot_words::Row {
            doing: self.now.as_ref().map(crate::areas::BotNow::doing),
            paused: self.paused,
            unfinished: self.unfinished,
            wake: self.wakes_short.as_deref().zip(self.wakes_words.as_deref()),
            there: Some(bot_words::There { computer: &self.computer, away: self.away, waiting: self.waiting, refused: self.refused }),
        }
    }
}

/// What `kuvo/bots` says: the bots that live on the box, those that live on your other computers,
/// and what it holds for (and heard back from) those computers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BotsSaid {
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub bots: Vec<Bot>,
    pub elsewhere: Vec<Elsewhere>,
    pub held: Vec<Held>,
    pub refused: Vec<Refused>,
    /// The box couldn't say what it holds just now (it leaves `held` and `refused` out while it
    /// can't check its seals): a client keeps what it last heard ([`BotsSaid::keeping`]).
    pub held_unsaid: bool,
    /// The setup's main bot, Chief, where the box names one (`bots.primary`).
    pub primary: Option<Primary>,
    /// It names none yet, and says one's on its way (`primaryComing`).
    pub primary_coming: bool,
    /// What's pinned on top of the sidebar (`bots.pins`); none: it couldn't be read, or an older box.
    pub pins: Option<Pins>,
    /// Every bot by id, in the order to list them in, the same on every computer (`bots.pins`).
    pub order: Vec<String>,
}

/// The bots and group chats pinned on top of the sidebar, the same on all your computers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Pins {
    /// Their ids. One that isn't in the lists yet is of a computer that hasn't said its bots.
    pub order: Vec<String>,
    /// How many can be pinned.
    pub most: usize,
    /// The main computer, while something pinned here hasn't got there.
    #[serde(default, deserialize_with = "lenient")]
    pub waiting: Option<PinsWait>,
}

/// The computer the others hear what's pinned from, away or (`updates`) on an earlier Kuvo.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PinsWait {
    pub computer: String,
    #[serde(default)]
    pub updates: bool,
}

/// Pins for bots and group chats, and one order for every computer.
pub const PINS: &str = "bots.pins";

/// The setup's main bot, Chief (`primaryBot`), and what to draw around its conversation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Primary {
    /// Its id, among `bots` or `elsewhere`.
    pub bot: String,
    /// Its getting-started part is over (`primaryOnboardingDone`); none: the box didn't say.
    pub onboarding_done: Option<bool>,
    pub guide: Guide,
}

/// What the box says to draw around Chief's conversation (`primaryGuide`). None of it from a box
/// from before: then nothing more is drawn.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Guide {
    /// Chief's computer has no coding agent signed in: this, in its composer's place.
    #[serde(default, rename = "signIn", deserialize_with = "lenient")]
    pub sign_in: Option<GuideSignIn>,
    /// The model that needs no account, while nobody's signed in there.
    #[serde(default, deserialize_with = "lenient")]
    pub free: Option<FreeModel>,
    /// Chief has no model yet, and who'll answer is on its way.
    #[serde(default, deserialize_with = "lenient")]
    pub comes: Option<Comes>,
}

/// The sign-in in Chief's composer's place.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GuideSignIn {
    pub words: String,
    /// The computer Chief lives on, by its key, where that isn't the box asked: its Accounts.
    #[serde(default)]
    pub computer: Option<String>,
}

/// How it stands with a model that needs no account (`free.model`), in the box's words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FreeModel {
    pub state: FreeState,
    /// What Chief says of it.
    #[serde(default)]
    pub words: Option<String>,
    /// What's being done for it now.
    #[serde(default)]
    pub now: Option<String>,
    /// The button that asks for it.
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FreeState {
    Offered,
    Coming,
    Failed,
    /// Only ones that may learn from what's sent are free now: asked for with `learns`.
    Learns,
    /// None is free now.
    None,
    /// Chief is on one.
    Given,
}

/// Who'll answer what's sent to Chief before he has a model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Comes {
    pub name: String,
    pub words: String,
}

/// A line of `kuvo/bots/events` reads as the list does.
impl<'de> Deserialize<'de> for BotsSaid {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let answer = Value::deserialize(deserializer)?;
        if !answer.get("bots").is_some_and(Value::is_array) {
            return Err(serde::de::Error::custom("the box didn’t list its bots"));
        }
        Ok(said(&answer))
    }
}

impl BotsSaid {
    /// This answer, with what `before` said the box holds where this one couldn't say.
    pub fn keeping(mut self, before: Option<&BotsSaid>) -> BotsSaid {
        if self.held_unsaid
            && let Some(before) = before
        {
            self.held = before.held.clone();
            self.refused = before.refused.clone();
            self.elsewhere = before.elsewhere.clone();
            self.order = before.order.clone();
            // (A Chief on another computer is named only with the bots there.)
            if self.primary.is_none() {
                self.primary = before.primary.clone();
            }
        }
        self
    }
}

/// One of New Bot's templates.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub job: String,
    /// What it's told to do, in full: what New Bot's job field starts with when it's picked.
    #[serde(default)]
    pub instructions: String,
    #[serde(default, deserialize_with = "lenient")]
    pub look: Option<Look>,
    #[serde(default)]
    pub personality: Option<String>,
    /// It's made to work in a project (a fact a client may draw; the box decides what's needed).
    #[serde(default, rename = "wantsProject")]
    pub wants_project: bool,
    /// Names it as it's shown here, sent back to make it. (A box from before that says none.)
    #[serde(default)]
    pub digest: Option<String>,
}

/// A personality a bot can have.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Personality {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// One you made.
    #[serde(default)]
    pub custom: bool,
}

/// The looks a bot can have, by name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Looks {
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default)]
    pub shapes: Vec<String>,
    #[serde(default)]
    pub faces: Vec<String>,
    /// What a bot can be made of, flat colour first. None from a box that has no choice of it.
    #[serde(default)]
    pub materials: Vec<String>,
}

/// A project a new bot can work in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BotProject {
    pub directory: String,
    #[serde(default)]
    pub name: String,
}

/// What New Bot offers on a box (`kuvo/bots/templates`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Templates {
    #[serde(default, deserialize_with = "readable")]
    pub templates: Vec<Template>,
    #[serde(default, deserialize_with = "readable")]
    pub personalities: Vec<Personality>,
    #[serde(default)]
    pub looks: Looks,
    /// The model a new bot starts on there, by the place's name (one key).
    #[serde(default, rename = "startingModel")]
    pub starting_model: HashMap<String, Option<ModelRef>>,
    #[serde(default, deserialize_with = "readable")]
    pub projects: Vec<BotProject>,
}

impl Templates {
    /// The model a new bot starts on, where the box names one.
    pub fn starting(&self) -> Option<&ModelRef> {
        self.starting_model.values().next().and_then(Option::as_ref)
    }
}

/// A new bot, as `POST kuvo/bots` takes it. What's left out is the box's to pick.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewBot {
    /// Empty: it names itself.
    pub name: String,
    pub look: Option<Look>,
    /// `Some(None)`: the default tone, picked (over a template's).
    pub personality: Option<Option<String>>,
    pub model: Option<ModelRef>,
    pub project: Option<String>,
    pub template: Option<String>,
    /// That template as it was picked ([`Template::digest`]).
    pub digest: Option<String>,
    /// The short provisional name when a chat message follows the creation request.
    pub first_words: Option<String>,
    /// What it should help with, as typed: its line (none: the box takes it from the details) and
    /// its details. It wins over the template's.
    pub job: Option<(Option<String>, String)>,
    /// This New Bot's own id, sent again with a retry so the bot is made once.
    pub request: String,
}

/// A bot the box made. (It has had no message yet: what it's asked first is sent to it.)
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Made {
    pub bot: Bot,
}

/// An edit of the file and revision selected by the bot's own computer.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MemoryEdit {
    pub file: String,
    pub revision: String,
    pub text: String,
}

/// A change to a bot, as `PATCH kuvo/bots/<id>` takes it: only the fields given.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BotChange {
    pub name: Option<String>,
    pub look: Option<Look>,
    /// `Some(None)`: the model's own way.
    pub personality: Option<Option<String>>,
    pub model: Option<ModelRef>,
    /// The effort its model runs at (`bots.effort`); `Some(None)`: the model's own.
    pub effort: Option<Option<String>>,
    /// Its line and its details, the whole job.
    pub job: Option<(String, String)>,
    pub job_line: Option<String>,
    pub job_details: Option<String>,
    /// The job its details were written from ([`BoxClient::change_job`]).
    pub job_base: Option<String>,
    pub memory: Option<MemoryEdit>,
}

/// A box that keeps New Bot's typed job (over a template's) and takes a null personality says this.
pub const MAKE_JOB: &str = "bots.make.job";

pub use kuvo_protocol::new_bot::another_look;

/// A box that makes a bot without a name, and has it name itself, says this.
pub const MAKE_UNNAMED: &str = "bots.make.unnamed";

/// A box that takes a bot's job line and details apart says this.
const JOB_FIELDS: &str = "bots.job-fields";

/// A box that keeps what changed in a bot's job while it was being edited says this.
pub const JOB_BASE: &str = "bots.job-base";

impl NewBot {
    /// What `POST kuvo/bots` is sent. A box without [`MAKE_JOB`] keeps a template's job over a
    /// typed one and its personality over a null: there the template is left out once a job is
    /// typed or the tone cleared, and what it gave (look, personality) is sent as picked.
    /// One without [`MAKE_UNNAMED`] is given the name a newer one would start it with.
    fn body(&self, keeps_job: bool, names_itself: bool) -> Value {
        let mut body = Map::new();
        if !self.name.is_empty() {
            body.insert("name".into(), json!(self.name));
        } else if !names_itself {
            let words = self.job.as_ref().map_or("", |(_, details)| details);
            body.insert("name".into(), json!(self.first_words.clone().unwrap_or_else(|| kuvo_protocol::new_bot::name_from(words))));
        }
        if let Some(words) = &self.first_words {
            body.insert("firstWords".into(), json!(if body.contains_key("name") { "" } else { words.as_str() }));
        }
        body.insert("request".into(), json!(self.request));
        if let Some(look) = &self.look {
            body.insert("look".into(), look_json(look));
        }
        let typed = self.job.as_ref().filter(|(_, details)| keeps_job || !details.trim().is_empty());
        let cleared = self.personality == Some(None);
        let template = self.template.as_ref().filter(|_| keeps_job || (self.job.is_none() && !cleared));
        match &self.personality {
            Some(Some(personality)) => {
                body.insert("personality".into(), json!(personality));
            }
            Some(None) if keeps_job => {
                body.insert("personality".into(), Value::Null);
            }
            _ => {}
        }
        if let Some((line, details)) = typed {
            let mut job = Map::new();
            if let Some(line) = line.as_ref().filter(|line| !line.trim().is_empty()) {
                job.insert("line".into(), json!(line));
            }
            job.insert("details".into(), json!(details));
            body.insert("job".into(), Value::Object(job));
        }
        let digest = self.digest.clone().filter(|_| template.is_some());
        for (field, value) in [("project", &self.project), ("template", &template.cloned()), ("digest", &digest)] {
            if let Some(value) = value {
                body.insert(field.into(), json!(value));
            }
        }
        if let Some(model) = &self.model {
            body.insert("model".into(), json!(model));
        }
        Value::Object(body)
    }
}

impl BotChange {
    fn body(&self) -> Value {
        let mut body = Map::new();
        if let Some(name) = &self.name {
            body.insert("name".into(), json!(name));
        }
        if let Some(look) = &self.look {
            body.insert("look".into(), look_json(look));
        }
        if let Some(personality) = &self.personality {
            body.insert("personality".into(), json!(personality));
        }
        if let Some(model) = &self.model {
            body.insert("model".into(), json!(model));
        }
        if let Some(effort) = &self.effort {
            body.insert("effort".into(), json!(effort));
        }
        if let Some((line, details)) = &self.job {
            body.insert("job".into(), json!({ "line": line, "details": details }));
        }
        if let Some(line) = &self.job_line {
            body.insert("jobLine".into(), json!(line));
        }
        if let Some(memory) = &self.memory {
            body.insert("memory".into(), json!(memory));
        }
        if let Some(details) = &self.job_details {
            body.insert("jobDetails".into(), json!(details));
        }
        if let Some(base) = &self.job_base {
            body.insert("jobBase".into(), json!(base));
        }
        Value::Object(body)
    }
}

fn outcome_of(request: &Request, response: &Response) -> Result<Outcome> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default, deserialize_with = "lenient")]
        bot: Option<Bot>,
        #[serde(default, deserialize_with = "lenient")]
        held: Option<Held>,
        #[serde(rename = "memorySaved")]
        memory_saved: Option<String>,
    }
    if !response.is_success() {
        return Err(Error::Refused(Refusal::from_answer(response.status, &response.body)));
    }
    let answer: Answer = decode(request, response)?;
    // An older owner can accept a PATCH while ignoring fields it doesn't know.
    if let Some(file) = request.body.as_ref().and_then(|body| body["memory"]["file"].as_str())
        && answer.memory_saved.as_deref() != Some(file)
    {
        return Err(Error::BadAnswer("This computer didn’t confirm saving the memory file.".into()));
    }
    Ok(match (response.status, answer.held) {
        (202, Some(held)) => Outcome::Held(Box::new(held)),
        _ => Outcome::Done(answer.bot.map(Box::new)),
    })
}

fn look_json(look: &Look) -> Value {
    let (color, paint) = kuvo_protocol::bot_look::told(&look.color);
    let mut json = json!({ "color": color, "shape": look.shape, "face": look.face });
    if let Some(paint) = paint {
        json["paint"] = paint.into();
    }
    // (A box from before materials has none to say, and is told none.)
    if let Some(material) = &look.material {
        json["material"] = material.clone().into();
    }
    json
}

/// What came of a change or a delete.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Done where the bot lives: the bot as it is now (none: deleted, or it no longer lists here).
    Done(Option<Box<Bot>>),
    /// Taken, and held for the computer it lives on (`202`).
    Held(Box<Held>),
}

/// What came of saving a job.
#[derive(Debug, Clone, PartialEq)]
pub enum JobSaved {
    /// Saved, with what else changed in it meanwhile, or held.
    Done(Outcome),
    /// The same lines changed meanwhile, so nothing was saved: both, to pick from.
    Changed(Box<JobChanged>),
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct JobChanged {
    /// The bot that changed it, by name (none: it isn't known).
    pub by: Option<String>,
    /// The job as it is now.
    pub text: String,
    /// The lines that differ, in it and in yours.
    pub theirs: String,
    pub yours: String,
}

/// How one of a bot's sessions stands, in the box's word. One a newer box names is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkState {
    Working,
    Asking,
    Finished,
    Failed,
    Stopped,
    Idle,
    #[default]
    #[serde(other)]
    Other,
}

/// One of a bot's sessions (`kuvo/work?bot=`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WorkSession {
    #[serde(default)]
    pub acknowledged: bool,
    #[serde(default)]
    pub provider: Option<String>,
    pub session: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub state: WorkState,
    /// When it started (ms).
    #[serde(default)]
    pub started: Option<f64>,
    /// The model it runs on, and its effort.
    #[serde(default, deserialize_with = "lenient")]
    pub model: Option<WorkModel>,
    /// Its mode (`plan`, `build`).
    #[serde(default)]
    pub mode: Option<String>,
    /// The account it runs on, as Settings › Accounts lists it.
    #[serde(default, deserialize_with = "lenient")]
    pub account: Option<WorkAccount>,
    /// What it asks you, while it waits on you.
    #[serde(default)]
    pub asks: Option<String>,
    /// When it ended (ms), and how long ago as its box words it: "2h".
    #[serde(default)]
    pub ended: Option<f64>,
    #[serde(default, rename = "endedShort")]
    pub ended_short: Option<String>,
    /// Which of its bot's lists it's in once it ended (none from an older box).
    #[serde(default, deserialize_with = "lenient")]
    pub group: Option<EndedGroup>,
}

/// How an ended session stands to the last time you looked at its bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndedGroup {
    /// It failed, and you haven't looked since.
    Failed,
    /// It ended since.
    New,
    Earlier,
}

impl WorkSession {
    /// Its list. COMPAT(2027-03-25): an older box says none: those it says you haven't seen fail
    /// stand out, and what ended since you looked isn't known. Goes with the app's other old-box
    /// fallbacks.
    pub fn group(&self) -> EndedGroup {
        self.group.unwrap_or(if self.failed_unseen() { EndedGroup::Failed } else { EndedGroup::Earlier })
    }

    /// It failed, and nobody has opened it since.
    pub fn failed_unseen(&self) -> bool {
        self.state == WorkState::Failed && !self.acknowledged
    }

    /// At work: working, or waiting on you.
    pub fn is_at_work(&self) -> bool {
        matches!(self.state, WorkState::Working | WorkState::Asking)
    }
}

/// A model as a bot's work names it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkModel {
    pub id: String,
    #[serde(default, alias = "providerID")]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
}

/// An account as a bot's work names it: the box's whole short name for it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WorkAccount {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
}

/// What a bot started today, and the tokens its sessions used.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct WorkToday {
    #[serde(default)]
    pub started: u32,
    /// The asks it answered for its sessions since midnight on its computer.
    #[serde(default)]
    pub answered: u32,
    #[serde(default)]
    pub tokens: u64,
}

/// When each bot's work last changed (`kuvo/work/events`), by its id.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct WorkChanged {
    #[serde(default)]
    pub changed: std::collections::BTreeMap<String, f64>,
}

/// A bot's sessions, the latest first.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Work {
    pub activity: Option<crate::background::Activity>,
    #[serde(default, deserialize_with = "readable")]
    pub sessions: Vec<WorkSession>,
    #[serde(default)]
    pub today: WorkToday,
}

/// A value a newer box may say in a way this doesn't know: none.
fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Option<T>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// What a `kuvo/bots` answer says. `held` and `refused` left out: not known now, not none.
fn said(answer: &Value) -> BotsSaid {
    BotsSaid { pending_computers: read_all(answer.get("pendingComputers")), bots: read_all(answer.get("bots")), elsewhere: read_all(answer.get("elsewhere")), held: read_all(answer.get("held")), refused: read_all(answer.get("refused")), held_unsaid: answer.get("held").is_none(), primary: primary(answer),
        primary_coming: answer.get("primaryComing") == Some(&Value::Bool(true)),
        pins: answer.get("pins").and_then(|pins| serde_json::from_value(pins.clone()).ok()), order: read_all(answer.get("order")) }
}

/// Chief, as `kuvo/bots` names it.
fn primary(answer: &Value) -> Option<Primary> {
    let bot = answer.get("primaryBot")?.as_str()?.to_owned();
    Some(Primary {
        bot,
        onboarding_done: answer.get("primaryOnboardingDone").and_then(Value::as_bool),
        guide: answer.get("primaryGuide").and_then(|guide| serde_json::from_value(guide.clone()).ok()).unwrap_or_default(),
    })
}

fn read_all<T: serde::de::DeserializeOwned>(values: Option<&Value>) -> Vec<T> {
    values.and_then(Value::as_array).map(|values| values.iter().filter_map(|value| serde_json::from_value(value.clone()).ok()).collect()).unwrap_or_default()
}

impl BoxClient {
    /// The box's bots, with what it holds for your other computers and what they refused.
    pub fn bots_said(&self) -> Result<BotsSaid> {
        let answer: Value = self.get("kuvo/bots")?;
        if !answer.get("bots").is_some_and(Value::is_array) {
            return Err(Error::Unreadable);
        }
        Ok(said(&answer))
    }

    /// Pins a bot or a group chat, or moves its pin: in front of `before`, or last.
    pub fn pin(&self, id: &str, before: Option<&str>) -> Result<Pins> {
        self.value(&Request::put(format!("kuvo/pins/{}", crate::paths::segment(id)), json!({ "before": before })))
    }

    pub fn unpin(&self, id: &str) -> Result<Pins> {
        self.value(&Request::delete(format!("kuvo/pins/{}", crate::paths::segment(id))))
    }

    /// What New Bot offers on this box.
    pub fn bot_templates(&self) -> Result<Templates> {
        self.get("kuvo/bots/templates")
    }

    /// Changes a custom personality in the shared library.
    pub fn change_personality(&self, id: &str, name: &str, description: &str) -> Result<Personality> {
        let mut changed: Personality = self.value(&Request {
            method: "PATCH".into(),
            path: format!("kuvo/personalities/{}", crate::paths::segment(id)),
            headers: Vec::new(),
            body: Some(json!({ "name": name, "description": description })),
        })?;
        // The library route returns a custom record without the templates catalogue's marker.
        changed.custom = true;
        Ok(changed)
    }

    /// Makes a bot on this box.
    pub fn make_bot(&self, new: &NewBot) -> Result<Made> {
        let mut body = new.body(self.has_feature(MAKE_JOB).unwrap_or(false), self.has_feature(MAKE_UNNAMED).unwrap_or(false));
        // (Without its agent signed in there, it's made too: what's sent to it waits.)
        if self.has_feature(crate::accounts::SIGN_IN_WAITS).unwrap_or(false) {
            body["waits"] = json!(true);
        }
        self.value(&Request::post("kuvo/bots", body))
    }

    /// Changes a bot. Asked of a box it doesn't live on, the box holds it for that computer.
    pub fn change_bot(&self, bot: &str, change: &BotChange) -> Result<Outcome> {
        self.said_behind(change, self.bot_outcome(Self::patch(bot, change)))
    }

    /// Saves a bot's job, on the computer the bot is on. `base`: the job it was written from, so
    /// that what changed in it since is never written over (none: it isn't known).
    pub fn change_job(&self, bot: &str, details: &str, base: Option<&str>) -> Result<JobSaved> {
        // (Before anything of it is read there.)
        self.up()?;
        let mut change = BotChange { job_details: Some(details.to_owned()), ..BotChange::default() };
        if let Some(base) = base {
            if self.has_feature(JOB_BASE)? {
                change.job_base = Some(base.to_owned());
            } else if let Some(now) = self.bots_said()?.bots.into_iter().find(|each| each.id == bot) {
                // COMPAT(2027-06-23): a box from before `bots.job-base` keeps whatever is sent
                // last, so it's compared here, just before.
                match kuvo_protocol::bot_memory::over_job(base, details, &now.job_details) {
                    Ok(both) => change.job_details = Some(both),
                    Err((theirs, yours)) => return Ok(JobSaved::Changed(Box::new(JobChanged { by: None, text: now.job_details, theirs, yours }))),
                }
            }
        }
        let request = Self::patch(bot, &change);
        let response = self.send(&request)?;
        // (Another refusal, like a bot being moved, is only its words.)
        if response.status == 409 && let Ok(changed) = crate::client::read(&request, &response) {
            return Ok(JobSaved::Changed(Box::new(changed)));
        }
        self.said_behind(&change, outcome_of(&request, &response)).map(JobSaved::Done)
    }

    fn patch(bot: &str, change: &BotChange) -> Request {
        Request { method: "PATCH".into(), path: format!("kuvo/bots/{bot}"), headers: Vec::new(), body: Some(change.body()) }
    }

    /// A computer too old for the job's fields is said to need an update.
    fn said_behind(&self, change: &BotChange, outcome: Result<Outcome>) -> Result<Outcome> {
        match outcome {
            // Behind only as the box says: it answered nothing for the job fields, and its features
            // leave them out.
            Err(Error::Refused(refusal)) if refusal.older_box && (change.job_line.is_some() || change.job_details.is_some()) && !self.has_feature(JOB_FIELDS).unwrap_or(true) => {
                Err(Error::NeedsUpdating { missing: vec![JOB_FIELDS.to_owned()] })
            }
            outcome => outcome,
        }
    }

    /// Chief put on a model that needs no account as soon as there's one (`free.model`); his guide
    /// says how it goes. `learns`: on one that may learn from what's sent, too.
    pub fn want_free_model(&self, learns: bool) -> Result<()> {
        self.done(&Request::post("kuvo/free-model", json!({ "learns": learns })))
    }

    /// Not wanted any more. `keep_install`: something else here waits for OpenCode's install, which
    /// goes on.
    pub fn drop_free_model(&self, keep_install: bool) -> Result<()> {
        self.done(&Request::delete(format!("kuvo/free-model{}", if keep_install { "?install=keep" } else { "" })))
    }

    /// Deletes a bot, as Delete Bot… does. Asked of a box it doesn't live on, it's held too.
    pub fn delete_bot(&self, bot: &str) -> Result<Outcome> {
        self.bot_outcome(Request::delete(format!("kuvo/bots/{bot}")))
    }

    fn bot_outcome(&self, request: Request) -> Result<Outcome> {
        outcome_of(&request, &self.send(&request)?)
    }

    /// A bot's sessions, the latest first.
    pub fn bot_work(&self, bot: &str) -> Result<Work> {
        self.get(&format!("kuvo/work?bot={bot}"))
    }

    /// When each bot's work last changed, now and as it changes.
    pub fn follow_work_changes(&self) -> crate::Follow<crate::follow::Followed<WorkChanged>> {
        crate::follow::follow_lines(self, "kuvo/work/events".into())
    }

    /// The box's bots followed: the list now, and again as they change (made, changed, deleted,
    /// and what each is doing: `bots.now`, its `state` too).
    pub fn follow_bots(&self) -> crate::Follow<crate::follow::Followed<BotsSaid>> {
        crate::follow::follow_lines(self, "kuvo/bots/events".into())
    }

    /// You've seen what a bot did (its conversation shown): the box reads its sessions that ended
    /// since you last did, so it's no longer done or blocked on any client (`bots.state`).
    pub fn bot_seen(&self, bot: &str, visit: Visit) -> Result<()> {
        let visit = match visit {
            Visit { arrived: None, .. } => String::new(),
            Visit { arrived: Some(came), left: None } => format!("visit={came}"),
            Visit { arrived: Some(came), left: Some(left) } => format!("visit={came}&left={left}"),
        };
        let response = self.send(&Request::post(format!("kuvo/bots/{}/seen?{visit}", crate::paths::segment(bot)), serde_json::json!({})))?;
        if !response.is_success() {
            return Err(Error::Refused(Refusal::from_answer(response.status, &response.body)));
        }
        Ok(())
    }

    /// Every session of a bot's work stopped (Stop All).
    pub fn stop_bot_work(&self, bot: &str) -> Result<()> {
        let response = self.send(&Request::post(format!("kuvo/bots/{}/stop-all", crate::paths::segment(bot)), serde_json::json!({})))?;
        if !response.is_success() {
            return Err(Error::Refused(Refusal::from_answer(response.status, &response.body)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PROTOCOL.md, "Chief": its guide as the box says it; a box from before says none, and one
    /// part a client can't read leaves the rest.
    #[test]
    fn chief_and_its_guide_read_as_the_box_says_them() {
        let said = said(&json!({
            "bots": [], "primaryBot": "bot_chief", "primaryOnboardingDone": false,
            "primaryGuide": {
                "signIn": { "words": "I need one agent to start.", "agents": [{ "account": "claude-code", "name": "Claude Code" }], "more": "More agents…" },
                "free": { "state": "coming", "now": "Installing OpenCode, which runs them", "words": "Free models need no account." },
                "comes": { "name": "a free model", "words": "Goes to a free model as soon as it’s ready" },
            }
        }));
        let primary = said.primary.expect("Chief");
        assert_eq!((primary.bot.as_str(), primary.onboarding_done), ("bot_chief", Some(false)));
        assert_eq!(primary.guide.sign_in, Some(GuideSignIn { words: "I need one agent to start.".into(), computer: None }));
        let free = primary.guide.free.expect("the free model");
        assert_eq!((free.state, free.now.as_deref(), free.label), (FreeState::Coming, Some("Installing OpenCode, which runs them"), None));
        assert_eq!(primary.guide.comes.expect("who comes").name, "a free model");
        // (A state only a newer box has: nothing is offered.)
        let newer = super::said(&json!({ "bots": [], "primaryBot": "bot_chief", "primaryGuide": { "signIn": { "words": "Hi" }, "free": { "state": "paused" } } })).primary.expect("Chief");
        assert!(newer.guide.free.is_none() && newer.guide.sign_in.is_some());
        let older = super::said(&json!({ "bots": [], "primaryBot": "bot_chief" })).primary.expect("Chief");
        assert_eq!((older.onboarding_done, older.guide), (None, Guide::default()));
        assert!(super::said(&json!({ "bots": [] })).primary.is_none());
    }

    #[test]
    fn a_black_or_white_bot_reads_and_is_sent_as_graphite_with_its_paint() {
        let read = |look: Value| serde_json::from_value::<Look>(look).unwrap().color;
        for color in ["black", "white"] {
            let told = json!({ "color": "graphite", "paint": color, "shape": "gem", "face": "wink" });
            assert_eq!(read(told.clone()), color);
            assert_eq!(super::look_json(&serde_json::from_value(told.clone()).unwrap()), told);
        }
        assert_eq!(read(json!({ "color": "graphite" })), "graphite");
        assert_eq!(read(json!({ "color": "coral", "paint": "white" })), "coral", "another colour was picked on an older Kuvo");
        let graphite = Look { color: "graphite".into(), shape: "gem".into(), face: "wink".into(), material: None };
        assert_eq!(super::look_json(&graphite)["paint"], "graphite", "picked, and not only what an older Kuvo makes of another");
    }

    #[test]
    fn whats_held_and_refused_reads_as_the_box_says_it() {
        let held: Held = serde_json::from_str(r#"{"bot":"bot_scout","box":"key_studio","computer":"studio-mini","change":{"name":"Scout II","look":{"color":"amber","shape":"gem","face":"wink"},"mood":"new"},"since":5}"#).unwrap();
        assert_eq!((held.name(), held.look().map(|look| look.color), held.delete), (Some("Scout II"), Some("amber".into()), false));
        assert_eq!((held.bot_name.as_deref(), &held.bot_look), (None, &None), "a bot no computer listed to the box: neither");
        assert_eq!(held.fields(), vec!["name", "look", "mood"], "Edit Bot's order, then what a newer box names");
        let delete: Held = serde_json::from_str(r#"{"bot":"bot_scout","box":"","computer":"old-box","delete":true,"since":5}"#).unwrap();
        assert!(delete.delete && delete.fields().is_empty());
        let refused: Refused = serde_json::from_str(r#"{"bot":"bot_scout","box":"k","computer":"studio-mini","message":"studio-mini has no personality “Dry Wit”.","at":9}"#).unwrap();
        assert_eq!(refused.message, "studio-mini has no personality “Dry Wit”.");
    }

    #[test]
    fn the_bot_list_reads_local_and_remote_replies_and_accepts_older_rows() {
        let look = json!({"color":"sky","shape":"round","face":"calm"});
        let list = said(&json!({
            "bots": [{"id":"bot_a","session":"ses_a","name":"A","look":look,"lastReply":"Here."}],
            "elsewhere": [{"id":"bot_b","lastReply":"There."},{"id":"bot_c"}]
        }));
        assert_eq!(list.bots[0].last_reply.as_deref(), Some("Here."));
        assert_eq!(list.elsewhere[0].last_reply.as_deref(), Some("There."));
        assert_eq!(list.elsewhere[1].last_reply, None);
    }

    /// PROTOCOL.md, `kuvo/bots`: what deleting a bot takes with it, the bots of your other
    /// computers, and who a held edit is for, each as the box says it.
    #[test]
    fn deletes_and_the_bots_elsewhere_read_as_the_box_says_them() {
        let look = json!({ "color": "amber", "shape": "gem", "face": "wink" });
        let deletes = json!([{ "what": "folder", "words": "Its folder goes to the Trash." }, { "what": "a newer box's", "words": "Something new.", "kept": true }, { "what": "no words" }]);
        let said = said(&json!({
            "bots": [{ "id": "bot_mira", "session": "ses_mira", "name": "Mira", "look": look, "deletes": deletes }],
            "elsewhere": [{ "id": "bot_scout", "session": "ses_scout", "name": "Scout", "look": look, "job": "Watches CI", "box": "k", "computer": "studio-mini", "kind": "mac", "deletes": deletes, "waiting": true }, { "id": "bot_wren", "session": "ses_wren", "name": "Wren", "look": "striped", "box": "k2", "computer": "lab", "kind": "machine", "deletes": [], "refused": true }, { "id": "bot_ghost", "box": "", "computer": "old-box", "waiting": true, "unlisted": true }],
            "held": [{ "bot": "bot_scout", "box": "k", "computer": "studio-mini", "name": "Scout", "look": look, "delete": true, "since": 5 }],
            "refused": [{ "bot": "bot_wren", "box": "k2", "computer": "lab", "name": "Wren", "message": "No.", "at": 9 }],
        }));
        let lines: Vec<(&str, bool)> = said.bots[0].deletes.iter().map(|line| (line.words.as_str(), line.kept)).collect();
        assert_eq!(lines, vec![("Its folder goes to the Trash.", false), ("Something new.", true)], "a line without words is left out; one of a kind this doesn't know is a line all the same");
        assert_eq!(said.elsewhere.iter().map(|bot| (bot.name.as_deref(), bot.computer.as_str(), bot.job.as_str(), bot.look.is_some(), bot.deletes.len())).collect::<Vec<_>>(), vec![(Some("Scout"), "studio-mini", "Watches CI", true, 2), (Some("Wren"), "lab", "", false, 0), (None, "old-box", "", false, 0)]);
        assert_eq!(said.elsewhere.iter().map(|bot| (bot.waiting, bot.refused, bot.unlisted)).collect::<Vec<_>>(), vec![(true, false, false), (false, true, false), (true, false, true)]);
        assert_eq!((said.held[0].bot_name.as_deref(), said.held[0].bot_look.as_ref().map(|look| look.color.as_str())), (Some("Scout"), Some("amber")));
        assert_eq!((said.refused[0].bot_name.as_deref(), &said.refused[0].bot_look), (Some("Wren"), &None));
    }

    /// PROTOCOL.md, "Held for another computer": neither is there while the box can't check its
    /// seals, and a client keeps what it last heard.
    #[test]
    fn whats_held_is_kept_while_the_box_cant_say() {
        let held = json!({ "bot": "bot_scout", "box": "k", "computer": "studio-mini", "change": { "name": "Scout" }, "since": 5 });
        let before = said(&json!({ "bots": [], "held": [held], "refused": [] }));
        assert!(!before.held_unsaid && before.held.len() == 1);
        let unsaid = said(&json!({ "bots": [] })).keeping(Some(&before));
        assert_eq!(unsaid.held, before.held, "left out: what was last heard stays");
        let there = said(&json!({ "bots": [], "held": [], "refused": [], "elsewhere": [{ "id": "bot_scout", "name": "Scout", "box": "k", "computer": "studio-mini" }], "order": ["bot_scout"] }));
        let kept = said(&json!({ "bots": [] })).keeping(Some(&there));
        assert_eq!((kept.elsewhere, kept.order), (there.elsewhere.clone(), there.order.clone()), "and the bots elsewhere with it, in their order");
        let none = said(&json!({ "bots": [], "held": [], "refused": [] })).keeping(Some(&before));
        assert!(none.held.is_empty(), "said, and empty: it went through");
    }

    #[test]
    fn a_change_sends_only_the_fields_given() {
        assert_eq!(BotChange { name: Some("Mira".into()), ..BotChange::default() }.body(), json!({ "name": "Mira" }));
        assert_eq!(BotChange { personality: Some(None), ..BotChange::default() }.body(), json!({ "personality": null }), "null: the model's own way");
        assert_eq!(BotChange { job: Some(("Ships betas".into(), String::new())), ..BotChange::default() }.body(), json!({ "job": { "line": "Ships betas", "details": "" } }));
        assert_eq!(BotChange { job_line: Some("Ships betas".into()), ..BotChange::default() }.body(), json!({ "jobLine": "Ships betas" }));
        assert_eq!(BotChange { job_details: Some(String::new()), ..BotChange::default() }.body(), json!({ "jobDetails": "" }));
        let held: Held = serde_json::from_value(json!({
            "bot": "bot_mira", "box": "k", "computer": "lab",
            "change": { "job": { "line": "Old job" }, "jobLine": "New job", "jobDetails": "" }, "since": 5
        })).unwrap();
        assert_eq!(held.fields(), vec!["job", "instructions"]);
        let model = ModelRef { provider_id: "anthropic".into(), id: "claude-opus-5-5".into(), variant: None };
        assert_eq!(BotChange { model: Some(model), ..BotChange::default() }.body(), json!({ "model": { "providerID": "anthropic", "id": "claude-opus-5-5" } }));
        assert_eq!(BotChange { effort: Some(Some("high".into())), ..BotChange::default() }.body(), json!({ "effort": "high" }));
        assert_eq!(BotChange { effort: Some(None), ..BotChange::default() }.body(), json!({ "effort": null }), "null: the model's own");
    }

    #[test]
    fn templates_and_work_leave_out_what_cant_be_read() {
        let said: Templates = serde_json::from_str(
            r#"{"templates":[{"id":"news","name":"Herald","job":"Reads the news","instructions":"…","look":{"color":"sky","shape":"round","face":"calm"},"wantsProject":false},{"id":"ci","name":"Keeper","look":"striped","personality":"preset.perfectionist","wantsProject":true},{"name":"No id"}],
                "personalities":[{"id":"preset.straight","name":"Straight Shooter","description":"Says it plainly.","custom":false}],
                "looks":{"colors":["mint"],"shapes":["bloom"],"faces":["wink"]},"startingModel":{"mac":{"providerID":"anthropic","id":"claude-opus-5-5","variant":"high"}},"projects":[{"directory":"/p/site","name":"Website"}]}"#,
        )
        .unwrap();
        assert_eq!(said.templates.len(), 2);
        assert!(said.templates[1].look.is_none() && said.templates[1].wants_project, "a look this can't read is none, not the template");
        assert_eq!(said.starting().map(|model| model.id.as_str()), Some("claude-opus-5-5"));
        let work: Work = serde_json::from_str(r#"{"bot":"bot_1","sessions":[{"session":"ses_1","title":"Fix it","folder":"/p","state":"asking","started":4,"tokens":1},{"session":"ses_2","state":"dozing"},{"title":"no id"}]}"#).unwrap();
        assert_eq!(work.sessions.iter().map(|session| session.state).collect::<Vec<_>>(), vec![WorkState::Asking, WorkState::Other]);
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all="camelCase")]
pub struct BotPage {
    pub bot: Bot,
    pub sections: Vec<PageSection>,
    /// When its job was last changed (ms), where its computer still knows.
    pub job_changed: Option<f64>,
    /// What Kuvo has it for, whatever its job says: Chief's, which its job adds to.
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PageSection {
    pub id: String,
    pub title: String,
    pub note: Option<String>,
    /// Its read failed: the error state's words (an older box says only `note`).
    #[serde(default)]
    pub failed: Option<String>,
    /// Some computers didn't answer: the quiet line naming them, over what did come.
    #[serde(default)]
    pub partial: Option<String>,
    pub empty: Option<String>,
    pub more: Option<String>,
    /// How many there are, where `more` says there are others.
    #[serde(default)]
    pub all: Option<usize>,
    pub rows: Vec<PageRow>,
    /// The others an older computer listed with them, for one that can't be asked for more.
    #[serde(default)]
    pub rest: Vec<PageRow>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PageRow {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub meta: String,
    pub old: Option<String>,
    pub label: Option<String>,
    pub action: Option<String>,
    /// A watch that waits until the person allows it: what they're asked.
    #[serde(default)]
    pub allow: Option<crate::wakes::Allow>,
}

impl BoxClient {
    pub fn bot_page(&self, id: &str) -> Result<BotPage> {
        self.bot_page_with_memory(id, None)
    }

    pub fn bot_page_with_memory(&self, id: &str, file: Option<&str>) -> Result<BotPage> {
        // (Its notes are read on their own: a computer from before that says them here, with `file`'s words.)
        let mut path = format!("kuvo/bots/{}/page?memory=apart&work=short", crate::paths::segment(id));
        if let Some(file) = file {
            path.push_str("&memoryFile=");
            path.push_str(&crate::paths::query_value(file));
        }
        let request = Request::get(path);
        let mut said: serde_json::Value = self.value(&request)?;
        // COMPAT(2027-06-22): a computer from before `work=short` lists its work whole.
        let sections = said["sections"].as_array();
        if sections.is_some_and(|sections| sections.iter().any(|section| section["id"] == "sources")) {
            let listed = sections.into_iter().flatten().find(|section| section["id"] == "sessions").map(|section| section["rows"].clone());
            kuvo_protocol::bot_page::short(&mut said, None);
            said["sections"][0]["rest"] = kuvo_protocol::bot_page::left_out(&said["sections"][0], listed.unwrap_or_default());
        }
        // COMPAT(2027-06-25): a computer from before 0.8.0-beta.104 has a row and a menu of the bots it takes work from.
        if let Some(sections) = said["sections"].as_array_mut() {
            sections.retain(|section| section["id"] != "choices");
            for rows in sections.iter_mut().filter_map(|section| section["rows"].as_array_mut()) {
                rows.retain(|row| row["kind"] != "bots");
            }
        }
        let page: BotPage = crate::client::read_value(&request, &said)?;
        if page.bot.id != id {
            return Err(Error::BadAnswer("The computer answered for another bot.".into()));
        }
        Ok(page)
    }
}
