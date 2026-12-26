//! Authorization and consent shared by fills, tools and SSH.
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::{
    Error, Hidden, How, Item, Kind, Result,
    activity::{Action, Entry},
    asks::{Answer, AskKind, Book, Decision, Question},
    helper::millis,
    identity::{Identity, Reader},
    items::{ItemVersion, one_line},
    mask,
    routes::{Local, Resident},
};

const ONCE_FOR: u64 = 30 * 60_000;
/// Said for an agent's own words where `hear` couldn't check them.
pub(super) const UNCHECKED: &str = "What it wrote isn’t shown: this computer’s vault couldn’t be read to check it for saved values.";

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Allowed {
    Own,
    Once,
    Always,
}

impl Allowed {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Once => "once",
            Self::Always => "always",
        }
    }
}

pub(super) enum UseDenied {
    Refused(String),
}

#[derive(Clone, Default)]
pub(super) struct Where {
    pub site: Option<String>,
    pub program: Option<String>,
    /// What's shown of the agent's reason, and the mark of all it wrote (`Resident::hear`).
    pub why: Option<String>,
    pub words: Option<String>,
}

/// An agent's words for the person: what may be shown of them (none where they couldn't be
/// checked), and a mark of them as they came.
pub(super) struct Heard<const N: usize> {
    pub shown: Option<[String; N]>,
    pub mark: String,
}

pub(super) struct Broker {
    pub reader: Reader,
    pub asks: Arc<Book>,
    pub account: PathBuf,
    pub home: PathBuf,
    pub machine: Option<String>,
    pub gate: Gate,
    /// Whether Settings › Permissions are the desktop app's (a Mac's box) or the computer's.
    pub desktop: bool,
    pub ledger: Arc<super::replay::Ledger>,
    once: Mutex<HashMap<(String, ItemVersion), u64>>,
    filled: Mutex<VecDeque<String>>,
    /// Marks an agent's words while the vault's own key isn't here: until this process ends.
    start_key: OnceLock<super::crypto::Key>,
}

#[derive(Clone, Copy)]
pub(super) struct Gate {
    /// The old single-field browser fill (`browser_fill` with an API key or note), offered to
    /// no agent: its conformance fixture alone turns it on. `vault_run` needs no gate.
    pub field_fill: bool,
}

impl Gate {
    fn new(home: &Path, account: &Path, os_account: &Path) -> Self {
        let real_home = os_account.join(".kuvo-code");
        let test_account_home = account.join(".kuvo-code");
        let real = located(home) == located(&real_home)
            || located(home) == located(&test_account_home)
            || located(home)
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| {
                    name.to_string_lossy()
                        .to_ascii_lowercase()
                        .starts_with("run.kuvo.code")
                });
        Self {
            field_fill: !real && std::env::var("KUVO_VAULT_AGENTS").as_deref() == Ok("1")
                && std::env::var("KUVO_TEST_VAULT_STORE").as_deref() == Ok("1")
                && super::system_key::isolated(&home.join("box/vault")),
        }
    }
}

