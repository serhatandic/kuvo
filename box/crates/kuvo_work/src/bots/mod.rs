//! This box's bots (PROTOCOL.md, "Per area"): listed with what each is doing now, and followed.

mod added;
mod another_job;
mod by_agents;
mod edit;
mod first_work;
mod free_model;
pub(crate) use edit::{deleting, deleting_sessions};
pub mod elsewhere;
mod held;
mod import;
pub mod here;
pub mod job;
pub mod kit;
pub mod list;
mod make;
pub(crate) use make::new_id;
mod memory;
mod model_follow;
mod model_names;
pub(crate) mod primary;
pub(crate) use primary::is_primary;
pub use primary::without_model;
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
mod still;
pub(crate) mod tell;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use kuvo_engine::{Engine, LocalSessions};
use kuvo_peers::setup_lists::{Reader, View};
use kuvo_server::Registry;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::{approval::Approvals, wakes::Wakes};
use kit::Kit;
use list::{FolderGoes, Place};
use now::{Rest, Told};
use setup::{Setup, ZoneFiles};

/// What these routes answer whole.
pub const FEATURES: &[&str] = &["bots.import", "bots.import.reminders", "bots.elsewhere", "bots.held", "bots.job-base", "bots.make", "bots.make.job", "bots.make.unnamed", "bots.memory", "bots.memory.remove", "bots.page", pins::FEATURE, "bots.primary", "bots.state", free_model::FEATURE];

/// What's said while a bot runs with the coding agents, whose bridge isn't in this box yet.
pub const AGENTS_DOWN: &str = "The coding agents are restarting. This takes a few seconds.";

/// What a bot's routes answer (404) for a bot that isn't on this computer: one deleted, moved away,
/// or never here. Every such answer says this; clients show it as it's said.
pub const BOT_GONE: &str = "That bot isn’t there any more.";

/// A bot as your other computers were last told of it, and since when it lives on another.
struct ToldThere {
    said: Value,
    left: Option<i64>,
}

/// How long a bot that moved is still told of where its new computer isn't heard listing it, and
/// how soon that's looked at again (ms).
const LEFT_AT_MOST: i64 = 10 * 60_000;
const LOOKS_AGAIN: i64 = 2_000;

fn ids_of(bots: &[Map<String, Value>]) -> BTreeSet<String> {
    bots.iter().filter_map(|bot| bot.get("id")?.as_str().map(str::to_owned)).collect()
}

