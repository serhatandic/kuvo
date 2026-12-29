//! A conversation's model, as its box says (PROTOCOL.md, "A session's model", `sessions.models`),
//! the models a picker offers ("The models offered", `models.offered`), a model's efforts (its
//! variants, as the engine or the coding agents' bridge lists them, `api/model`), picking one for a
//! conversation (`api/session/<id>/model`), and starting a conversation (`kuvo/sessions`,
//! `sessions.start.empty`).
//!
//! The box decides what runs, which model a new one starts on, and what a model that can't run
//! means for a composer, in its own words (`refusal`, `choose`, `action`); a client draws the chip,
//! the picker and why Send waits from what it says.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::json;

use crate::client::BoxClient;
use crate::error::{Error, Refusal, Result};
use crate::messages::Where;
use crate::paths;
use crate::transport::Request;
use crate::typed::ModelRef;

/// An account a model needs, as the box names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
}

/// A plan whose models are under a coding agent ("ChatGPT", under Codex).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Plan {
    pub name: String,
    pub agent: String,
    pub provider: String,
}

/// What to offer doing about a model that can't run, as its box words it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Action {
    /// `signIn`, `addKey`, `install` (its account's) or `choose` (a model).
    #[serde(rename = "do")]
    pub kind: String,
    /// A button's words ("Sign In", "Choose a Model").
    pub label: String,
    /// What it does ("Sign in to Anthropic").
    pub help: String,
}

/// What a session's box says of its model, and what that means for a composer, decided and worded
/// by the box (`models.readiness`): a client draws `refusal`, `choose` and `action` as they are.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelState {
    #[serde(default)]
    pub provider: Option<String>,
    /// The model it runs on (its own, else the engine's default); none when there's none to run on.
    pub model: Option<ModelRef>,
    /// The agent's effective thinking level when the selection is implicit.
    #[serde(default, rename = "effectiveEffort")]
    pub effective_effort: Option<String>,
    /// As its provider or coding agent lists it.
    #[serde(default)]
    pub name: Option<String>,
    /// Whether it can run here now.
    pub runs: bool,
    /// What it needs, when it can't: `model`, `signIn`, `key`, `install`, `gone`.
    #[serde(default)]
    pub missing: Option<String>,
    #[serde(default)]
    pub account: Option<Account>,
    #[serde(default)]
    pub plan: Option<Plan>,
    /// Why a message on it can't go, and what to do, in the box's words; none where one can go.
    #[serde(default)]
    pub refusal: Option<String>,
    /// The chip says "Choose a Model" and Send waits for one (a model gone, or none to run on).
    #[serde(default)]
    pub choose: bool,
    /// What to offer doing about it (none for one a newer box words otherwise: the rest stands).
    #[serde(default, deserialize_with = "lenient")]
    pub action: Option<Action>,
    /// Its agent picks it (a coding agent's subagent): the chip names it and offers no choice.
    #[serde(default)]
    pub fixed: bool,
    /// The sign-in it waits for: only once its box has read that account since it started.
    #[serde(default, deserialize_with = "lenient")]
    pub needs: Option<Needs>,
}

/// A sign-in a conversation or a model waits for, as its box says it (`sign-in.waits`). Left out,
/// nothing is missing, or it isn't known.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Needs {
    /// What Sign In does first: `signIn`, `key`, or `install` (its agent isn't there yet).
    pub first: String,
    /// `never` signed in there, or its sign-in has `ended`.
    pub why: String,
    pub account: NeedsAccount,
    pub side: Side,
    /// The bar's sentence, with `{computer}` where the computer's name goes.
    pub words: String,
}

/// The account to sign in to: its `id` is what a sign-in is started with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeedsAccount {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

impl Needs {
    /// Its sentence, for the computer called `name`.
    pub fn words_on(&self, name: &str) -> String {
        self.words.replace("{computer}", name)
    }
}

impl NeedsAccount {
    /// Its name beside its agent's: "Work" of "Claude Code · Work".
    pub fn short(&self) -> &str {
        self.short_name.as_deref().filter(|short| !short.is_empty()).unwrap_or(&self.name)
    }

