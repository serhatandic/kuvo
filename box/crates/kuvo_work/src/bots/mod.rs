//! This box's bots (PROTOCOL.md, "Per area"): listed with what each is doing now, and followed.

mod added;
mod by_agents;
mod edit;
mod first_work;
pub(crate) use edit::{deleting, deleting_sessions};
pub mod elsewhere;
mod held;
mod import;
pub mod here;
pub mod job;
pub mod kit;
pub mod list;
mod make;
mod memory;
mod model_follow;
mod model_names;
mod describe;
mod primary;
pub(crate) use primary::is_primary;
pub mod move_port;
pub mod now;
pub mod own_keys;
mod order;
mod pins;
pub(crate) mod reach;
mod replies;
mod routes;
pub mod seen;
pub mod setup;
pub(crate) mod tell;

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use kuvo_engine::{Engine, LocalSessions};
use kuvo_peers::setup_lists::Reader;
use kuvo_server::Registry;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::{approval::Approvals, wakes::Wakes};
use kit::Kit;
use list::{FolderGoes, Place};
use now::{Rest, Told};
use setup::{Setup, ZoneFiles};

/// What these routes answer whole.
pub const FEATURES: &[&str] = &["bots.describe", "bots.import", "bots.import.reminders", "bots.elsewhere", "bots.held", "bots.job-base", "bots.make", "bots.make.job", "bots.make.unnamed", "bots.memory", "bots.memory.remove", "bots.page", pins::FEATURE, "bots.primary", "bots.primary.dismiss", "bots.state"];

/// What's said while a bot runs with the coding agents, whose bridge isn't in this box yet.
pub const AGENTS_DOWN: &str = "The coding agents are restarting. This takes a few seconds.";

/// What a bot's routes answer (404) for a bot that isn't on this computer: one deleted, moved away,
/// or never here. Every such answer says this; clients show it as it's said.
pub const BOT_GONE: &str = "That bot isn’t there any more.";

/// This computer's bots.
#[derive(Clone)]
pub struct Bots {
    inner: Arc<Inner>,
}

type GroupCleanup =
    Arc<dyn Fn(String) -> futures_util::future::BoxFuture<'static, bool> + Send + Sync>;

struct Inner {
    home: PathBuf,
    account: PathBuf,
    is_mac: bool,
    bots: PathBuf,
    run: PathBuf,
    engine: Engine,
    setup: Arc<dyn Setup>,
    approvals: Approvals,
    conversations: crate::approval::ApprovalService,
    requests: make::SharedRequests,
    /// The names given to bots being made without one, until each is listed under it.
    naming: Mutex<std::collections::HashSet<String>>,
    telling: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    wakes: Wakes,
    peers: Reader,
    sessions: LocalSessions,
    machine: Option<String>,
    computer: String,
    goes: FolderGoes,
    told: Mutex<Told>,
    replies: replies::Replies,
    changes: watch::Sender<u64>,
    held: held::State,
    model_names: model_names::State,
    group_cleanup: std::sync::OnceLock<GroupCleanup>,
    /// This computer's vault: an imported bot's keys tick off as they're added.
    vault: std::sync::OnceLock<Arc<kuvo_services::vault::Resident>>,
    /// What agents propose here: a deleted bot's goes with it.
    proposals: std::sync::OnceLock<kuvo_services::proposals::Proposals>,
    /// This computer's bell: told once when an import finishes while the user is elsewhere.
    notices: std::sync::OnceLock<crate::notices::Notices>,
    /// The sign-ins under way here, for Chief's getting-started checklist.
    signing_in: std::sync::OnceLock<crate::accounts::SigningIn>,
    /// Work to run once the bell is set (a finished import whose notice a restart lost).
    after_notices: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// Where the bots live and how this computer is named.
pub struct Setting {
    pub home: PathBuf,
    /// Your own folder (`~`), as a bot's trash folder is written for you.
    pub account: PathBuf,
    pub name: String,
    pub is_mac: bool,
}

impl Bots {
    pub fn new(
        setting: Setting,
        wakes: Wakes,
        peers: Reader,
        sessions: LocalSessions,
        engine: Engine,
        setup: Arc<dyn Setup>,
    ) -> Self {
        let Setting {
            home,
            account,
            name,
            is_mac,
        } = setting;
        if let Err(error) = here::retire_backup_fixture(&home) {
            eprintln!("Kuvo could not move a backup test folder to trash: {error}");
        }
        let here = if is_mac { "this Mac" } else { "this machine" };
        let computer = if name.is_empty() {
            here.to_owned()
        } else {
            name.clone()
        };
        Self {
            inner: Arc::new(Inner {
                is_mac,
                engine: engine.clone(),
                setup,
                approvals: Approvals::new(&home, is_mac),
                conversations: crate::approval::ApprovalService::new(
                    Approvals::new(&home, is_mac),
                    engine.clone(),
                    home.join("bots"),
                    sessions.clone(),
                ),
                requests: Arc::default(),
                telling: Mutex::default(),
                bots: home.join("bots"),
                run: home.join("run"),
                goes: FolderGoes::of(&home, &account),
                account,
                machine: (!is_mac && !name.is_empty()).then_some(name),
                computer,
                wakes,
                peers,
                sessions,
                naming: Mutex::default(),
                told: Mutex::new(Told::default()),
                replies: replies::Replies::default(),
                changes: watch::channel(0).0,
                held: held::State::default(),
                model_names: model_names::State::default(),
                group_cleanup: std::sync::OnceLock::new(),
                vault: std::sync::OnceLock::new(),
                proposals: std::sync::OnceLock::new(),
                notices: std::sync::OnceLock::new(),
                signing_in: std::sync::OnceLock::new(),
                after_notices: std::sync::OnceLock::new(),
                home,
            }),
        }
    }

