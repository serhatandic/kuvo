//! Authorization and consent shared by fills, tools and SSH.
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{
    Error, How, Item, Result,
    activity::{Action, Entry},
    asks::{Answer, AskKind, Book, Decision, Question},
    helper::millis,
    identity::{Identity, Reader},
    routes::{Local, Resident},
};

const ONCE_FOR: u64 = 30 * 60_000;

#[derive(Clone, Copy, Serialize)]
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
    pub why: Option<String>,
}

pub(super) struct Broker {
    pub reader: Reader,
    pub asks: Arc<Book>,
    pub account: PathBuf,
    pub home: PathBuf,
    pub machine: Option<String>,
    pub gate: Gate,
    pub ledger: Arc<super::replay::Ledger>,
    once: Mutex<HashMap<(String, String), u64>>,
    filled: Mutex<VecDeque<String>>,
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
    ) -> Self {
        let gate = Gate::new(home, &account, os_account);
        Self {
            gate,
            ledger: Arc::new(super::replay::Ledger::new(home)),
            account,
            home: home.to_owned(),
            machine,
            reader: Reader::new(home, bots),
            asks: Arc::new(Book::default()),
            once: Mutex::default(),
            filled: Mutex::default(),
        }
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

    pub fn allow_once(&self, caller: &Identity, item: &str) {
        if let Ok(mut once) = self.once.lock() {
            let now = millis();
            once.retain(|_, until| *until >= now);
            once.insert((caller.root.clone(), item.into()), now + ONCE_FOR);
        }
    }

    pub(crate) fn has_once(&self, caller: &Identity, item: &str, take: bool) -> bool {
        let Ok(mut once) = self.once.lock() else {
            return false;
        };
        let key = (caller.root.clone(), item.into());
        let valid = once.get(&key).is_some_and(|until| *until >= millis());
        if take || !valid {
            once.remove(&key);
        }
        valid
    }

    pub fn question(&self, kind: AskKind, caller: &Identity) -> Question {
        Question {
            kind,
            session: (!caller.root.is_empty()).then(|| caller.root.clone()),
            caller_session: (!caller.session.is_empty()).then(|| caller.session.clone()),
            session_name: caller.name.clone(),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            bot_name: caller.bot.as_ref().map(|bot| bot.name.clone()),
            machine: self.machine.clone(),
            group: caller.group.clone(),
            always: caller.always_for(&self.account).is_some(),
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

impl Resident {
    pub(super) async fn authorize(
        self: &Arc<Self>,
        item: &Item,
        caller: &Identity,
        place: &Where,
        ask_without: bool,
        cancel: &CancellationToken,
    ) -> Result<std::result::Result<Allowed, UseDenied>> {
        let (item_, caller_, place_) = (item.clone(), caller.clone(), place.clone());
        let authorization = self.on_lane(move |resident| resident.with(|local| {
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
                return Ok(Some(Err(UseDenied::Refused(paused))));
            }
            let grants = local.vault.grants()?;
            let grant = caller.grant(item, &grants, false);
            if caller.ambiguous && grant != Some(How::Own) {
                let why = Identity::ambiguous_ssh_reason(item, &grants);
                let mut refusal = place.clone();
                refusal.why = Some(why.clone());
                local.note_agent(Action::Refused, Some(item), caller, &refusal, Some("ambiguous holder"), None)?;
                return Ok(Some(Err(UseDenied::Refused(why))));
            }
            if grant == Some(How::Own) {
                return Ok(Some(Ok(Allowed::Own)));
            }
            if resident.broker.has_once(caller, &item.id, true) {
                return Ok(Some(Ok(Allowed::Once)));
            }
            if grant.is_none() && !ask_without {
                local.note_agent(
                    Action::Refused,
                    Some(item),
                    caller,
                    place,
                    Some("no grant"),
                    None,
                )?;
                return Ok(Some(Err(UseDenied::Refused(format!(
                    "You may not use “{}”. Ask the user for it with vault_ask.",
                    item.name
                )))));
            }
            local.note_agent(Action::Asked, Some(item), caller, place, None, None)?;
            Ok(None)
        })).await?;
        if let Some(authorization) = authorization {
            return Ok(authorization);
        }

        let mut question = self.broker.question(AskKind::Use, caller);
        question.item = Some(item.id.clone());
        question.item_name = Some(item.name.clone());
        question.site = place.site.clone();
        question.why = place.why.clone();
        let answer = self.broker.wait(question, cancel).await?;
        if answer.decision == Decision::No {
            let (declined, caller, place) = (item.clone(), caller.clone(), place.clone());
            self.block(move |local| local.note_agent(Action::Declined, Some(&declined), &caller, &place, None, answer.by.as_deref())).await?;
            return Ok(Err(UseDenied::Refused(format!("The user didn't let you use “{}”.", item.name))));
        }
        let who = (answer.decision == Decision::Always)
            .then(|| caller.always_for(&self.broker.account)).flatten();
        let allowed = if let Some(who) = who {
            let now = millis();
            let granted = Entry::agent(Action::Granted, Some(item), caller, &Where::default(),
                Some("own"), answer.by.as_deref(), now)?;
            let allowed = Entry::agent(Action::Allowed, Some(item), caller, place,
                Some(Allowed::Always.as_str()), answer.by.as_deref(), now)?;
            self.keep_grant(&item.id, who, Some(How::Own), now, vec![granted, allowed]).await?;
            // A second matching Ask may still require consent next time.
            // The client's explicit approval covers this use either way.
            let (item, caller) = (item.clone(), caller.clone());
            if self.block(move |local| Ok(caller.grant(&item, &local.vault.grants()?, false) == Some(How::Own))).await? {
                Allowed::Always
            } else { Allowed::Once }
        } else {
            let (item, caller, place) = (item.clone(), caller.clone(), place.clone());
            self.block(move |local| local.note_agent(Action::Allowed, Some(&item), &caller, &place,
                Some(Allowed::Once.as_str()), answer.by.as_deref())).await?;
            Allowed::Once
        };
        Ok(Ok(allowed))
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