fn located(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

impl Broker {
    pub fn new(
        home: &Path,
        bots: &Path,
        account: PathBuf,
        os_account: &Path,
        machine: Option<String>,
        desktop: bool,
    ) -> Self {
        let gate = Gate::new(home, &account, os_account);
        Self {
            gate,
            desktop,
            ledger: Arc::new(super::replay::Ledger::new(home)),
            account,
            home: home.to_owned(),
            machine,
            reader: Reader::new(home, bots),
            asks: Arc::new(Book::new(home)),
            once: Mutex::default(),
            filled: Mutex::default(),
            start_key: OnceLock::new(),
        }
    }

    fn words_mark(&self, words: &str) -> Result<String> {
        let key = match self.start_key.get() {
            Some(key) => key,
            None => {
                let key = super::crypto::random()?;
                self.start_key.get_or_init(|| key)
            }
        };
        Ok(super::asks::mark(key, words))
    }

    pub(crate) fn first_fill(&self, call: String) -> bool {
        let Ok(mut filled) = self.filled.lock() else {
            return false;
        };
        if filled.contains(&call) {
            return false;
        }
        filled.push_back(call);
        if filled.len() > 1000 {
            filled.pop_front();
        }
        true
    }

    pub fn allow_once(&self, caller: &Identity, item: &Item) {
        if let Ok(mut once) = self.once.lock() {
            let now = millis();
            once.retain(|_, until| *until >= now);
            once.insert((caller.root.clone(), item.version()), now + ONCE_FOR);
        }
    }

    pub(crate) fn has_once(&self, caller: &Identity, item: &Item, take: bool) -> bool {
        let Ok(mut once) = self.once.lock() else {
            return false;
        };
        let key = (caller.root.clone(), item.version());
        let valid = once.get(&key).is_some_and(|until| *until >= millis());
        if take || !valid {
            once.remove(&key);
        }
        valid
    }

    pub async fn question(&self, kind: AskKind, caller: &Identity) -> Question {
        Question {
            kind,
            session: (!caller.root.is_empty()).then(|| caller.root.clone()),
            caller_session: (!caller.session.is_empty()).then(|| caller.session.clone()),
            session_name: caller.name.clone(),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            bot_name: caller.bot.as_ref().map(|bot| bot.name.clone()),
            machine: self.machine.clone(),
            always: caller.group.is_none() && caller.always_for(&self.account).is_some(),
            group: caller.group.clone(),
            ..Question::default()
        }
    }

    pub async fn wait(
        &self,
        question: Question,
        cancel: &CancellationToken,
    ) -> Result<Answer> {
        self.asks.ask(question, cancel).await
    }
}

/// Where one use of an item stands before anyone is asked.
pub(super) enum Weighed {
    Allowed(Allowed),
    Refused(String),
    /// The user is asked (noted as asked).
    Ask,
}

impl Resident {
    pub(super) async fn authorize(
        self: &Arc<Self>,
        item: &Item,
        caller: &Identity,
        place: &Where,
        ask_without: bool,
        cancel: &CancellationToken,
    ) -> Result<std::result::Result<Allowed, UseDenied>> {
        match self.weigh(item, caller, place, ask_without).await? {
            Weighed::Allowed(allowed) => Ok(Ok(allowed)),
            Weighed::Refused(why) => Ok(Err(UseDenied::Refused(why))),
            Weighed::Ask => {
                let mut question = self.broker.question(AskKind::Use, caller).await;
                question.item = Some(item.id.clone());
                question.item_name = Some(item.name.clone());
                question.site = place.site.clone();
                if place.site.as_deref().is_some_and(|site| item.needs_port_approval(site)) {
                    question.always = false;
                }
                question.why = place.why.clone();
                question.words = place.words.clone();
                question.context = Some(super::asks::context(&serde_json::json!([
                    item.id, item.changed, item.revision, caller.folder, place.program, place.site
                ])));
                let answer = self.broker.wait(question, cancel).await?;
                Ok(self.settle(std::slice::from_ref(item), caller, place, answer).await?.map(|allowed| allowed[0]))
            }
        }
    }

    /// Whether `caller` may use `item` now (Pause, its grants, an Allow Once), noting a refusal
    /// or that the user is asked; nobody is asked yet.
    pub(super) async fn weigh(
        self: &Arc<Self>,
        item: &Item,
        caller: &Identity,
        place: &Where,
        ask_without: bool,
    ) -> Result<Weighed> {
        let (item_, caller_, place_) = (item.clone(), caller.clone(), place.clone());
        self.on_lane(move |resident| resident.with(|local| {
            let (item, caller, place) = (&item_, &caller_, &place_);
            if let Some(paused) = local.vault.item_paused(&item.id)?.or(local.vault.paused_for(
                caller.bot.as_ref().map(|bot| bot.id.as_str()),
                Some(&caller.root),
            )?) {
                local.note_agent(
                    Action::Refused,
                    Some(item),
                    caller,
                    place,
                    Some("paused"),
                    None,
                )?;
                return Ok(Weighed::Refused(paused));
            }
            let grants = local.vault.grants()?;
            let grant = caller.grant(item, &grants, false);
            if caller.ambiguous && grant != Some(How::Own) {
                let why = Identity::ambiguous_ssh_reason(item, &grants);
                let mut refusal = place.clone();
                refusal.why = Some(why.clone());
                local.note_agent(Action::Refused, Some(item), caller, &refusal, Some("ambiguous holder"), None)?;
                return Ok(Weighed::Refused(why));
            }
            let port = place.site.as_deref().is_some_and(|site| item.needs_port_approval(site));
            if grant == Some(How::Own) && !port {
                return Ok(Weighed::Allowed(Allowed::Own));
            }
            let once = resident.broker.has_once(caller, item, true);
            if once && !port {
                return Ok(Weighed::Allowed(Allowed::Once));
            }
            if grant.is_none() && !once && !ask_without {
                local.note_agent(
                    Action::Refused,
                    Some(item),
                    caller,
                    place,
                    Some("no grant"),
                    None,
                )?;
                return Ok(Weighed::Refused(format!(
                    "You may not use “{}”. Ask the user for it with vault_ask.",
                    item.name
                )));
            }
            local.note_agent(Action::Asked, Some(item), caller, place, None, None)?;
            Ok(Weighed::Ask)
        })).await
    }

    /// The user's `answer` to one ask about `items`: each is allowed once, or from now on
    /// (`Always`, its grant kept), or none is.
    pub(super) async fn settle(
        self: &Arc<Self>,
        items: &[Item],
        caller: &Identity,
        place: &Where,
        mut answer: Answer,
    ) -> Result<std::result::Result<Vec<Allowed>, UseDenied>> {
        if answer.decision == Decision::No {
            let (declined, caller, place, by) = (items.to_vec(), caller.clone(), place.clone(), answer.by.clone());
            self.block(move |local| declined.iter().try_for_each(|item| local.note_agent(Action::Declined, Some(item), &caller, &place, None, by.as_deref()))).await?;
            let names = items.iter().map(|item| format!("“{}”", item.name)).collect::<Vec<_>>().join(" and ");
            answer.acknowledge()?;
            return Ok(Err(UseDenied::Refused(if names.is_empty() {
                "The user didn't let it run.".into()
            } else {
                format!("The user didn't let you use {names}.")
            })));
        }
        let who = (answer.decision == Decision::Always)
            .then(|| caller.always_for(&self.broker.account)).flatten();
        let mut allowed = Vec::new();
        for item in items {
            allowed.push(if let Some(who) = who.clone() {
                let now = millis();
                let granted = Entry::agent(Action::Granted, Some(item), caller, &Where::default(),
                    Some("own"), answer.by.as_deref(), now)?;
                let entry = Entry::agent(Action::Allowed, Some(item), caller, place,
                    Some(Allowed::Always.as_str()), answer.by.as_deref(), now)?;
                self.keep_grant(&item.id, who, Some(How::Own), now, vec![granted, entry]).await?;
                // A second matching Ask may still require consent next time.
                // The client's explicit approval covers this use either way.
                let (item, caller) = (item.clone(), caller.clone());
                if self.block(move |local| Ok(caller.grant(&item, &local.vault.grants()?, false) == Some(How::Own))).await? {
                    Allowed::Always
                } else { Allowed::Once }
            } else {
                let (item, caller, place, by) = (item.clone(), caller.clone(), place.clone(), answer.by.clone());
                self.block(move |local| local.note_agent(Action::Allowed, Some(&item), &caller, &place,
                    Some(Allowed::Once.as_str()), by.as_deref())).await?;
                Allowed::Once
            });
        }
        answer.acknowledge()?;
        Ok(Ok(allowed))
    }

    /// Takes the `words` an agent wrote on a request. What's shown of them is on one line
    /// (`mask::dots_line`), with every value `caller` may have from `vault_run` as dots, since
    /// it's kept on disk and read in the bell, the chat and notices; nothing is shown where that
    /// can't be checked (the vault locked, a value that can't be read). It allows nothing, asks
    /// nobody, and says no value or reason anywhere. Never tell the agent what's shown, or whether
    /// it differs from what it wrote: that would confirm a guess of a value it has to ask for.
    pub(super) async fn hear<const N: usize>(&self, caller: &Identity, words: [String; N]) -> Result<Heard<N>> {
        let caller = caller.clone();
        self.on_lane(move |resident| {
            let given = Zeroizing::new(serde_json::to_string(&words[..]).expect("words serialize"));
            let mark = match resident.with(|local| Ok(local.vault.words_mark(&given))).ok().flatten() {
                Some(mark) => mark,
                None => resident.broker.words_mark(&given)?,
            };
            let shown = resident.with(|local| {
                local.vault.check_whole()?;
                let grants = local.vault.grants()?;
                let mut hidden = Vec::new();
                for item in local.vault.items()?.into_iter().filter(Item::for_commands) {
                    if caller.grant(&item, &grants, false).is_none() && !resident.broker.has_once(&caller, &item, false) {
                        continue;
                    }
                    for (field, value) in local.vault.values(&item.id)? {
                        if item.kind == Kind::File && field == "file" {
                            let bytes = Zeroizing::new(super::crypto::decode_base64(value.expose()));
                            hidden.extend(Hidden::file(&item.name, &bytes));
                        } else {
                            hidden.push(Hidden::new(item.name.clone(), value));
                        }
                    }
                }
                Ok(words.map(|words| mask::dots_line(words, &hidden)))
            }).ok();
            Ok(Heard { shown, mark })
        }).await
    }

    /// An agent's `why` for using an item (`hear`), on one line, and its mark.
    pub(super) async fn hear_why(&self, caller: &Identity, why: &str) -> Result<(String, String)> {
        let heard = self.hear(caller, [why.to_owned()]).await?;
        let why = heard.shown.map_or_else(|| UNCHECKED.to_owned(), |[why]| one_line(&why, 300).trim().to_owned());
        Ok((why, heard.mark))
    }

    /// Vault work: it inspects files and may wait on the Keychain or Kuvo Helper for minutes. It
    /// runs on the vault's own thread, in order (it is done under one lock anyway), never on an
    /// async worker or the capped blocking pool.
    pub(super) async fn block<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Local) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.on_lane(move |resident| resident.with(work)).await
    }

    /// The same, for work that also reads the resident (its fleet or broker).
    pub(super) async fn on_lane<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Resident) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let resident = self.me.upgrade().ok_or_else(Resident::stopped)?;
        self.lane
            .run(move || work(&resident))
            .await
            .unwrap_or_else(|_| Err(Resident::stopped()))
    }
}

impl Local {
    pub(super) fn note_agent(
        &mut self,
        what: Action,
        item: Option<&Item>,
        caller: &Identity,
        place: &Where,
        how: Option<&str>,
        by: Option<&str>,
    ) -> Result<()> {
        self.activity
            .note(Entry::agent(what, item, caller, place, how, by, millis())?)
    }
}

impl From<UseDenied> for Error {
    fn from(denied: UseDenied) -> Self {
        match denied {
            UseDenied::Refused(why) => Self::refused(403, why),
        }
    }
}