    /// Its agent's (or its provider's) own name, without the account's.
    pub fn program(&self) -> &str {
        self.name.strip_suffix(self.short()).map(|name| name.trim_end_matches([' ', '·'])).filter(|name| !name.is_empty()).unwrap_or(&self.name)
    }
}

/// An agent you use on another computer that isn't signed in here, with its models' names
/// (`models.offered.toSignIn`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ToSignIn {
    pub needs: Needs,
    pub models: Vec<OfferedModel>,
}

/// What a new conversation starts on here once signed in (`models.offered.startsOn`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StartsOn {
    pub model: ModelRef,
    pub needs: Needs,
}

/// Something as the box says it; one this client can't read is none, never the whole answer lost.
pub(crate) fn lenient<'de, T: serde::de::DeserializeOwned, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

impl ModelState {
    /// As without the box's word on it (a model just picked, or one it can't say about now): it
    /// runs, as far as this client says, with no refusal of its own.
    pub fn unsaid(&mut self) {
        self.runs = true;
        self.effective_effort = None;
        self.missing = None;
        self.account = None;
        self.plan = None;
        self.refusal = None;
        self.choose = false;
        self.action = None;
        self.needs = None;
    }
}

/// Where a conversation on a model runs: the box's engine, or its coding agents' bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Engine,
    Agents,
}

impl Side {
    /// The side a conversation in `place` is on.
    pub fn of(place: Where) -> Side {
        match place {
            Where::Engine => Side::Engine,
            Where::Agents => Side::Agents,
        }
    }
}

/// A model a picker offers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OfferedModel {
    #[serde(rename = "providerID")]
    pub provider_id: String,
    pub id: String,
    pub name: String,
    /// Where a conversation on it runs: a conversation is put on one of its own side's in place,
    /// and goes to another side's as a new session (`models.offered.sides`, which the gate needs).
    pub side: Side,
    /// Its efforts (variants), as its side lists them.
    pub efforts: Vec<String>,
    /// Other ids a conversation may name it by (Claude Code's `default`).
    pub aliases: Vec<String>,
    /// Its provider is retiring it: a picker leaves it out.
    #[serde(default)]
    pub retiring: bool,
    /// Its agent keeps it out of its picker: a picker leaves it out.
    #[serde(default)]
    pub hidden: bool,
    /// It needs no account (OpenCode Zen's free models, a local one's), as the box says
    /// (`models.offered.free`): left out, it needs one.
    #[serde(default)]
    pub free: bool,
    /// The speeds it runs at besides Standard, as its agent offers them (Codex's Fast), from a
    /// box with `models.speed`; none where it has none.
    #[serde(default)]
    pub speeds: Vec<Speed>,
}

/// A speed a model runs at besides Standard (`models.offered.models[].speeds`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Speed {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

impl OfferedModel {
    pub fn reference(&self) -> ModelRef {
        ModelRef { provider_id: self.provider_id.clone(), id: self.id.clone(), variant: None }
    }

    /// Whether a picker shows it.
    pub fn is_offered(&self) -> bool {
        !self.retiring && !self.hidden
    }

    /// Whether it's `model`: the same provider, and its id or one it's known by.
    pub fn is(&self, model: &ModelRef) -> bool {
        self.provider_id == model.provider_id && (self.id == model.id || self.aliases.contains(&model.id))
    }
}

/// Whether each side of the box could say its models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct Known {
    #[serde(default)]
    pub engine: bool,
    #[serde(default)]
    pub agents: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unavailable {
    pub id: String,
    /// Why its models are only its usual aliases (none from a box before this state): a state
    /// code the app words.
    #[serde(default)]
    pub state: Option<String>,
}

/// A group on the provider strip and this provider's heading within it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProviderGroup {
    pub id: String,
    pub name: String,
    pub heading: String,
}