/// This computer's bots.
#[derive(Clone)]
pub struct Bots {
    inner: Arc<Inner>,
}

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
    /// The bots as your other computers were last told of them, for one that moves away.
    told_there: Mutex<BTreeMap<String, ToldThere>>,
    /// Where your other computers' bots were last shown.
    places: Mutex<elsewhere::Places>,
    replies: replies::Replies,
    /// The words last shown under each bot's name, here and elsewhere.
    still: Mutex<still::Still>,
    changes: watch::Sender<u64>,
    held: held::State,
    model_names: model_names::State,
    free_model: free_model::State,
    /// This computer's vault: an imported bot's keys tick off as they're added.
    vault: std::sync::OnceLock<Arc<kuvo_services::vault::Resident>>,
    /// What agents propose here: a deleted bot's goes with it.
    proposals: std::sync::OnceLock<kuvo_services::proposals::Proposals>,
    /// This computer's bell: told once when an import finishes while the user is elsewhere.
    notices: std::sync::OnceLock<crate::notices::Notices>,
    /// The sign-ins under way here, for what Chief's first message waits for.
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
                told_there: Mutex::default(),
                places: Mutex::default(),
                replies: replies::Replies::default(),
                still: Mutex::default(),
                changes: watch::channel(0).0,
                held: held::State::default(),
                model_names: model_names::State::default(),
                free_model: free_model::State::default(),
                vault: std::sync::OnceLock::new(),
                proposals: std::sync::OnceLock::new(),
                notices: std::sync::OnceLock::new(),
                signing_in: std::sync::OnceLock::new(),
                after_notices: std::sync::OnceLock::new(),
                home,
            }),
        }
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

    /// The setup's own time zone.
    pub(crate) fn set_zone(&self) -> Option<String> {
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

    /// Follow why bots work by themselves: their rows say it (`with_now`).
    pub fn follow_whys(&self) -> tokio::task::JoinHandle<()> {
        let (bots, mut whys) = (self.clone(), self.inner.engine.why_changes());
        tokio::spawn(async move {
            while whys.changed().await.is_ok() {
                bots.changed();
            }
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
    /// with nothing else changing. `arriving`: those a move brings or has taken, not listed here.
    pub(crate) fn with_now(&self, arriving: &[String]) -> (Vec<Map<String, Value>>, Option<i64>) {
        let at = kuvo_store::now_ms();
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
        let seen = self.seen();
        let mut counts = now::counts(list.rows(), &seen, &own);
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
                // Why it's at work by itself takes its last message's place, unless that waits to be
                // read. (What needs you leaves out both: `bot_words::word`.)
                let why = count.own.and_then(|_| self.inner.engine.why_at_work(&bot.here.session)).filter(|_| {
                    let unread = list.row(&bot.here.session).and_then(|row| row.fact("unread")?.as_i64());
                    reply.is_none() || unread.is_none_or(|at| seen.get(&bot.here.id).is_some_and(|seen| at <= *seen))
                });
                let mut now = told.now_of(&bot.here.id, count, rest, at);
                if self.inner.engine.waits_for_sign_in(&bot.here.session) {
                    now.state = now::State::NeedsYou;
                }
                if let Some(first) = first_work::said(&bot.here.described, &now, reply.as_ref().map(|reply| reply.start.as_str()), at) {
                    if let Some(result) = first_work::to_keep(&bot.here.described, &first) {
                        self.keep_first_result(&bot.here, result);
                    }
                    value.insert("first".into(), first);
                }
                if let Some(line) = why.map(|why| why.to_string()).or(reply.map(|reply| reply.line)) {
                    value.insert("lastReply".into(), Value::String(line));
                }
                value.insert("now".into(), json!(now));
                value
            })
            .collect();
        (bots, turns)
    }

    /// The bots of your other computers, `here` being those listed here.
    fn elsewhere(&self, view: &View, here: &BTreeSet<String>, arriving: &[String], left: &[elsewhere::Left]) -> Vec<elsewhere::Elsewhere> {
        let known = elsewhere::Known { run: &self.inner.run, bots: &self.inner.bots, here, arriving, left, places: &self.inner.places };
        elsewhere::bots_elsewhere(view, &known, self.inner.peers.now())
    }

    /// The bots that live on the computer with `key`, as it last told of them and as you left them
    /// here: `kuvo/bots`'s own, so one that moved away or is deleted isn't among them. The first
    /// `most` (id, name and look), the one used last first, and how many there are. Nothing is
    /// asked of that computer.
    pub fn living_on(&self, key: &str, most: usize) -> (Vec<Value>, usize) {
        let view = self.inner.peers.view();
        let arriving = list::arriving(&self.inner.run);
        let here = list::list(&self.place()).into_iter().map(|bot| bot.here.id).filter(|id| !arriving.contains(id)).collect();
        let left = self.left(&here, &view);
        let (held, refused) = self.held_lists(&view).unwrap_or_default();
        let deleted = |id: &str| held.iter().any(|each| each["bot"] == id && each["delete"] == true);
        let mut there = self.elsewhere(&view, &here, &arriving, &left);
        there.retain(|bot| bot.key == key && !bot.unfinished && !deleted(&bot.id));
        let used = kuvo_wire::keys::decode_exact::<32>(key).and_then(|key| view.peer_sessions(&key)).into_iter().flatten()
            .filter_map(|row| Some((row.id.as_str(), row.facts.updated.as_f64()? as i64))).collect::<HashMap<_, _>>();
        // (One whose last use isn't known comes where its computer told of it, after the others.)
        there.sort_by_key(|bot| std::cmp::Reverse(used.get(bot.session.as_str()).copied()));
        // (A computer tells of its latest 120 with their names, and what all of them are doing.)
        let unnamed = view.bots_told(self.inner.peers.now()).into_iter()
            .find(|told| kuvo_wire::keys::encode(&told.computer.key) == key && told.bots.len() >= kuvo_peers::directory::MOST_TOLD)
            .and_then(|told| Some(told.activity?.keys().filter(|id| !told.bots.iter().any(|bot| bot.id.as_ref() == Some(*id))).count()));
        let count = there.len() + unnamed.unwrap_or(0);
        there.truncate(most);
        (held::elsewhere_said(there.iter().map(elsewhere::Elsewhere::said).collect(), &held, &refused, |_| true), count)
    }

    /// What `kuvo/bots` says.
    pub fn said(&self) -> (Value, Option<i64>) {
        let arriving = list::arriving(&self.inner.run);
        let (bots, turns) = self.with_now(&arriving);
        let view = self.inner.peers.view();
        let listed = ids_of(&bots);
        let left = self.left(&listed, &view);
        let pending = view.pending_bots();
        let mut said = json!({ "pendingComputers": &pending, "bots": bots });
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
        // The computer Chief lives on (none: this one).
        let mut primary_there: Option<String> = None;
        // What's held for your other computers and what they refused, and their bots with both
        // marked: not while this box can't tell its own from what's planted (no secret of its
        // own), and a client keeps what it last heard.
        let mut order = order::Order::here(&said["bots"]);
        if let Some((held, refused)) = self.held_lists(&view) {
            let elsewhere = self.elsewhere(&view, &listed, &arriving, &left);
            if primary_id.is_none() && let Some(setup) = setup_id.as_deref() {
                if let Some(bot) = elsewhere.iter().find(|bot| !bot.unfinished &&
                    bot.primary_setup.as_deref() == Some(setup) && primary::is_primary(&bot.id))
                {
                    primary_id = Some(bot.id.clone());
                    onboarding_done = bot.primary_onboarding_done;
                    primary_there = Some(bot.key.clone());
                }
            }
            order.there(&elsewhere);
            let listed = elsewhere.iter().map(elsewhere::Elsewhere::said).collect();
            let here = |id: &str| here::BotHere::read(&self.inner.bots, id).is_some();
            said["elsewhere"] = json!(held::elsewhere_said(listed, &held, &refused, here));
            said["held"] = json!(held);
            said["refused"] = json!(refused);
        }
        said["order"] = json!(order.ids(primary_id.as_deref()));
        if primary_id.is_none() && self.inner.setup.primary_coming(&|id| self.made_primary(id), !pending.is_empty()) {
            said["primaryComing"] = json!(true);
        }
        let mut turns = turns;
        if let Some(id) = primary_id {
            let (guide, turn) = self.primary_guide(&id, primary_there.as_deref());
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

    pub(crate) fn other_accounts(&self) -> Option<Vec<Value>> {
        let peers = &self.inner.peers;
        kuvo_peers::lists::accounts::elsewhere(&peers.view().accounts(peers.now()))
    }

    /// What this computer tells your other computers its bots are doing (`bots` in its lists), with
    /// each one's look and job for what it tells them its agents are; and when the first may change
    /// state with nothing else changing (ms).
    pub fn peer_activity(&self) -> (BTreeMap<String, Value>, Option<i64>) {
        let (bots, turns) = self.with_now(&list::arriving(&self.inner.run));
        let left = self.left(&ids_of(&bots), &self.inner.peers.view());
        let mut told: BTreeMap<String, Value> = bots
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
        let now = kuvo_store::now_ms();
        let mut kept = self.inner.told_there.lock().expect("bots told of");
        let mut before = std::mem::take(&mut *kept);
        kept.extend(told.iter().map(|(id, said)| (id.clone(), ToldThere { said: said.clone(), left: None })));
        let mut turns = turns;
        for bot in left {
            // (What it was last told as goes on being told: nothing more is sent.)
            if let Some(was) = before.remove(&bot.id) {
                told.insert(bot.id.clone(), was.said.clone());
                kept.insert(bot.id, ToldThere { left: was.left.or(Some(now)), ..was });
                turns = Some(turns.unwrap_or(i64::MAX).min(now + LOOKS_AGAIN));
            }
        }
        (told, turns)
    }

    /// The bots that moved away from here and that the computers they went to haven't been heard
    /// listing yet, none of them in `here`.
    fn left(&self, here: &BTreeSet<String>, view: &View) -> Vec<elsewhere::Left> {
        let now = kuvo_store::now_ms();
        let told = view.bots_told(self.inner.peers.now());
        let kept = self.inner.told_there.lock().expect("bots told of");
        kept.iter()
            .filter(|(id, was)| !here.contains(*id) && was.left.is_none_or(|left| now - left < LEFT_AT_MOST))
            .filter_map(|(id, was)| {
                let (to, _) = kuvo_peers::moves::bot_gone_to(&self.inner.run, id, was.said["session"].as_str()?)?;
                let there = told.iter().find(|computer| kuvo_wire::keys::encode(&computer.computer.key) == to)?;
                // (Or heard for a while without it: deleted there already, or moved on.)
                let heard = there.bots.iter().any(|bot| bot.id.as_deref() == Some(id))
                    && there.activity.is_some_and(|activity| activity.contains_key(id))
                    || was.left.is_some_and(|left| there.heard > left + elsewhere::NAMES_IT_WITHIN);
                let activity = (!heard).then(|| serde_json::from_value(was.said.clone()).ok())??;
                Some(elsewhere::Left { id: id.clone(), to, activity })
            })
            .collect()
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

    /// The sign-ins under way here (shared with the sign-in routes): Chief's first message waits
    /// for one, and those following the bots hear when one starts or ends.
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