    /// Let the groups' owner remove a deleted bot before its cleanup receipt closes.
    pub(crate) fn attach_group_cleanup(&self, cleanup: GroupCleanup) {
        let _ = self.inner.group_cleanup.set(cleanup);
    }

    pub fn register(&self, routes: &mut Registry, marketplace: Option<Arc<kuvo_services::marketplace::routes::MarketplaceService>>) {
        import::recover(self);
        import::register(self, routes);
        routes::register(self.clone(), routes, marketplace);
    }

    /// A change to the bots made here, as it's made.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }

    pub fn changed(&self) {
        self.inner.changes.send_modify(|count| *count += 1);
    }

    /// This computer, as what the box says names it.
    fn here(&self) -> &'static str {
        if self.inner.is_mac {
            "this Mac"
        } else {
            "this machine"
        }
    }

    /// What this box makes bots with now: its words, with your zone and its own facts.
    fn kit(&self) -> Option<Kit> {
        let zone = self.inner.setup.time_zone();
        let time_zone = zone
            .as_ref()
            .map_or_else(setup::own_clock, |(zone, _)| zone.clone());
        let machine = self.inner.setup.link_id().unwrap_or_else(|| {
            hostname::get()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        Kit::read(
            &self.inner.home,
            &kit::Place {
                is_mac: self.inner.is_mac,
                zone_yours: zone.is_some(),
                machine: &machine,
                time_zone: &time_zone,
                system: kit::system_here(),
            },
        )
    }

    /// The group's seats are told the same personalities and held-back rules as bots.
    /// None while the box cannot establish its own kit or rules.
    pub fn group_settings(&self) -> Option<crate::groups::settings::Settings> {
        let kit = self.kit()?;
        let denies = self
            .inner
            .approvals
            .group_permissions_here()?
            .into_iter()
            .filter(crate::approval::Rule::holds_back)
            .collect();
        let mut personalities = BTreeMap::new();
        let library = self.inner.setup.personalities()?;
        for personality in kit.personalities(&library) {
            personalities
                .entry(personality.id)
                .or_insert(personality.instruction);
        }
        Some(crate::groups::settings::Settings {
            personalities,
            identity_note: kit.identity_note().to_owned(),
            ask_first: self
                .inner
                .approvals
                .default_approval()
                .asks_before_commands(),
            denies,
            box_time_zone: self.inner.setup.time_zone().map(|(zone, _)| zone),
            ..Default::default()
        })
    }

    /// Group meetings follow the setup's current clock independently of
    /// the permissions and personality kit.
    pub(crate) fn group_zone(&self) -> Option<String> {
        self.inner.setup.time_zone().map(|(zone, _)| zone)
    }

    /// The zone files a bot's folder has here.
    fn zone_files(&self) -> ZoneFiles {
        ZoneFiles::of(self.inner.setup.time_zone(), self.inner.is_mac)
    }

    /// One telling of a bot at a time, by its conversation.
    async fn one_at_a_time(&self, session: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let turn = {
            let mut telling = self.inner.telling.lock().expect("bot turns");
            telling.retain(|_, turn| Arc::strong_count(turn) > 1);
            telling.entry(session.to_owned()).or_default().clone()
        };
        turn.lock_owned().await
    }

    /// A bot here as `kuvo/bots` lists it, without what it's doing now; none should it not list.
    fn listed_one(&self, id: &str) -> Option<Value> {
        let here = here::BotHere::read(&self.inner.bots, id)?;
        if !matches!(edit::deleting(&here.folder), Ok(false)) {
            return None;
        }
        Some(Value::Object(list::listed(&self.place(), here).value))
    }

    /// As the box starts: every bot told what it is now and its rules put right, and what
    /// deleted bots left behind gone.
    pub fn settle_at_start(&self) -> tokio::task::JoinHandle<()> {
        let bots = self.clone();
        tokio::spawn(async move {
            bots.finish_deletes().await;
            bots.clear_unmade().await;
            bots.freshen_all().await;
        })
    }

    fn place(&self) -> Place<'_> {
        Place {
            bots: &self.inner.bots,
            machine: self.inner.machine.as_deref(),
            computer: &self.inner.computer,
            goes: &self.inner.goes,
            wakes: &self.inner.wakes,
        }
    }

    /// When you last saw each bot here (ms), from `run/bots-seen/seen.json`.
    fn seen(&self) -> HashMap<String, i64> {
        self.kept_times("bots")
    }

    /// The times of `which` in `run/bots-seen/seen.json`, by bot.
    fn kept_times(&self, which: &str) -> HashMap<String, i64> {
        let kept: Value = kuvo_store::files::text_of(&self.inner.run.join("bots-seen/seen.json"))
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        kept[which]
            .as_object()
            .map(|bots| {
                bots.iter()
                    .filter(|(id, _)| here::bot_id(id))
                    .filter_map(|(id, at)| {
                        Some((id.clone(), at.as_f64().filter(|at| at.is_finite())? as i64))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The bots here, each with what it's doing now (`now`), and when the first may change state
    /// with nothing else changing.
    pub(crate) fn with_now(&self) -> (Vec<Map<String, Value>>, Option<i64>) {
        let at = kuvo_store::now_ms();
        let arriving = list::arriving(&self.inner.run);
        let listed: Vec<_> = list::list(&self.place())
            .into_iter()
            .filter(|bot| !arriving.contains(&bot.here.id))
            .collect();
        let list = self.inner.sessions.catalog();
        let own: HashMap<String, String> = listed
            .iter()
            .map(|bot| (bot.here.id.clone(), bot.here.session.clone()))
            .collect();
        let mut replies = self.replies(&list, &own);
        let mut counts = now::counts(list.rows(), &self.seen(), &own);
        let view = self.inner.peers.view();
        let mut told = self.inner.told.lock().expect("bot states");
        told.keep_only(
            &listed
                .iter()
                .map(|bot| bot.here.id.clone())
                .collect::<Vec<_>>(),
        );
        let mut turns: Option<i64> = None;
        let bots = listed
            .into_iter()
            .map(|bot| {
                let activity = view.activity(
                    Some(&bot.here.session),
                    Some(&bot.here.id),
                    false,
                    self.inner.peers.now(),
                );
                let mut count = counts.remove(&bot.here.id).unwrap_or_default();
                count.working = activity.working as u64;
                count.asking = activity.asking as u64;
                if count.working > 0 || count.asking > 0 {
                    count.finished = None;
                }
                let rest = Rest {
                    paused: bot.paused,
                    wakes: bot.wakes,
                };
                if let Some(turn) = now::turns(rest, at) {
                    turns = Some(turns.map_or(turn, |soonest| soonest.min(turn)));
                }
                let mut value = bot.value;
                let reply = replies.remove(&bot.here.id);
                let now = told.now_of(&bot.here.id, count, rest, at);
                if let Some(first) = first_work::said(&bot.here.described, &now, reply.as_ref().map(|reply| reply.start.as_str()), at) {
                    if let Some(result) = first_work::to_keep(&bot.here.described, &first) {
                        self.keep_first_result(&bot.here, result);
                    }
                    value.insert("first".into(), first);
                }
                if let Some(reply) = reply {
                    value.insert("lastReply".into(), Value::String(reply.line));
                }
                value.insert("now".into(), json!(now));
                value
            })
            .collect();
        (bots, turns)
    }

    /// What `kuvo/bots` says.
    pub fn said(&self) -> (Value, Option<i64>) {
        let (bots, turns) = self.with_now();
        let view = self.inner.peers.view();
        let pending = view.pending_bots();
        let mut said = json!({ "pendingComputers": pending, "bots": bots });
        let setup_id = self.inner.setup.setup_id();
        let mut primary_id = setup_id.as_ref().and_then(|setup| {
            said["bots"].as_array()?.iter()
                .filter(|row| row["unfinished"] != true)
                .filter_map(|row| row["id"].as_str())
                .filter(|id| primary::is_primary(id))
                .find(|id| here::BotHere::read(&self.inner.bots, id)
                    .is_some_and(|bot| bot.field("primarySetup") == Some(setup.as_str())))
                .map(str::to_owned)
        });
        let primary_here = primary_id.as_deref().and_then(|id| here::BotHere::read(&self.inner.bots, id));
        let mut onboarding_done = primary_here.as_ref().map(|bot| !primary::onboarding_active(bot));
        // Its checklist stays (its words softened) once the steps the setup needs are done, until
        // it's put away; Chief elsewhere: while its computer says it's getting started.
        let mut checklist = primary_here.as_ref().is_some_and(|bot|
            bot.described.get("onboardingDismissed") != Some(&Value::Bool(true)));
        // Where Chief lives (none: here) and what it's called, for its guide.
        let mut primary_there: Option<(String, String)> = None;
        // What's held for your other computers and what they refused, and their bots with both
        // marked: not while this box can't tell its own from what's planted (no secret of its
        // own), and a client keeps what it last heard.
        let mut order = order::Order::here(&said["bots"], &view.roster);
        if let Some((held, refused)) = self.held_lists(&view) {
            let elsewhere = elsewhere::bots_elsewhere(
                &view,
                &self.inner.run,
                &self.inner.bots,
                self.inner.peers.now(),
            );
            if primary_id.is_none() && let Some(setup) = setup_id.as_deref() {
                if let Some(bot) = elsewhere.iter().find(|bot| !bot.unfinished &&
                    bot.primary_setup.as_deref() == Some(setup) && primary::is_primary(&bot.id))
                {
                    primary_id = Some(bot.id.clone());
                    onboarding_done = bot.primary_onboarding_done;
                    checklist = onboarding_done == Some(false);
                    primary_there = Some((bot.key.clone(), bot.name.clone()));
                }
            }
            // Put away while Chief's computer is away, held for it: put away here too.
            if let Some(id) = primary_id.as_deref()
                && held.iter().any(|each| each["bot"] == id && each["change"]["onboardingDismissed"] == true)
            {
                onboarding_done = Some(true);
                checklist = false;
            }
            order.there(&elsewhere);
            let listed = elsewhere.iter().map(elsewhere::Elsewhere::said).collect();
            let here = |id: &str| here::BotHere::read(&self.inner.bots, id).is_some();
            said["elsewhere"] = json!(held::elsewhere_said(listed, &held, &refused, here));
            said["held"] = json!(held);
            said["refused"] = json!(refused);
        }
        said["order"] = json!(order.ids(primary_id.as_deref()));
        let mut turns = turns;
        if let Some(id) = primary_id {
            let name = match &primary_there {
                Some((_, name)) => name.clone(),
                None => said["bots"].as_array().into_iter().flatten()
                    .find(|row| row["id"] == id.as_str())
                    .and_then(|row| row["name"].as_str()).unwrap_or("Chief").to_owned(),
            };
            let key = primary_there.as_ref().map(|(key, _)| key.as_str());
            let (guide, turn) = self.primary_guide(&id, &name, key, onboarding_done == Some(false), checklist);
            said["primaryGuide"] = guide;
            turns = [turns, turn].into_iter().flatten().min();
            said["primaryBot"] = json!(id);
            if let Some(done) = onboarding_done {
                said["primaryOnboardingDone"] = json!(done);
            }
        }
        if let Some(pins) = self.pins(&said) {
            said["pins"] = pins;
        }
        (said, turns)
    }

    /// What this computer tells your other computers its bots are doing (`bots` in its lists), with
    /// each one's look and job for what it tells them its agents are; and when the first may change
    /// state with nothing else changing (ms).
    pub fn peer_activity(&self) -> (BTreeMap<String, Value>, Option<i64>) {
        let (bots, turns) = self.with_now();
        let told = bots
            .into_iter()
            .filter_map(|bot| {
                let id = bot.get("id")?.as_str()?.to_owned();
                let mut activity = Map::new();
                for field in ["session", "name", "now", "paused", "wakes", "look", "job", "unfinished", "lastReply", "first", "created"] {
                    if let Some(value) = bot.get(field) {
                        activity.insert(field.into(), value.clone());
                    }
                }
                if primary::is_primary(&id)
                    && let Some(bot) = here::BotHere::read(&self.inner.bots, &id)
                    && let Some(setup) = bot.field("primarySetup")
                {
                    activity.insert("primarySetup".into(), json!(setup));
                    activity.insert("primaryOnboardingDone".into(), json!(!primary::onboarding_active(&bot)));
                }
                if let Some(scope) = kuvo_services::marketplace::bots::marketplace_scope(
                    &self.inner.bots.join(&id).join("workspace"),
                ) {
                    activity.insert("marketplaceAgent".into(), json!(scope.agent));
                }
                Some((id, Value::Object(activity)))
            })
            .collect();
        (told, turns)
    }

    /// This computer's wake-ups.
    pub(crate) fn wakes(&self) -> &Wakes {
        &self.inner.wakes
    }

    /// This computer's settings, as its integrations are kept there.
    pub(crate) fn config(&self) -> kuvo_services::config::ConfigPaths {
        kuvo_services::config::ConfigPaths::for_home(&self.inner.home, self.inner.is_mac)
    }

    /// This computer's vault, for what an imported bot still needs.
    pub fn set_vault(&self, vault: Arc<kuvo_services::vault::Resident>) {
        let _ = self.inner.vault.set(vault);
    }

    pub fn set_proposals(&self, proposals: kuvo_services::proposals::Proposals) {
        let _ = self.inner.proposals.set(proposals);
    }

    pub(crate) fn vault(&self) -> Option<&Arc<kuvo_services::vault::Resident>> {
        self.inner.vault.get()
    }

    /// This computer's bell, for announcing when a background import finishes.
    pub fn set_notices(&self, notices: crate::notices::Notices) {
        let _ = self.inner.notices.set(notices);
        if let Some(after) = self.inner.after_notices.get() {
            after();
        }
    }

    pub(crate) fn after_notices(&self, hook: impl Fn() + Send + Sync + 'static) {
        let _ = self.inner.after_notices.set(Box::new(hook));
    }

    pub(crate) fn notices(&self) -> Option<&crate::notices::Notices> {
        self.inner.notices.get()
    }

    /// The sign-ins under way here (shared with the sign-in routes): Chief's checklist turns while
    /// one is, and those following the bots hear when one starts or ends.
    pub fn set_signing_in(&self, signing_in: crate::accounts::SigningIn) {
        let mut changes = signing_in.changes();
        if self.inner.signing_in.set(signing_in).is_ok() {
            let bots = self.clone();
            tokio::spawn(async move {
                while changes.changed().await.is_ok() {
                    bots.changed();
                }
            });
        }
    }

    pub fn bots_folder(&self) -> &Path {
        &self.inner.bots
    }

    pub fn engine(&self) -> &Engine {
        &self.inner.engine
    }
}