/// A provider of the models offered, named as its side names it (`models.offered.providers`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub group: Option<ProviderGroup>,
    /// Its account's own label (a coding agent's second sign-in, "Work").
    #[serde(default)]
    pub label: Option<String>,
    /// Which of your accounts with a coding agent it is (`models.offered.accounts`).
    #[serde(default)]
    pub account: Option<ProviderAccount>,
    /// The speed picked for it on this box (`models.speed`; none: Standard).
    #[serde(default)]
    pub speed: Option<String>,
}

impl Provider {
    /// As a picker says it: the box's name, whole. (A box before `models.offered.accounts`' names
    /// named a coding agent's added account by its agent alone, its label apart: with it.)
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    pub fn named(&self) -> String {
        match &self.label {
            Some(label) if !self.name.contains(label.as_str()) => format!("{} · {label}", self.name),
            _ => self.name.clone(),
        }
    }
}

/// A coding agent's account, as the box names it for a picker (`models.offered.accounts`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccount {
    /// Its agent (`claude`).
    pub agent: String,
    /// `default` for the agent's own sign-in, else the one you added's.
    pub id: String,
    /// Its agent's name ("Claude Code").
    pub agent_name: String,
    /// The account's whole name to show, as the box names it: its agent, its plan as read now,
    /// and whose ("Claude Code · Ultra · sam@example.com"). Drawn as it is.
    pub name: String,
    /// The same name without its agent, for where the agent is already shown ("Ultra ·
    /// sam@example.com"). An older box names none: `name` stands.
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    #[serde(default)]
    pub short_name: Option<String>,
    /// Its plan ("Max"), only where the box read it anew; already in `name`.
    #[serde(default)]
    pub plan: Option<String>,
}

/// A starred model: its provider and id (`models.starred`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, serde::Serialize)]
pub struct Starred {
    #[serde(rename = "providerID")]
    pub provider_id: String,
    pub id: String,
}

/// The models offered, in the order a picker draws them, and the one a new session starts on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Offered {
    #[serde(default)]
    pub scoped: bool,
    #[serde(default)]
    pub note: Option<String>,
    pub models: Vec<OfferedModel>,
    /// Each provider's name.
    #[serde(default)]
    pub providers: Vec<Provider>,
    /// Your starred models, in the order starred, as the box keeps them for every client; `None`
    /// from a box that keeps none (before `models.starred`): stars can't be kept there.
    #[serde(default)]
    pub starred: Option<Vec<Starred>>,
    #[serde(default)]
    pub known: Known,
    /// The coding agents' accounts whose list isn't all they run yet: one of theirs not listed
    /// may still run.
    #[serde(default)]
    pub listing: Vec<String>,
    #[serde(default)]
    pub unavailable: Vec<Unavailable>,
    #[serde(default)]
    pub generations: std::collections::HashMap<String, String>,
    /// The model a new session starts on (`None` left out: the box couldn't say; `Some(None)`:
    /// nothing runs there).
    #[serde(default, deserialize_with = "present")]
    pub starting: Option<Option<ModelRef>>,
    #[serde(default, rename = "startChoice")]
    pub start_choice: Option<StartChoice>,
    /// The agents to sign in to here first, with the models they'd bring.
    #[serde(default, rename = "toSignIn")]
    pub to_sign_in: Vec<ToSignIn>,
    #[serde(default, rename = "startsOn", deserialize_with = "lenient")]
    pub starts_on: Option<StartsOn>,
    /// No agent is signed in here, and you use none anywhere.
    #[serde(default)]
    pub nobody: bool,
    /// Names `to_sign_in` as it is now: said back, an unchanged list isn't sent again.
    #[serde(default, rename = "signInsRevision")]
    pub sign_ins_revision: Option<String>,
    #[serde(default, rename = "signInsUnchanged")]
    pub sign_ins_unchanged: bool,
    /// Whether those to sign in to were asked for: without that, having none says nothing.
    #[serde(skip)]
    pub with_sign_ins: bool,
}

/// What the models are offered for.
#[derive(Debug, Clone, Copy, Default)]
pub struct OfferedFor<'a> {
    /// The model picked last on this client.
    pub wanted: Option<&'a ModelRef>,
    pub folder: Option<&'a str>,
    pub session: Option<&'a str>,
    /// The conversation a side chat is about to start beside.
    pub side: Option<&'a str>,
    /// The catalog is read again there.
    pub refresh: bool,
    /// Those that wait for a sign-in too, and what a new one starts on without any that run.
    pub sign_ins: bool,
}

/// The lists of models to sign in to that a box last sent, each with its revision, by what they
/// were offered for.
#[derive(Default)]
pub(crate) struct SignInLists(std::sync::Mutex<std::collections::VecDeque<(String, String, Vec<ToSignIn>)>>);

impl SignInLists {
    const MOST: usize = 4;

    fn of(&self, scope: &str) -> Option<(String, Vec<ToSignIn>)> {
        self.0.lock().unwrap().iter().find(|(of, ..)| of == scope).map(|(_, revision, list)| (revision.clone(), list.clone()))
    }

    fn keep(&self, scope: String, revision: String, list: Vec<ToSignIn>) {
        let mut lists = self.0.lock().unwrap();
        lists.retain(|(of, ..)| *of != scope);
        lists.push_front((scope, revision, list));
        lists.truncate(Self::MOST);
    }
}

impl Offered {
    /// Those to sign in to as `before` had them, less those signed in to since: this answer wasn't
    /// asked for them.
    pub fn keep_sign_ins_of(&mut self, before: &Offered) {
        if before.with_sign_ins && !self.with_sign_ins {
            let to_sign_in = before.to_sign_in.iter().filter(|to| !self.runs_on(&to.needs.account.id)).cloned().collect();
            (self.to_sign_in, self.sign_ins_revision, self.with_sign_ins) = (to_sign_in, before.sign_ins_revision.clone(), true);
        }
    }

    /// Whether models of the account `id` run here, beyond the free ones that need none.
    fn runs_on(&self, id: &str) -> bool {
        self.models.iter().any(|model| !model.free && model.provider_id == id)
    }

    /// Whether an account that ran in `before` is neither among those that run now nor among those
    /// to sign in to: its sign-in ended, and what it needs is to be asked for.
    pub fn lost_one_of(&self, before: &Offered) -> bool {
        self.is_whole() && before.models.iter().any(|model| !model.free && !self.runs_on(&model.provider_id) && !self.to_sign_in.iter().any(|to| to.needs.account.id == model.provider_id))
    }

    /// Every model to pick: those that run here, then those that wait for a sign-in first.
    pub fn pickable(&self) -> impl Iterator<Item = &OfferedModel> {
        self.models.iter().chain(self.waiting().map(|(_, model)| model))
    }

    /// The models that wait for a sign-in first, each with the place of its own in `to_sign_in`.
    pub fn waiting(&self) -> impl Iterator<Item = (usize, &OfferedModel)> {
        self.to_sign_in.iter().enumerate().flat_map(|(at, to)| to.models.iter().map(move |model| (at, model))).filter(|(_, model)| !self.models.iter().any(|runs| runs.is(&model.reference())))
    }

    /// The sign-in `model` waits for here, where it's one of an agent not signed in.
    pub fn needs_of(&self, model: &ModelRef) -> Option<&Needs> {
        let runs = self.models.iter().any(|offered| offered.is(model));
        self.to_sign_in.iter().filter(|_| !runs).find(|to| to.models.iter().any(|offered| offered.is(model))).map(|to| &to.needs)
            .or_else(|| self.starts_on.as_ref().filter(|starts| !runs && starts.model.provider_id == model.provider_id && starts.model.id == model.id).map(|starts| &starts.needs))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StartChoice {
    pub label: String,
    pub refusal: String,
}

pub const MODEL_START_CHOICE: &str = "models.offered.choice";
pub const MODEL_DEFAULTS: &str = "models.offered.defaults";

impl Offered {
    /// Whether both sides could say their models.
    pub fn is_whole(&self) -> bool {
        self.known.engine && self.known.agents && self.unavailable.is_empty()
    }

    /// Coding-agent accounts whose models are only their usual aliases yet, with why (a state
    /// code the app words).
    pub fn catalog_states(&self) -> Vec<(String, String)> {
        self.unavailable
            .iter()
            .filter_map(|row| Some((row.id.clone(), row.state.clone()?)))
            .collect()
    }
}

fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<Option<ModelRef>>, D::Error> {
    Option::<ModelRef>::deserialize(deserializer).map(Some)
}

/// Where a new conversation goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartIn {
    /// A project, by its folder (or its name) on the box.
    Project(String),
    /// A project of another computer's, put on the one it runs on as it starts.
    Placed(Placed),
    /// A chat, in no project.
    Chat,
    /// A side chat beside the conversation with this id: in its folder, on its box (`side`).
    Side(String),
}

/// A project to put on the computer a new conversation runs on, from the one it's on
/// (`projects.startable`): `from` by its key, `source` its folder there, and `remote` as it's listed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Placed {
    pub from: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

/// How a new conversation starts, as its composer picked: in a worktree of its own, and in which mode
/// (none: this computer's default).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartHow {
    pub worktree: bool,
    pub approval: Option<crate::approval::Approval>,
    /// The computer picked in Runs on, by its key, where it isn't this box's own: the start goes to
    /// that computer's box, and says so, so a start sent to the wrong one is turned down there.
    pub computer: Option<String>,
}

/// Where a new session or bot can run, as the nearest box says it (`kuvo/setup/runs-on/events`,
/// PROTOCOL.md "Setup-wide list topics"): this computer first, then your others, each away one
/// still listed with when it was last seen.
pub const RUNS_ON_ROUTE: &str = "kuvo/setup/runs-on/events";

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct RunsOn {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub computers: Vec<RunsOnComputer>,
}

/// A computer, by its key and name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NamedComputer {
    pub id: String,
    pub name: String,
}

/// One computer Runs on lists.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RunsOnComputer {
    pub computer: NamedComputer,
    /// The box that said it: this computer.
    #[serde(default)]
    pub here: bool,
    /// It isn't answering now: shown, and not picked.
    #[serde(default)]
    pub away: bool,
    #[serde(default, rename = "lastSeen")]
    pub last_seen: Option<f64>,
    #[serde(default)]
    pub updating: bool,
}

impl BoxClient {
    /// Follows Runs on, as the box says it and again as it changes (on the line).
    pub fn follow_runs_on(&self) -> crate::follow::Follow<crate::follow::Followed<RunsOn>> {
        crate::follow::follow_lines(self, RUNS_ON_ROUTE.into())
    }

    /// Runs on, read once (a stand-in's: its events route answers its state and ends).
    #[cfg(feature = "stand-in")]
    pub fn runs_on_at_once(&self) -> Result<RunsOn> {
        let response = self.send(&Request::get(RUNS_ON_ROUTE))?;
        if !response.is_success() {
            return Err(Error::Refused(Refusal::from_answer(response.status, &response.body)));
        }
        let text = String::from_utf8_lossy(&response.body);
        serde_json::from_str(text.lines().next().unwrap_or("{}")).map_err(|_| Error::Unreadable)
    }
}

/// What a new conversation is, as the box made it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Started {
    pub session: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    /// Its project's folder; none for a chat.
    #[serde(default)]
    pub project: Option<String>,
}

impl BoxClient {
    /// What `sessions`' box says of each one's model (at most 200 at once); a session it can't say
    /// about yet is left out.
    pub fn session_models(&self, sessions: &[&str]) -> Result<HashMap<String, ModelState>> {
        #[derive(Deserialize)]
        struct Told {
            sessions: HashMap<String, ModelState>,
        }
        let mut all = HashMap::new();
        for batch in sessions.chunks(200) {
            let list = batch.iter().map(|session| paths::query_value(session)).collect::<Vec<_>>().join(",");
            let told: Told = self.get(&format!("kuvo/sessions/models?sessions={list}"))?;
            all.extend(told.sessions);
        }
        Ok(all)
    }

    /// The selected model recorded on a session's header, even when its catalog/readiness
    /// cannot be read (the readiness row is left out then). It says what was picked, not that
    /// the model can run.
    pub fn session_model_reference(&self, session: &str, place: Where) -> Result<Option<ModelRef>> {
        let page: serde_json::Value = self.get(&place.session_route(session, ""))?;
        Ok(page.get("data").unwrap_or(&page).get("model")
            .and_then(|model| serde_json::from_value(model.clone()).ok()))
    }

    /// The models a picker offers here, and the one a new session starts on for `wanted` (the
    /// model picked last on this client), in `folder` (a project's or a conversation's: what its
    /// own settings add is offered there too, `models.offered.folder`).
    pub fn offered_models(&self, wanted: Option<&ModelRef>, folder: Option<&str>) -> Result<Offered> {
        self.offered_models_for_session(wanted, folder, None)
    }

    /// The box decides which models this conversation can use.
    pub fn offered_models_for_session(&self, wanted: Option<&ModelRef>, folder: Option<&str>, session: Option<&str>) -> Result<Offered> {
        self.models_offered(OfferedFor { wanted, folder, session, ..Default::default() })
    }

    /// Models the box offers for its default and subagent settings.
    pub fn models_for_defaults(&self, refresh: bool) -> Result<Offered> {
        let route = if refresh { "kuvo/models/offered?for=defaults&refresh=1" } else { "kuvo/models/offered?for=defaults" };
        let catalog = self.offered_answer(route)?;
        if !catalog.scoped {
            return Err(crate::Error::Unreadable);
        }
        Ok(catalog)
    }

    /// The models offered for `asked`: for a side chat about to start, what it can be on in its
    /// conversation's folder, starting on that one's model, as its box says.
    pub fn models_offered(&self, asked: OfferedFor) -> Result<Offered> {
        let mut scope = Vec::new();
        if let Some(side) = asked.side {
            scope.push(format!("side={}", paths::query_value(side)));
        }
        if let Some(session) = asked.session {
            scope.push(format!("session={}", paths::query_value(session)));
        }
        if let Some(folder) = asked.folder.filter(|folder| !folder.is_empty()) {
            scope.push(format!("folder={}", paths::query_value(folder)));
        }
        let scope = scope.join("&");
        let sign_ins = asked.sign_ins && self.advertised(crate::accounts::SIGN_IN_WAITS);
        let known = sign_ins.then(|| self.sign_in_lists.of(&scope)).flatten();
        let mut query = Vec::new();
        if asked.refresh {
            query.push("refresh=1".to_owned());
        }
        if sign_ins {
            query.push("signIns=1".to_owned());
        }
        if let Some((revision, _)) = &known {
            query.push(format!("signInsRevision={}", paths::query_value(revision)));
        }
        if !scope.is_empty() {
            query.push(scope.clone());
        }
        if let Some(wanted) = asked.wanted {
            query.push(format!("provider={}&model={}", paths::query_value(&wanted.provider_id), paths::query_value(&wanted.id)));
            if let Some(variant) = &wanted.variant {
                query.push(format!("variant={}", paths::query_value(variant)));
            }
        }
        let path = if query.is_empty() { "kuvo/models/offered".to_owned() } else { format!("kuvo/models/offered?{}", query.join("&")) };
        let mut offered = self.offered_answer(&path)?;
        offered.with_sign_ins = sign_ins;
        if std::mem::take(&mut offered.sign_ins_unchanged) {
            let Some((_, list)) = known.filter(|(revision, _)| offered.sign_ins_revision.as_ref() == Some(revision)) else { return Err(crate::Error::Unreadable) };
            offered.to_sign_in = list;
        } else if let Some(revision) = offered.sign_ins_revision.clone().filter(|_| sign_ins) {
            self.sign_in_lists.keep(scope, revision, offered.to_sign_in.clone());
        }
        Ok(offered)
    }

    fn offered_answer(&self, path: &str) -> Result<Offered> {
        let answer: Offered = self.get(path)?;
        if answer.starting == Some(None) && answer.start_choice.is_none() && self.advertised(MODEL_START_CHOICE) {
            return Err(crate::Error::Unreadable);
        }
        Ok(answer)
    }

    /// Stars `model` or takes its star away (`kuvo/models/starred`): your starred models now.
    pub fn set_starred(&self, model: &Starred, starred: bool) -> Result<Vec<Starred>> {
        #[derive(Deserialize)]
        struct Told {
            starred: Vec<Starred>,
        }
        let body = json!({ "providerID": model.provider_id, "id": model.id, "starred": starred });
        let told: Told = self.value(&Request::post("kuvo/models/starred", body))?;
        Ok(told.starred)
    }

    /// Picks the speed `provider`'s models run at on this box (`kuvo/models/speed`; `None`:
    /// Standard): the speed now, as the box keeps it.
    pub fn set_speed(&self, provider: &str, speed: Option<&str>) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Told {
            #[serde(default)]
            speed: Option<String>,
        }
        let told: Told = self.value(&Request::post("kuvo/models/speed", json!({ "providerID": provider, "speed": speed })))?;
        Ok(told.speed)
    }

    /// Puts `session` on `model` (with its effort as `variant`), from its next step.
    pub fn select_model(&self, session: &str, place: Where, model: &ModelRef) -> Result<()> {
        let body = json!({ "model": model });
        let response = self.send(&Request::post(place.session_route(session, "/model"), body))?;
        if response.is_success() { Ok(()) } else { Err(Error::Refused(Refusal::from_answer(response.status, &response.body))) }
    }

    /// Stops `session`'s run (`kuvo/sessions/<id>/stop`, `queue`): the box holds and pauses what
    /// waits to go, then stops the run, taking with it `on_their_way`, messages this client sent
    /// that may not have reached it yet (`queue.stop.arriving`): none waits here for them. `turn`,
    /// the one that was on screen: a newer one begun by the time this arrives goes on
    /// (`queue.stop.turn`; a box from before stops whatever runs). None stops whatever runs.
    pub fn stop_session(&self, session: &str, turn: Option<&str>, on_their_way: &[String]) -> Result<()> {
        // (Those waiting to be sent again that never got there don't go after it.)
        self.transport().take_back(on_their_way);
        let mut body = json!({ "items": on_their_way });
        if let Some(turn) = turn {
            body["turn"] = json!(turn);
        }
        let response = self.send(&Request::post(format!("kuvo/sessions/{}/stop", paths::segment(session)), body))?;
        if response.is_success() { Ok(()) } else { Err(Error::Refused(Refusal::from_answer(response.status, &response.body))) }
    }

    /// Starts an empty conversation (`sessions.start.empty`) in `place`, on `model` where one's
    /// named, for the user's own first message: as `how` says, in a worktree of its own (a
    /// project's: the box makes it, on a branch of its own) and in the mode picked.
    pub fn start_session(&self, place: &StartIn, model: Option<&ModelRef>, how: &StartHow) -> Result<Started> {
        let mut body = match place {
            StartIn::Project(project) => json!({ "project": project }),
            StartIn::Placed(placed) => json!({ "project": placed }),
            StartIn::Chat => json!({ "chat": true }),
            StartIn::Side(main) => json!({ "side": main }),
        };
        if let Some(model) = model {
            body["model"] = json!(model);
        }
        if how.worktree && matches!(place, StartIn::Project(_)) {
            body["worktree"] = json!(true);
        }
        if let Some(approval) = &how.approval {
            body["approval"] = json!(approval.name());
        }
        if let Some(computer) = &how.computer {
            body["computer"] = json!(computer);
        }
        // (Before anything of it is read there.)
        self.up()?;
        // (Without its agent signed in there, it starts too: what's sent to it waits.)
        if self.has_feature(crate::accounts::SIGN_IN_WAITS)? {
            body["waits"] = json!(true);
        }
        self.value(&Request::post("kuvo/sessions", body))
    }
}

/// An effort's name as a chip shows it ("xhigh" → "Extra"), by the box's own rule.
pub use crate::bot_words::{effort_beside, effort_title};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn state(value: Value) -> ModelState {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn an_action_this_client_cant_read_leaves_the_rest() {
        let said = state(json!({ "model": null, "runs": false, "missing": "model", "refusal": "Choose a model to send it.", "choose": true, "action": { "do": "choose" } }));
        assert_eq!((said.refusal.as_deref(), said.choose, said.action), (Some("Choose a model to send it."), true, None));
    }

    #[test]
    fn what_the_box_didnt_say_is_drawn_as_running() {
        let mut gone = state(json!({ "model": { "providerID": "openai", "id": "gpt-4" }, "runs": false, "missing": "gone", "refusal": "gpt-4 is no longer available: choose another model.", "choose": true, "action": { "do": "choose", "label": "Choose a Model", "help": "Choose another model" } }));
        assert!(gone.choose);
        gone.unsaid();
        assert_eq!((gone.runs, gone.choose, gone.refusal, gone.action), (true, false, None, None));
    }

    #[test]
    fn offered_reads_whether_the_box_said_where_new_ones_start() {
        let said: Offered = serde_json::from_value(json!({ "models": [], "known": { "engine": true, "agents": true }, "starting": null })).unwrap();
        assert_eq!(said.starting, Some(None));
        let unsaid: Offered = serde_json::from_value(json!({ "models": [], "known": { "engine": false, "agents": true } })).unwrap();
        assert_eq!(unsaid.starting, None);
    }

    #[test]
    fn an_account_to_sign_in_to_is_named_with_and_without_its_agent() {
        let named = |name: &str, short: Option<&str>| {
            let account = NeedsAccount { id: "x".into(), name: name.into(), short_name: short.map(Into::into), label: None };
            (account.program().to_owned(), account.short().to_owned())
        };
        assert_eq!(named("Claude Code · Work", Some("Work")), ("Claude Code".into(), "Work".into()));
        assert_eq!(named("Codex", Some("Codex")), ("Codex".into(), "Codex".into()));
        assert_eq!(named("Codex", None), ("Codex".into(), "Codex".into()));
    }

    /// Read again without them, those to sign in to stay, but for one signed in to meanwhile.
    #[test]
    fn an_account_signed_in_to_is_no_longer_one_to_sign_in_to() {
        let model = |provider: &str, free: bool| json!({ "providerID": provider, "id": "m", "name": "M", "side": "agents", "efforts": [], "aliases": [], "free": free });
        let waits = |provider: &str| json!({ "needs": { "first": "signIn", "why": "never", "account": { "id": provider, "name": provider }, "side": "agents", "words": "" }, "models": [model(provider, false)] });
        let known = json!({ "engine": true, "agents": true });
        let read = |models: Value, waits: Value| serde_json::from_value::<Offered>(json!({ "models": models, "toSignIn": waits, "known": known })).unwrap();
        let mut before = read(json!([model("grok", false)]), json!([waits("codex"), waits("zen")]));
        before.with_sign_ins = true;
        let ids = |offered: &Offered| offered.to_sign_in.iter().map(|to| to.needs.account.id.clone()).collect::<Vec<_>>();
        let mut after = read(json!([model("grok", false), model("codex", false), model("zen", true)]), json!([]));
        assert!(!after.lost_one_of(&before));
        after.keep_sign_ins_of(&before);
        assert_eq!(ids(&after), ["zen"], "its free models run without it");
        // One signed out meanwhile is to be asked for.
        assert!(read(json!([]), json!([])).lost_one_of(&before));
        assert!(!read(json!([]), json!([waits("grok")])).lost_one_of(&before));
    }

    #[test]
    fn efforts_are_titled_as_every_client_titles_them() {
        assert_eq!(["low", "xhigh", "max", "none", "medium"].map(effort_title), ["Low", "Extra", "Max", "Off", "Medium"]);
    }
}
