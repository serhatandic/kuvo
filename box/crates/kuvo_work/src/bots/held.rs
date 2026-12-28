//! Edits to a bot whose computer is away, held by the box that was asked (PROTOCOL.md,
//! `kuvo/bots`, "Held for another computer"): a client asks any box to change or delete a bot that
//! lives on another of your computers, and that box takes it at once, keeps it for that computer,
//! and hands it on by mail when that computer answers. So no client keeps an outbox of its own.
//!
//! One a bot, in `run/bots-held/<bot id>.json`: each field the last you gave it, and a delete over
//! all of it, sealed with this box's own secret, as a route left it: what anything else on this
//! computer leaves there never goes out as you. The computer that keeps the bot does it as Edit
//! Bot or Delete Bot… would there, once for each edit, and answers; what it refuses is let go, and
//! said, in plain words, to every client that follows this box's bots.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use tokio::{sync::Notify, time::Instant};
use kuvo_peers::{
    directory::{Member, RecordScope},
    ownership::{self, PairingState},
    relay::{RelayEvent, RelayHandle},
    setup_lists::{BOT_DELETE_CHECK, View},
};
use kuvo_server::Caller;
use kuvo_wire::{keys::encode, mail::Envelope};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::Sha256;

use super::{
    BOT_GONE, Bots,
    edit::AsOf,
    here::{BotHere, plain_name_of},
    job::{given_job, given_job_fields},
};

/// What a box's agents' mail says (`features`) when it holds edits for your other computers and
/// takes those held for it.
pub const HELD_FEATURE: &str = "bots.held";
/// What a computer says once it takes an `effort`, and a job's two fields apart, in a change: one
/// held with them waits for a computer that doesn't yet, which would drop them.
const EFFORT_FEATURE: &str = "bots.effort";
const JOB_FIELDS_FEATURE: &str = "bots.job-fields";
const MATERIAL_FEATURE: &str = "bots.material";
const SUBMITTER_FEATURE: &str = "data.queued-device-authority";
const SUBMITTER_REVOKED: &str =
    "The submitting device no longer has access. Check the record before sending again.";
const SUBMITTER_UNKNOWN: &str =
    "This work predates device tracking. Check the record before submitting it again.";
/// What's held: Edit Bot's fields. A bot's work settings aren't: they change only where it lives.
const FIELDS: [&str; 8] = [
    "name",
    "look",
    "personality",
    "job",
    "jobLine",
    "jobDetails",
    "model",
    "effort",
];
/// How often what's held goes again to a computer that answers, and how long a refusal shows.
const AGAIN_AFTER: i64 = 60_000;
const SCOPED_AGAIN_AFTER: i64 = 5_000;
const REFUSAL_SHOWS: i64 = 86_400_000;
const MOST_REFUSALS: usize = 50;
/// How long a keeper remembers what it did with each held edit, and how many at most.
const TAKEN_MEMORY: i64 = 7 * 86_400_000;
const MOST_TAKEN: usize = 1_000;
/// The most a held change may be, in bytes as JSON (what's held goes in one mail).
const MOST_CHANGE: usize = 32_000;
/// How many times a computer may say a bot isn't there before a change held for it is refused.
const NOT_THERE_TRIES: u32 = 3;

type Answer = Result<(u16, Value), (u16, String)>;

/// An edit held here: the bot's computer by its key (empty while this box doesn't know it: one you
/// removed, named by the client in `on`), the change and when each field was given (`times`), or a
/// delete, since when it's held and when it last changed, this version's id, and its seal.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Held {
    id: String,
    bot: String,
    to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    change: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    times: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<Value>,
    since: i64,
    at: i64,
    /// The bot's name and look, as its computer last told this box by the time this was held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seal: Option<String>,
}

impl Held {
    fn deletes(&self) -> bool {
        self.delete == Some(true)
    }

    /// What its seal is of, in order (what it knew of the bot, its scope and why it stopped only
    /// where it has them).
    fn sealed_parts(&self) -> Value {
        let mut parts = vec![
            json!(self.id),
            json!(self.bot),
            json!(self.to),
            json!(self.on),
            json!(self.change),
            json!(self.times),
            json!(self.deletes()),
            json!(self.since),
            json!(self.at),
        ];
        parts.extend(self.known.clone());
        parts.extend(self.scope.clone());
        parts.extend(self.stopped.clone().map(Value::String));
        Value::Array(parts)
    }
}

/// This box's link as the holder reads it (`run/link.json`): its secret, and the setup it follows
/// (its id, and whether it's managed).
struct HeldLink {
    secret: Option<[u8; 32]>,
    setup: Option<(String, bool)>,
}

/// What `link` (`run/link.json`) says, with this computer's secret: a Mac's box keeps it in your
/// Keychain, never in a file there, so on a Mac it's the one its setup holds.
fn link_of(link: &kuvo_store::link::Link, is_mac: bool, setup: &dyn super::setup::Setup) -> HeldLink {
    let secret = if is_mac {
        setup.own_secret()
    } else {
        link.secret.as_deref().and_then(kuvo_wire::keys::decode_exact)
    };
    let setup = link.setup.as_ref().filter(|setup| !setup.aside)
        .map(|setup| (setup.id.clone(), setup.managed));
    HeldLink { secret, setup }
}

use kuvo_store::{locks::{FileLock, HELD_EDITS, try_file_lock}, now_ms};

fn is_bot(id: &str) -> bool {
    id.strip_prefix("bot_").is_some_and(|rest| {
        (1..=60).contains(&rest.len()) && rest.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

fn is_edit(id: &str) -> bool {
    id.strip_prefix("bte_").is_some_and(|rest| {
        (16..=40).contains(&rest.len())
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

fn new_edit_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system gives random bytes");
    format!("bte_{}", encode(&bytes))
}

fn seal_with(value: &Value, secret: &[u8; 32]) -> String {
    let mut key = Hmac::<Sha256>::new_from_slice(secret).expect("any length is a key");
    key.update(b"kuvo bot edits held");
    let key = key.finalize().into_bytes();
    let mut seal = Hmac::<Sha256>::new_from_slice(&key).expect("any length is a key");
    seal.update(value.to_string().as_bytes());
    encode(&seal.finalize().into_bytes())
}

fn sealed(given: Option<&str>, value: &Value, link: &HeldLink) -> bool {
    let (Some(given), Some(secret)) = (given, &link.secret) else {
        return false;
    };
    let seal = seal_with(value, secret);
    given.len() == seal.len()
        && given
            .bytes()
            .zip(seal.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}


fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    kuvo_store::files::write_secret(file, text.as_bytes())
}

fn remove_if_present(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// What this process remembers of what's held: when each went, how many times a computer said its
/// bot isn't there, the edits being taken now; and how it reaches your other computers.
#[derive(Default)]
pub(super) struct State {
    sent: Mutex<HashMap<String, (String, Instant)>>,
    not_there: Mutex<HashMap<String, u32>>,
    taking: Mutex<HashSet<String>>,
    pending_receipts: Mutex<HashMap<String, Value>>,
    reach: OnceLock<Reach>,
    nudge: Notify,
}

struct Reach {
    owners: ownership::Handle,
    relay: RelayHandle,
}

/// One edit is handled at a time, including checking and saving its receipt.
/// The guard releases the id on every return path, without holding a mutex across mail.
struct Taking<'a> {
    ids: &'a Mutex<HashSet<String>>,
    key: String,
}

impl<'a> Taking<'a> {
    fn claim(ids: &'a Mutex<HashSet<String>>, key: &str) -> Option<Self> {
        ids.lock().expect("taking").insert(key.into()).then(|| Self { ids, key: key.into() })
    }
}

impl Drop for Taking<'_> {
    fn drop(&mut self) {
        self.ids.lock().expect("taking").remove(&self.key);
    }
}

fn bot_recipients_changed(before: &View, after: &View) -> bool {
    let listed = |view: &View| view.roster.members.iter().filter_map(|member| {
        let key = encode(&member.key);
        let told = view.announcement(&key)?;
        let ids = told.list.iter().filter(|row| row.kind == kuvo_peers::directory::AgentKind::Bot)
            .filter_map(|row| row.id.clone()).collect::<Vec<_>>();
        Some((key, ids))
    }).collect::<std::collections::BTreeMap<_, _>>();
    kuvo_peers::remote_work::routing_changed(before, after) || listed(before) != listed(after)
}

/// A late answer on a guest leaves the round due. Ordinary computers can
/// work offline. Peers too old to answer send the edit itself on reconnect.
async fn checked_before_firing(
    guest: bool,
    budget: Duration,
    check: impl std::future::Future<Output = ()>,
) -> bool {
    tokio::time::timeout(budget, check).await.is_ok() || !guest
}

fn sooner(next: &mut Option<Instant>, delay: Duration) {
    let at = Instant::now() + delay;
    *next = Some(next.map_or(at, |old| old.min(at)));
}

async fn wait_retry(next: Option<Instant>) {
    match next {
        Some(at) => timer_fires::sleep_until(Timer::BotsHeld, at).await,
        None => std::future::pending().await,
    }
}

/// A held change or delete, as a route or a computer's mail gives it.
pub(super) enum Given {
    Change(Value),
    Delete,
}

/// Until the relay is reached (again). For ever where it isn't: whoever waits has a limit.
async fn connected(events: &mut tokio::sync::broadcast::Receiver<Arc<RelayEvent>>) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match events.recv().await {
            Ok(event) if matches!(*event, RelayEvent::Connected(_)) => return,
            Err(RecvError::Closed) => std::future::pending().await,
            _ => {}
        }
    }
}

impl Bots {
    fn held_dir(&self) -> PathBuf {
        self.inner.run.join("bots-held")
    }

    fn held_file(&self, bot: &str) -> PathBuf {
        self.held_dir().join(format!("{bot}.json"))
    }

    fn link(&self) -> Option<HeldLink> {
        let link = kuvo_store::link::read::<kuvo_store::link::Link>(&self.inner.run.join(kuvo_store::link::NAME))
            .map_err(|error| eprintln!("{error}")).ok()?.unwrap_or_default();
        Some(link_of(&link, self.inner.is_mac, self.inner.setup.as_ref()))
    }

    async fn held_lock(&self) -> Option<FileLock> {
        edits_lock(&self.inner.run).await
    }

    fn read_held(&self, bot: &str, link: &HeldLink) -> io::Result<Option<Held>> {
        let file = self.held_file(bot);
        let Some(bytes) = kuvo_store::files::read(&file)? else { return Ok(None) };
        let held: Held = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", file.display())))?;
        let valid = held.bot == bot
            && is_edit(&held.id)
            && (held.deletes() || held.change.is_some())
            && held
                .known
                .as_ref()
                .is_none_or(|known| known["name"].is_string())
            && held.scope.as_ref().is_none_or(|scope| {
                scope["setup"].is_string() && submitter_of_value(&scope["submitter"]).is_some()
            });
        if !valid || !sealed(held.seal.as_deref(), &held.sealed_parts(), link) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("Unrecognized held bot edit: {}", file.display())));
        }
        Ok(Some(held))
    }

    fn write_held(&self, mut held: Held, link: &HeldLink) -> io::Result<Held> {
        let secret = link.secret.as_ref().ok_or_else(|| io::Error::other("The computer's secret isn't available"))?;
        held.seal = Some(seal_with(&held.sealed_parts(), secret));
        let text = serde_json::to_string(&held)?;
        write_private(&self.held_file(&held.bot), &text)?;
        Ok(held)
    }

    /// Every edit held here, as kept (unsealed ones left out), the oldest first.
    fn all_held(&self, link: &HeldLink) -> Vec<Held> {
        let mut all: Vec<Held> = crate::wakes::folder::names(&self.held_dir())
            .iter()
            .filter_map(|name| name.strip_suffix(".json").filter(|bot| is_bot(bot)))
            .filter_map(|bot| match self.read_held(bot, link) {
                Ok(held) => held,
                Err(error) => {
                    eprintln!("Kuvo could not read a held bot edit: {error}");
                    None
                }
            })
            .collect();
        all.sort_by_key(|held| held.since);
        all
    }

    /// What your other computers' told this box of each bot: its name and look.
    fn known_elsewhere(view: &View, now: i64) -> HashMap<String, Value> {
        let mut known: HashMap<String, (i64, Value)> = HashMap::new();
        for told in view.bots_told(now) {
            for bot in &told.bots {
                let id = bot.id.clone().unwrap_or_default();
                if known
                    .get(&id)
                    .is_some_and(|(heard, _)| *heard >= told.heard)
                {
                    continue;
                }
                let mut said = json!({ "name": bot.name });
                if let Some(look) = &bot.look {
                    said["look"] = json!(look);
                }
                known.insert(id, (told.heard, said));
            }
        }
        known
            .into_iter()
            .map(|(id, (_, said))| (id, said))
            .collect()
    }

    /// The computer that keeps `bot`, as its box last told this one, or else as the client named it
    /// (`on`, its key): one of this box's peers, never this box.
    fn keeper_of<'a>(
        view: &'a View,
        bot: &str,
        on: Option<&str>,
        except: Option<&str>,
    ) -> Option<&'a Member> {
        let peers = view
            .roster
            .members
            .iter()
            .filter(|peer| except != Some(encode(&peer.key).as_str()));
        let listing = peers
            .clone()
            .filter_map(|peer| {
                let told = view.announcement(&encode(&peer.key))?;
                let lists = told.list.iter().any(|agent| {
                    agent.kind == kuvo_peers::directory::AgentKind::Bot
                        && agent.id.as_deref() == Some(bot)
                });
                lists.then_some((told.heard.unwrap_or(told.at), peer))
            })
            .max_by_key(|(heard, _)| *heard)
            .map(|(_, peer)| peer);
        listing.or_else(|| {
            peers
                .clone()
                .find(|peer| Some(encode(&peer.key).as_str()) == on)
        })
    }

    fn features_of(view: &View, key: &str) -> Vec<String> {
        view.announcement(key)
            .and_then(|told| told.features.clone())
            .unwrap_or_default()
    }

    fn name_of(view: &View, held: &Held) -> String {
        view.roster
            .members
            .iter()
            .find(|peer| !held.to.is_empty() && encode(&peer.key) == held.to)
            .map(|peer| peer.name.clone())
            .or_else(|| held.on.clone().filter(|on| !on.is_empty()))
            .unwrap_or_else(|| "another computer".into())
    }

    fn stopped_why(held: &Held, link: &HeldLink) -> Option<String> {
        if let Some(stopped) = &held.stopped {
            return Some(stopped.clone());
        }
        match (&held.scope, &link.setup) {
            (None, Some((_, true))) => Some(SUBMITTER_UNKNOWN.into()),
            (Some(scope), setup)
                if scope["setup"].as_str() != setup.as_ref().map(|(id, _)| id.as_str()) =>
            {
                Some("This change belongs to the previous setup.".into())
            }
            _ => None,
        }
    }

    fn waits_of(view: &View, held: &Held, link: &HeldLink) -> Option<String> {
        if let Some(stopped) = Self::stopped_why(held, link) {
            return Some(stopped);
        }
        view.announcement(&held.to)?;
        let features = Self::features_of(view, &held.to);
        let computer = Self::name_of(view, held);
        if held.scope.is_some() && !features.iter().any(|each| each == SUBMITTER_FEATURE) {
            return Some(format!(
                "{computer} needs an update to confirm the submitting device."
            ));
        }
        let missing = missing_feature(held.change.as_ref(), &features)?;
        Some(format!(
            "{computer} needs an update before it takes {missing}: this goes once Kuvo is updated on {computer}."
        ))
    }

    fn view_of(view: &View, held: &Held, link: &HeldLink, known: &HashMap<String, Value>) -> Value {
        let mut said =
            json!({ "bot": held.bot, "box": held.to, "computer": Self::name_of(view, held) });
        bot_of(&mut said, known.get(&held.bot).or(held.known.as_ref()));
        if let Some(waits) = Self::waits_of(view, held, link) {
            said["waits"] = json!(waits);
        }
        match &held.change {
            Some(change) if !held.deletes() => said["change"] = json!(change),
            _ => said["delete"] = json!(true),
        }
        said["since"] = json!(held.since);
        said
    }

    /// What's held here for your other computers, and what they refused lately, as `kuvo/bots`
    /// lists them; neither while this box can't tell its own from what's planted (no secret).
    pub(super) fn held_lists(&self, view: &View) -> Option<(Vec<Value>, Vec<Value>)> {
        let link = self.link()?;
        link.secret?;
        let now = now_ms();
        let known = Self::known_elsewhere(view, now);
        let held = self
            .all_held(&link)
            .iter()
            .map(|each| Self::view_of(view, each, &link, &known))
            .collect();
        let refused = self
            .read_refused(now, &link)
            .unwrap_or_else(|error| {
                eprintln!("Kuvo could not read refused bot edits: {error}");
                Vec::new()
            })
            .into_iter()
            .map(|mut each| {
                let kept = each.get("name").is_some().then(|| {
                    let mut kept = json!({ "name": each["name"] });
                    if let Some(look) = each.get("look") {
                        kept["look"] = look.clone();
                    }
                    kept
                });
                if let Some(said) = each.as_object_mut() {
                    said.remove("name");
                    said.remove("look");
                }
                let message = each["message"].take();
                let at = each["at"].take();
                if let Some(said) = each.as_object_mut() {
                    said.remove("message");
                    said.remove("at");
                }
                let bot = each["bot"].as_str().unwrap_or_default().to_owned();
                bot_of(&mut each, known.get(&bot).or(kept.as_ref()));
                each["message"] = message;
                each["at"] = at;
                each
            })
            .collect();
        Some((held, refused))
    }

    /// `PATCH` or `DELETE kuvo/bots/<id>` for a bot that lives on another of your computers: held
    /// here for it, on top of what's held already, a field at a time, a delete over all of it.
    pub(super) async fn hold(
        &self,
        bot: &str,
        given: Given,
        on: Option<&str>,
        removed: bool,
        caller: &Caller,
    ) -> Answer {
        let no = |status: u16, message: &str| Err((status, message.to_owned()));
        if !is_bot(bot) {
            return no(404, BOT_GONE);
        }
        let Some(link) = self.link() else {
            return no(503, "The computer's secret isn't available");
        };
        let view = self.inner.peers.view();
        let keeper = Self::keeper_of(&view, bot, on, None);
        let named = match (removed, on) {
            (true, Some(on)) => plain_name_of(Some(&json!(on))).chars().take(200).collect(),
            _ => String::new(),
        };
        if keeper.is_none() && named.is_empty() {
            return no(404, BOT_GONE);
        }
        let paired = caller.pairing().is_some();
        let Some(submitter) = submitter_of(caller).filter(|_| !paired || link.setup.is_some())
        else {
            return no(403, "Use a paired Kuvo client to hold this change.");
        };
        let scope = link
            .setup
            .as_ref()
            .filter(|(_, managed)| *managed || paired)
            .map(|(id, _)| json!({ "setup": id, "submitter": submitter }));
        let computer = keeper.map_or_else(|| named.clone(), |peer| peer.name.clone());
        let checked = match &given {
            Given::Change(change) => {
                if change.get("work").is_some() && change.is_object() {
                    return no(
                        409,
                        &format!(
                            "{computer} isn’t connected: change its work settings once it’s back."
                        ),
                    );
                }
                match self.checked_change(change) {
                    Ok(change) => Some(change),
                    Err(error) => return no(400, error),
                }
            }
            Given::Delete => None,
        };
        let cant = format!(
            "{} can’t keep it now. Try again in a moment.",
            self.inner.computer
        );
        let Some(_lock) = self.held_lock().await else {
            return no(503, &cant);
        };
        // A setup change may have replaced the sealing key while
        // this request waited for the held edits lock.
        if !self.link().is_some_and(|current| current.secret == link.secret && current.setup == link.setup) {
            return no(503, &cant);
        }
        let now = now_ms();
        let before = match self.read_held(bot, &link) {
            Ok(before) => before.filter(|before| Self::stopped_why(before, &link).is_none()),
            Err(error) => return no(503, &format!("Couldn't read the existing held change: {error}")),
        };
        if before.as_ref().is_some_and(|before| before.scope != scope) {
            return no(
                409,
                "A different device's change is still held for this bot. Check the held change before editing here.",
            );
        }
        let known = Self::known_elsewhere(&view, now)
            .remove(bot)
            .or_else(|| before.as_ref().and_then(|before| before.known.clone()));
        if before.as_ref().is_some_and(Held::deletes) && checked.is_some() {
            return no(
                404,
                &format!("That bot is deleted: it goes from {computer} once it’s back."),
            );
        }
        let mut change = before
            .as_ref()
            .and_then(|before| before.change.clone())
            .unwrap_or_default();
        let mut times = before
            .as_ref()
            .and_then(|before| before.times.clone())
            .unwrap_or_default();
        if let Some(checked) = &checked {
            // (A model given without an effort runs at its own: an effort held for the model it
            // had doesn't go on to the new one.)
            if checked.contains_key("model") && !checked.contains_key("effort") {
                change.remove("effort");
                times.remove("effort");
            }
            if checked.contains_key("job") {
                for field in ["jobLine", "jobDetails"] {
                    if !checked.contains_key(field) {
                        change.remove(field);
                        times.remove(field);
                    }
                }
            }
            for (field, value) in checked {
                change.insert(field.clone(), value.clone());
                times.insert(field.clone(), json!(now));
            }
            if Value::Object(change.clone()).to_string().len() > MOST_CHANGE {
                return no(400, "That’s too much to change at once.");
            }
        }
        let held = Held {
            id: new_edit_id(),
            bot: bot.to_owned(),
            to: keeper.map(|peer| encode(&peer.key)).unwrap_or_default(),
            on: keeper.is_none().then_some(named),
            change: checked.is_some().then_some(change),
            times: checked.is_some().then_some(times),
            delete: checked.is_none().then_some(true),
            scope,
            since: before.as_ref().map_or(now, |before| before.since),
            at: now,
            known,
            stopped: None,
            seal: None,
        };
        let refused = match self.read_refused(now, &link) {
            Ok(refused) => refused,
            Err(error) => return no(503, &format!("Couldn't read earlier bot edit refusals: {error}")),
        };
        let held = match self.write_held(held, &link) {
            Ok(held) => held,
            Err(error) => {
                eprintln!("Kuvo could not keep a bot edit: {error}");
                return no(503, &cant);
            }
        };
        self.state().sent.lock().expect("sent").remove(bot);
        self.state()
            .not_there
            .lock()
            .expect("not there")
            .remove(bot);
        if let Err(error) = self.drop_refusal(bot, refused, &link) {
            // The edit is already durable; don't pretend to have cleared its earlier refusal.
            self.changed();
            self.send_held_soon();
            return no(503, &format!("The edit was kept, but its earlier refusal couldn't be cleared: {error}"));
        }
        let said = Self::view_of(&view, &held, &link, &Self::known_elsewhere(&view, now));
        drop(_lock);
        self.changed();
        self.send_held_soon();
        Ok((202, json!({ "held": said })))
    }

    fn state(&self) -> &State {
        &self.inner.held
    }

    /// A change as Edit Bot gives it, checked as far as this box can without the bot.
    fn checked_change(&self, given: &Value) -> Result<Map<String, Value>, &'static str> {
        let given = given.as_object().ok_or("That isn’t a change to a bot.")?;
        let mut change: Map<String, Value> = FIELDS
            .iter()
            .filter_map(|field| Some(((*field).to_owned(), given.get(*field)?.clone())))
            .collect();
        if change.is_empty() {
            return Err("That isn’t a change to a bot.");
        }
        if change.contains_key("name") {
            let name = plain_name_of(change.get("name"));
            if name.is_empty() {
                return Err(kuvo_protocol::bot_words::NEEDS_NAME);
            }
            change.insert("name".into(), json!(name));
        }
        if change.contains_key("look") && !kuvo_peers::directory::Look::fits(change.get("look")) {
            return Err("That isn’t a look a bot can have.");
        }
        if change
            .get("personality")
            .is_some_and(|it| !it.is_null() && !it.is_string())
        {
            return Err("That isn’t a personality.");
        }
        if let Some(job) = change.get("job") {
            given_job(job)?;
        }
        given_job_fields(&change)?;
        if change
            .get("model")
            .is_some_and(|model| super::make::bot_model(model).is_none())
        {
            return Err("That isn’t a model.");
        }
        if change
            .get("effort")
            .is_some_and(|it| !it.is_null() && !it.is_string())
        {
            return Err("That isn’t an effort.");
        }
        Ok(change)
    }

    /// The computer that keeps a bot's settings, where that's another of yours (a move finished
    /// there): its key.
    pub(super) fn owner_elsewhere(&self, bot: &str) -> Option<String> {
        let view = self.inner.peers.view();
        let owner = view.owner_of(RecordScope::Bot, bot, self.inner.peers.now())?;
        (!owner.local)
            .then(|| owner.key.map(|key| encode(&key)))
            .flatten()
    }

    pub(crate) fn owned_elsewhere(&self, bot: &str) -> bool {
        let view = self.inner.peers.view();
        view.owner_of(RecordScope::Bot, bot, self.inner.peers.now())
            .is_some_and(|owner| !owner.local)
    }

    /// What Delete is refused with while `bot` is moving: as this computer's own record of the
    /// move has it, or, for a bot that isn't here, as the computer moving it told this one. It's
    /// deleted once it's on one computer again, so a delete never goes to the one it's leaving.
    pub(super) fn deleting_while_moving(&self, bot: &str) -> Option<String> {
        let view = self.inner.peers.view();
        let here = BotHere::read_any(&self.inner.bots, bot);
        let to = kuvo_peers::moves::bot_moving_here(&self.inner.run, bot)
            .or_else(|| here.as_ref().filter(|here| here.moving()).map(|_| String::new()))
            .or_else(|| {
                let elsewhere = here.is_none() && !self.inner.bots.join(bot).exists();
                elsewhere.then(|| kuvo_peers::moves::bot_moving_elsewhere(&view, bot, self.inner.peers.now())).flatten()
            })?;
        let computer = if view.roster.here.is_some_and(|here| encode(&here) == to) {
            self.inner.computer.clone()
        } else {
            view.roster.members.iter()
                .find(|peer| encode(&peer.key) == to)
                .map(|peer| plain_name_of(Some(&json!(peer.name))))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "another computer".into())
        };
        Some(kuvo_protocol::bot_words::deleting_while_moving(&computer))
    }

    /// Whether a move this computer takes part in has `bot` now: on its way here, or away.
    fn moving_here(&self, bot: &str) -> bool {
        kuvo_peers::moves::bot_moving_here(&self.inner.run, bot).is_some()
            || BotHere::read_any(&self.inner.bots, bot).is_some_and(|here| here.moving())
    }

    /// Whether a change to `bot` is held for another of your computers rather than made here: one
    /// that isn't here, or whose settings another keeps.
    pub(super) fn lives_elsewhere(&self, bot: &str) -> bool {
        BotHere::read_any(&self.inner.bots, bot).is_none() || self.owned_elsewhere(bot)
    }

    fn send_held_soon(&self) {
        self.state().nudge.notify_one();
    }

    /// Recover once, then react to edits, their recipients and answers. Only an
    /// actually transmitted edit waiting for an answer has a resend deadline.
    pub fn follow_held(
        &self,
        owners: ownership::Handle,
        relay: RelayHandle,
    ) -> tokio::task::JoinHandle<()> {
        let events = relay.subscribe();
        let changes = owners.changes();
        let _ = self.state().reach.set(Reach { owners, relay });
        let bots = self.clone();
        tokio::spawn(async move {
            let Some(mut events) = events else { return; };
            let mut changes = std::pin::pin!(changes);
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            files.set_targets(vec![bots.inner.run.join(kuvo_store::link::NAME)], vec![(bots.held_dir(), false)]);
            let mut readers = bots.inner.peers.clone();
            let mut view = readers.view();
            let (mut pending, mut next) = bots.send_held(now_ms()).await;
            loop {
                let reconsider = tokio::select! {
                    _ = wait_retry(next) => true,
                    _ = files.changed() => true,
                    _ = bots.state().nudge.notified() => true,
                    change = changes.next() => if change.is_none() { return; } else { pending },
                    result = readers.changed() => {
                        if result.is_err() { return; }
                        let current = readers.view();
                        let relevant = pending && bot_recipients_changed(&view, &current);
                        view = current;
                        relevant
                    }
                    event = events.recv() => match event {
                        Ok(event) => match event.as_ref() {
                            RelayEvent::Connected(_) => pending,
                            RelayEvent::Mail { key, envelope, .. } => {
                                bots.take_mail(encode(key.as_slice()), &envelope.0).await;
                                // Answers can change the outstanding resend deadline even without a file write.
                                pending && envelope.0.contains_key("botEdited")
                            }
                            _ => false
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => pending,
                        Err(_) => return,
                    },
                };
                if reconsider {
                    (pending, next) = bots.send_held(now_ms()).await;
                }
            }
        })
    }

    async fn mail(&self, to: &str, payload: Value) {
        let Some(reach) = self.state().reach.get() else {
            return;
        };
        let view = self.inner.peers.view();
        let Some(peer) = view
            .roster
            .members
            .iter()
            .find(|peer| encode(&peer.key) == to)
        else {
            return;
        };
        let mut payload = payload.as_object().cloned().unwrap_or_default();
        payload.insert("at".into(), json!(now_ms()));
        let Some(host) = peer.host() else {
            return;
        };
        let _ = reach.relay.sender.mail(host, Envelope(payload)).await;
    }

    fn authority(&self, submitter: Option<&Value>) -> PairingState {
        match submitter.and_then(submitter_of_value) {
            Some(None) => PairingState::Allowed,
            Some(Some((key, pairing))) => match (
                self.state().reach.get(),
                kuvo_wire::keys::decode_exact(&key),
            ) {
                (Some(reach), Some(key)) => reach.owners.current_pairing(&key, &pairing),
                _ => PairingState::Revoked,
            },
            None => PairingState::Revoked,
        }
    }

    /// What's held here, sent to each computer it's for: again each minute until it answers (a
    /// scoped one each few seconds), at once when it's back. One whose bot another of your computers
    /// lists now goes there instead. Only to a computer that takes it.
    async fn send_held(&self, now: i64) -> (bool, Option<Instant>) {
        if self.state().reach.get().is_none() {
            return (false, None);
        }
        let mut next = None;
        let mut pending = false;
        let Some(link) = self.link() else { return (false, None) };
        let view = self.inner.peers.view();
        for mut held in self.all_held(&link) {
            if Self::stopped_why(&held, &link).is_some() {
                continue;
            }
            pending = true;
            let authority = held
                .scope
                .as_ref()
                .map(|scope| self.authority(scope.get("submitter")));
            if authority == Some(PairingState::Checking) {
                continue;
            }
            // (The bot came here meanwhile, its move over: it's deleted here, not sent on.)
            if held.deletes()
                && authority != Some(PairingState::Revoked)
                && !self.lives_elsewhere(&held.bot)
                && self.deleting_while_moving(&held.bot).is_none()
            {
                match self.delete(&held.bot).await {
                    Ok(_) | Err((404, _)) => self.retire_held(&held, &link).await,
                    Err((_, why)) => {
                        eprintln!("Kuvo could not delete a bot as you asked while it was away: {why}");
                        sooner(&mut next, Duration::from_millis(AGAIN_AFTER as u64));
                    }
                }
                continue;
            }
            // (On its way here: it's deleted here once it's arrived, not sent to the one it left.)
            if held.deletes() && self.moving_here(&held.bot) {
                sooner(&mut next, Duration::from_millis(SCOPED_AGAIN_AFTER as u64));
                continue;
            }
            let lists = |key: &str| {
                view.announcement(key).is_some_and(|told| {
                    told.list
                        .iter()
                        .any(|agent| agent.id.as_deref() == Some(held.bot.as_str()))
                })
            };
            let still_there = !held.to.is_empty()
                && view
                    .roster
                    .members
                    .iter()
                    .any(|peer| encode(&peer.key) == held.to)
                && lists(&held.to);
            let keeper = (!still_there)
                .then(|| Self::keeper_of(&view, &held.bot, held.on.as_deref(), None))
                .flatten()
                .map(|peer| encode(&peer.key));
            if let Some(keeper) = keeper.filter(|keeper| *keeper != held.to) {
                let Some(_lock) = self.held_lock().await else {
                    sooner(&mut next, Duration::from_secs(5));
                    continue;
                };
                match self.read_held(&held.bot, &link) {
                    Ok(Some(now)) if now.id == held.id => (),
                    Ok(_) => continue,
                    Err(error) => {
                        eprintln!("Kuvo could not read a held bot edit: {error}");
                        continue;
                    }
                }
                let moved = Held {
                    to: keeper,
                    on: None,
                    ..held.clone()
                };
                let moved = match self.write_held(moved, &link) {
                    Ok(moved) => moved,
                    Err(error) => {
                        eprintln!("Kuvo could not keep a moved bot edit: {error}");
                        sooner(&mut next, Duration::from_secs(5));
                        continue;
                    }
                };
                held = moved;
                self.state().sent.lock().expect("sent").remove(&held.bot);
                self.changed();
            }
            let peer = view.roster.members.iter().find(|peer| encode(&peer.key) == held.to);
            let features = Self::features_of(&view, &held.to);
            let takes = |feature: &str| features.iter().any(|each| each == feature);
            if !view.relay_connected || peer.and_then(Member::host).is_none()
                || peer.is_some_and(|peer| view.away(&peer.key) || view.on_standby(&peer.key, now))
            {
                // Forget only this recipient's throttle while it is actually away;
                // the next reach event sends it immediately, not every agents heartbeat.
                self.state().sent.lock().expect("sent").remove(&held.bot);
                continue;
            }
            if !takes(HELD_FEATURE)
                || missing_feature(held.change.as_ref(), &features).is_some()
                || (held.scope.is_some() && !takes(SUBMITTER_FEATURE))
            {
                // A held edit for an away computer is not a periodic mail job.
                continue;
            }
            let again = Duration::from_millis(if held.scope.is_some() { SCOPED_AGAIN_AFTER } else { AGAIN_AFTER } as u64);
            let last = self.state().sent.lock().expect("sent").get(&held.bot).cloned();
            if let Some((_, at)) = last.filter(|(id, _)| *id == held.id) {
                let left = again.saturating_sub(at.elapsed());
                if !left.is_zero() {
                    sooner(&mut next, left);
                    continue;
                }
            }
            let mut edit = json!({ "id": held.id, "bot": held.bot });
            if held.deletes() {
                edit["delete"] = json!(true);
            } else {
                // (How long ago each field was given, not when: the computers' clocks may differ.)
                let ages: Map<String, Value> = held
                    .times
                    .iter()
                    .flatten()
                    .filter_map(|(field, at)| {
                        Some((field.clone(), json!((now - at.as_i64()?).max(0))))
                    })
                    .collect();
                edit["change"] = json!(held.change);
                edit["ages"] = Value::Object(ages);
            }
            edit["at"] = json!(held.at);
            let payload = match &held.scope {
                Some(scope) => {
                    edit["scope"] = scope.clone();
                    if authority == Some(PairingState::Revoked) {
                        edit["replayOnly"] = json!(true);
                    }
                    json!({ "scopedBotEdit": edit })
                }
                None => json!({ "botEdit": edit }),
            };
            self.mail(&held.to, payload).await;
            self.state()
                .sent
                .lock()
                .expect("sent")
                .insert(held.bot.clone(), (held.id.clone(), Instant::now()));
            sooner(&mut next, again);
        }
        (pending, next)
    }

    /// A held edit done here: let go, unless it changed meanwhile.
    async fn retire_held(&self, held: &Held, link: &HeldLink) {
        let Some(_lock) = self.held_lock().await else { return };
        match self.read_held(&held.bot, link) {
            Ok(Some(now)) if now.id == held.id => {}
            Ok(_) => return,
            Err(error) => {
                eprintln!("Kuvo could not read a held bot edit: {error}");
                return;
            }
        }
        if let Err(error) = remove_if_present(&self.held_file(&held.bot)) {
            eprintln!("Kuvo could not retire a held bot edit: {error}");
            return;
        }
        self.state().not_there.lock().expect("not there").remove(&held.bot);
        self.state().sent.lock().expect("sent").remove(&held.bot);
        drop(_lock);
        self.changed();
    }

    /// An overdue round can run before the first edit arrives after a restart.
    /// Ask each connected computer about its outbox before taking any firing
    /// locks. An answer only defers work. The signed edit still goes through
    /// the normal ownership, authorization and receipt checks.
    /// `first`: this computer just started or woke, so its connection may only be on its way, and
    /// is waited for a moment.
    pub(crate) async fn scheduled_deletes(&self, first: bool) -> Option<HashSet<String>> {
        let mut blocked = HashSet::new();
        let guest = kuvo_os::rental::wake_stamp().is_some();
        let mut pending_reads = false;
        let view = self.inner.peers.view();
        // Disconnection is not a deletion. Local intents are checked under
        // the firing locks even when there is no relay or no peer reply.
        // So while this computer is offline, a bot deleted on another one still does what's due.
        if !view.relay_connected && !first { return Some(blocked); }
        let mut waiting: HashMap<_, _> = view.roster.members.iter()
            .filter(|peer| !view.on_standby(&peer.key, self.inner.peers.now()))
            .filter_map(Member::host).map(|host| (host.key, host.address)).collect();
        if waiting.is_empty() { return Some(blocked); }
        let Some(mut events) = self.state().reach.get().and_then(|reach| reach.relay.subscribe())
            else { return Some(blocked) };
        let request = new_edit_id();
        // Older peers send the edit itself on reconnect instead of answering.
        let budget = if waiting.keys().any(|key| view.lacks(key, BOT_DELETE_CHECK)) {
            Duration::from_secs(5)
        } else if first {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(1)
        };
        let check = async {
            let mut reader = self.inner.peers.clone();
            if !reader.view().relay_connected {
                tokio::select! {
                    () = connected(&mut events) => {},
                    () = async { while !reader.view().relay_connected && reader.changed().await.is_ok() {} } => {},
                }
            }
            let mut ask = true;
            while !waiting.is_empty() {
                if std::mem::take(&mut ask) {
                    for key in waiting.keys() {
                        self.mail(&encode(key), json!({"askBotDeletes": request})).await;
                    }
                }
                let Ok(event) = events.recv().await else { break };
                match event.as_ref() {
                    RelayEvent::Unreachable(address) | RelayEvent::Gone { address, .. } => {
                        waiting.retain(|_, peer| peer != address);
                    }
                    // (A computer that wakes ends its old connection first, and the question with it.)
                    RelayEvent::Disconnected(_) => {
                        connected(&mut events).await;
                        ask = true;
                    }
                    RelayEvent::Mail { key, envelope, .. } if waiting.contains_key(key) => {
                        let Some(answer) = envelope.0.get("botDeletes") else { continue };
                        if answer["request"] != request { continue; }
                        let Some(ids) = answer["ids"].as_array() else { continue };
                        pending_reads |= guest && answer["reads"] == true;
                        blocked.extend(ids.iter().filter_map(Value::as_str).filter(|id| is_bot(id)).map(str::to_owned));
                        waiting.remove(key);
                    }
                    _ => {}
                }
            }
        };
        // A timeout isn't proof of an empty outbox. If a connected sender
        // still owes this guest an answer, leave the jobs due for the next
        // round. An absent sender or an older peer doesn't block them.
        let checked = checked_before_firing(guest, budget, check).await;
        let view = self.inner.peers.view();
        if pending_reads || (!checked && (!view.relay_connected ||
            waiting.keys().any(|key| view.roster.member(key).is_some() && !view.away(key)
                && !view.lacks(key, BOT_DELETE_CHECK))))
        {
            return None;
        }
        Some(blocked)
    }

    async fn take_mail(&self, sender: String, payload: &Map<String, Value>) {
        let view = self.inner.peers.view();
        if !view
            .roster
            .members
            .iter()
            .any(|peer| encode(&peer.key) == sender)
        {
            return;
        }
        if let Some(request) = payload.get("askBotDeletes").and_then(Value::as_str).filter(|id| is_edit(id))
            && let Some(link) = self.link()
        {
            // A guest's first scheduled round must also wait for job and model changes.
            // This answer only defers a run. The signed edit still decides what changes.
            let guest = view.roster.members.iter().any(|peer|
                encode(&peer.key) == sender && view.wakes_by_itself(&peer.key));
            let ids: Vec<_> = self.all_held(&link).into_iter()
                .filter(|held| held.to == sender && (guest || held.deletes()) && Self::stopped_why(held, &link).is_none())
                .map(|held| held.bot).collect();
            let mut answer = json!({"botDeletes": {"request": request, "ids": ids}});
            if guest && view.reads_pending(&sender) {
                // The sender keeps the turn ids. Don't let the guest's first
                // scheduled round get ahead of the owner's receipt.
                answer["botDeletes"]["reads"] = json!(true);
            }
            self.mail(&sender, answer).await;
            if !ids.is_empty() { self.send_held_soon(); }
        }
        let scoped = payload.get("scopedBotEdit").filter(|edit| edit.is_object());
        if let Some(edit) =
            scoped.or_else(|| payload.get("botEdit").filter(|edit| edit.is_object()))
        {
            let bots = self.clone();
            let (sender, edit, scoped) = (sender.clone(), edit.clone(), scoped.is_some());
            tokio::spawn(async move { bots.take_bot_edit(&sender, &edit, scoped).await });
        }
        if let Some(answer) = payload.get("botEdited").filter(|answer| answer.is_object()) {
            self.take_bot_edited(&sender, answer, now_ms()).await;
        }
    }

    /// The answer from the computer a held edit went to, from that computer only: done, it's let
    /// go; refused for good, let go and said; one it can't take now goes again. A bot no longer
    /// there: a delete is done; a change goes to the computer that lists it now, or is refused.
    async fn take_bot_edited(&self, sender: &str, given: &Value, now: i64) {
        let (Some(id), Some(bot)) = (given["id"].as_str(), given["bot"].as_str()) else {
            return;
        };
        let Some(status) = given["status"]
            .as_u64()
            .filter(|status| (200..=599).contains(status))
        else {
            return;
        };
        if !is_edit(id) || !is_bot(bot) {
            return;
        }
        let Some(link) = self.link() else { return };
        let Some(_lock) = self.held_lock().await else {
            return;
        };
        let held = match self.read_held(bot, &link) {
            Ok(Some(held)) if held.id == id && held.to == sender => held,
            Ok(_) => return,
            Err(error) => {
                eprintln!("Kuvo could not read the answered bot edit: {error}");
                return;
            }
        };
        let state = self.state();
        let changed;
        if status == 409 || status >= 500 {
            state
                .sent
                .lock()
                .expect("sent")
                .insert(bot.into(), (held.id, Instant::now()));
            return;
        }
        // (Not there because it's come here, or is on its way: it's deleted here.)
        if status == 404 && held.deletes() && (self.inner.bots.join(bot).exists() || self.moving_here(bot)) {
            state
                .sent
                .lock()
                .expect("sent")
                .insert(bot.into(), (held.id, Instant::now()));
            return;
        }
        let view = self.inner.peers.view();
        if status == 404 && !held.deletes() {
            let tries = state
                .not_there
                .lock()
                .expect("not there")
                .get(bot)
                .copied()
                .unwrap_or(0)
                + 1;
            if tries < NOT_THERE_TRIES {
                state
                    .not_there
                    .lock()
                    .expect("not there")
                    .insert(bot.into(), tries);
                // (Moved meanwhile: it goes where the bot is now, as a new edit.)
                if let Some(keeper) = Self::keeper_of(&view, bot, None, Some(sender)) {
                    let moved = Held {
                        id: new_edit_id(),
                        to: encode(&keeper.key),
                        ..held
                    };
                    match self.write_held(moved, &link) {
                        Ok(_) => {
                            state.sent.lock().expect("sent").remove(bot);
                            drop(_lock);
                            self.changed();
                            self.send_held_soon();
                        }
                        Err(error) => eprintln!("Kuvo could not keep a moved bot edit: {error}"),
                    }
                    return;
                }
                state
                    .sent
                    .lock()
                    .expect("sent")
                    .insert(bot.into(), (held.id, Instant::now()));
                return;
            }
        }
        if status == 403 && held.scope.is_some() {
            let stopped = given["message"]
                .as_str()
                .map_or(SUBMITTER_REVOKED.to_owned(), |message| {
                    message.chars().take(500).collect()
                });
            changed = match self.write_held(Held { stopped: Some(stopped), ..held }, &link) {
                Ok(_) => true,
                Err(error) => {
                    eprintln!("Kuvo could not keep a stopped bot edit: {error}");
                    false
                }
            };
        } else {
            let why: String = given["message"]
                .as_str()
                .map(|message| {
                    plain_name_of(Some(&json!(message)))
                        .chars()
                        .take(500)
                        .collect()
                })
                .unwrap_or_default();
            // (Done: but for some of it, said.)
            let said = !((status < 300 && why.is_empty()) || (status == 404 && held.deletes()));
            if said {
                let computer = Self::name_of(&view, &held);
                let why = if why.is_empty() {
                    why
                } else {
                    format!(" {why}")
                };
                let message = if held.deletes() {
                    format!("{computer} didn’t delete the bot as you asked while it was away.{why}")
                } else if status < 300 {
                    format!(
                        "{computer} didn’t take all the changes you made while it was away.{why}"
                    )
                } else {
                    format!("{computer} didn’t take the changes you made while it was away.{why}")
                };
                let known = Self::known_elsewhere(&view, now)
                    .remove(bot)
                    .or(held.known.clone());
                let mut refusal = json!({ "bot": bot, "box": held.to, "computer": computer });
                if let Some(known) = known.filter(|known| known["name"].is_string()) {
                    refusal["name"] = known["name"].clone();
                    if let Some(look) = known.get("look") {
                        refusal["look"] = look.clone();
                    }
                }
                refusal["message"] = json!(message);
                refusal["at"] = json!(now);
                let mut refused = vec![refusal];
                let saved = self.read_refused(now, &link).and_then(|previous| {
                    refused.extend(previous.into_iter().filter(|each| each["bot"] != bot));
                    self.write_refused(refused, &link)
                });
                if let Err(error) = saved {
                    // Keep the original edit until its answer can be kept.
                    eprintln!("Kuvo could not keep a refused bot edit: {error}");
                    return;
                }
            }
            if let Err(error) = remove_if_present(&self.held_file(bot)) {
                eprintln!("Kuvo could not retire an answered bot edit: {error}");
                return;
            }
            state.not_there.lock().expect("not there").remove(bot);
            state.sent.lock().expect("sent").remove(bot);
            changed = true;
        }
        drop(_lock);
        if changed {
            self.changed();
        }
    }

    fn refused_file(&self) -> PathBuf {
        self.held_dir().join("refused.json")
    }

    fn read_refused(&self, now: i64, link: &HeldLink) -> io::Result<Vec<Value>> {
        let file = self.refused_file();
        let Some(bytes) = kuvo_store::files::read(&file)? else {
            return Ok(Vec::new());
        };
        let kept: Value = serde_json::from_slice(&bytes)?;
        let refused = kept["refused"].as_array()
            .filter(|_| sealed(kept["seal"].as_str(), &kept["refused"], link))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Unrecognized refused bot edits"))?;
        if refused.iter().any(|each| {
            !["bot", "box", "computer", "message"].iter().all(|key| each[*key].is_string())
                || each["at"].as_i64().is_none()
        }) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Unrecognized refused bot edit"));
        }
        Ok(refused
            .iter()
            .filter(|each| each["at"].as_i64().is_some_and(|at| now.saturating_sub(at) < REFUSAL_SHOWS))
            .cloned()
            .collect())
    }

    fn write_refused(&self, mut refused: Vec<Value>, link: &HeldLink) -> io::Result<()> {
        if refused.is_empty() {
            return remove_if_present(&self.refused_file());
        }
        refused.truncate(MOST_REFUSALS);
        let refused = Value::Array(refused);
        let secret = link.secret.as_ref().ok_or_else(|| io::Error::other("The computer's secret isn't available"))?;
        let seal = seal_with(&refused, secret);
        write_private(
            &self.refused_file(),
            &json!({ "refused": refused, "seal": seal }).to_string(),
        )
    }

    fn drop_refusal(&self, bot: &str, refused: Vec<Value>, link: &HeldLink) -> io::Result<()> {
        if refused.iter().any(|each| each["bot"] == bot) {
            self.write_refused(
                refused
                    .into_iter()
                    .filter(|each| each["bot"] != bot)
                    .collect(),
                link,
            )?;
        }
        Ok(())
    }

    fn taken_file(&self) -> PathBuf {
        self.inner.run.join("bots-held-taken.json")
    }

    fn read_taken(&self, now: i64) -> io::Result<Map<String, Value>> {
        let Some(bytes) = kuvo_store::files::read(&self.taken_file())? else {
            return Ok(Map::new());
        };
        let kept: Map<String, Value> = serde_json::from_slice(&bytes)?;
        if kept.values().any(|each| each["until"].as_i64().is_none()
            || !each["status"].as_u64().is_some_and(|status| (200..=599).contains(&status))) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Unrecognized bot edit receipt"));
        }
        Ok(kept.into_iter()
            .filter(|(_, each)| {
                each["until"].as_i64().is_some_and(|until| until > now)
                    && each["status"].is_number()
            })
            .collect())
    }

    fn keep_taken(&self, key: &str, taken: Value, now: i64) -> io::Result<()> {
        // Serialize different edits' reads and writes, and retain the exact
        // already-applied answer in memory until it has been durably published.
        let mut pending = self.state().pending_receipts.lock().expect("pending receipts");
        pending.insert(key.into(), taken.clone());
        let mut kept = self.read_taken(now)?;
        kept.remove(key);
        kept.insert(key.into(), taken);
        // Discard the oldest expiry, never the just-saved receipt.
        while kept.len() > MOST_TAKEN {
            let oldest = kept.iter().filter(|(id, _)| id.as_str() != key)
                .min_by_key(|(_, each)| each["until"].as_i64())
                .map(|(id, _)| id.clone());
            let Some(oldest) = oldest else { break };
            kept.remove(&oldest);
        }
        write_private(&self.taken_file(), &Value::Object(kept).to_string())?;
        pending.remove(key);
        Ok(())
    }

    /// An edit another of your computers held for this one, done here as a client's would be,
    /// once for each id, and answered; one sent again is answered as it went. One this box can't do
    /// now (the bot moving, its engine starting) isn't remembered: it's done when it comes again.
    async fn take_bot_edit(&self, sender: &str, given: &Value, scoped: bool) {
        let (Some(id), Some(bot)) = (given["id"].as_str(), given["bot"].as_str()) else {
            return;
        };
        if !is_edit(id) || !is_bot(bot) || (given["delete"] != true && !given["change"].is_object())
        {
            return;
        }
        let answer = |status: u16, message: Option<String>| {
            let mut edited = json!({ "id": id, "bot": bot, "status": status });
            if let Some(message) = message {
                edited["message"] = json!(message);
            }
            json!({ "botEdited": edited })
        };
        let now = now_ms();
        let key = format!("{sender} {id}");
        let Some(_taking) = Taking::claim(&self.state().taking, &key) else {
            return;
        };
        let kept = match self.read_taken(now) {
            Ok(kept) => kept,
            Err(error) => {
                eprintln!("Kuvo could not read the bot edit receipts: {error}");
                return self.mail(sender, answer(503, Some("Couldn't read previous edit receipts. Try again.".into()))).await;
            }
        };
        let pending = self.state().pending_receipts.lock().expect("pending receipts").get(&key).cloned();
        if let Some(taken) = pending {
            let message = taken["message"].as_str().map(str::to_owned);
            let status = taken["status"].as_u64().unwrap_or(200) as u16;
            let answer = match self.keep_taken(&key, taken, now) {
                Ok(()) => answer(status, message),
                Err(error) => {
                    eprintln!("Kuvo could not keep a bot edit receipt: {error}");
                    answer(503, Some("Couldn't keep the edit receipt. Try again.".into()))
                }
            };
            return self.mail(sender, answer).await;
        }
        if let Some(kept) = kept.get(&key) {
            let message = kept["message"].as_str().map(str::to_owned);
            let status = kept["status"].as_u64().unwrap_or(200) as u16;
            return self.mail(sender, answer(status, message)).await;
        }
        // Bound unsaved receipts without dropping any; an existing receipt
        // must be saved before this computer can accept more at the limit.
        let full = self.state().pending_receipts.lock().expect("pending receipts").len() >= MOST_TAKEN;
        if full {
            return self.mail(sender, answer(503, Some("Previous edit receipts couldn't be kept. Try again.".into()))).await;
        }
        let scope = given.get("scope").filter(|_| scoped);
        let Some(link) = self.link() else { return };
        let setup = link.setup.map(|(id, _)| id);
        if scoped
            && (scope
                .and_then(|scope| submitter_of_value(&scope["submitter"]))
                .is_none()
                || scope.and_then(|scope| scope["setup"].as_str()) != setup.as_deref())
        {
            return;
        }
        let authority = || {
            let Some(link) = self.link() else { return PairingState::Checking };
            if !scoped {
                return if link.setup.is_some_and(|(_, managed)| managed) {
                    PairingState::Checking
                } else {
                    PairingState::Allowed
                };
            }
            let peer = self
                .inner
                .peers
                .view()
                .roster
                .members
                .iter()
                .any(|peer| encode(&peer.key) == sender);
            if scope.and_then(|scope| scope["setup"].as_str())
                != link.setup.as_ref().map(|(id, _)| id.as_str())
                || !peer
                || given["replayOnly"] == true
            {
                return PairingState::Revoked;
            }
            self.authority(scope.and_then(|scope| scope.get("submitter")))
        };
        match authority() {
            PairingState::Allowed => {}
            PairingState::Checking if scoped => return,
            PairingState::Checking => {
                return self
                    .mail(sender, answer(403, Some(SUBMITTER_UNKNOWN.into())))
                    .await;
            }
            PairingState::Revoked => {
                return self
                    .mail(sender, answer(403, Some(SUBMITTER_REVOKED.into())))
                    .await;
            }
        }
        let admit = || matches!(authority(), PairingState::Allowed);
        let admit: &(dyn Fn() -> bool + Send + Sync) = &admit;
        let mut done = if given["delete"] == true {
            if let Some(moving) = self.deleting_while_moving(bot) {
                Err((409, moving))
            } else if self.owned_elsewhere(bot) {
                moved()
            } else {
                self.delete(bot).await.map(|value| (200, value))
            }
        } else {
            self.take_change(bot, given, scoped.then_some(admit)).await
        };
        if done.as_ref().is_err_and(|(status, _)| *status >= 500)
            && matches!(authority(), PairingState::Revoked)
        {
            done = Err((403, SUBMITTER_REVOKED.into()));
        }
        let (mut status, mut message) = match done {
            Ok((status, value)) => (status, value["message"].as_str().map(str::to_owned)),
            Err((status, message)) => (status, Some(message)),
        };
        // (Not one it couldn't do now, nor a change for a bot not here yet.)
        if status != 409 && status < 500 && !(status == 404 && given["delete"] != true) {
            let mut taken = json!({ "until": now + TAKEN_MEMORY, "status": status });
            if let Some(message) = &message {
                taken["message"] = json!(message);
            }
            if let Err(error) = self.keep_taken(&key, taken, now) {
                eprintln!("Kuvo could not keep a bot edit receipt: {error}");
                status = 503;
                message = Some("Couldn't keep the edit receipt. Try again.".into());
            }
        }
        self.mail(sender, answer(status, message)).await;
    }

    /// Only what was given after it last changed here (a change made here meanwhile stays), and
    /// never its work settings; when each was given worked out from how long ago the holder said.
    async fn take_change(
        &self,
        bot: &str,
        given: &Value,
        authorize: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Answer {
        if self.owned_elsewhere(bot) {
            return moved();
        }
        let clock = now_ms();
        let mut times: Map<String, Value> = given["ages"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(field, age)| {
                Some((field.clone(), json!(clock - age.as_f64()?.max(0.0) as i64)))
            })
            .collect();
        let mut change = given["change"].as_object().cloned().unwrap_or_default();
        // A whole job from an older sender may be fresh for only one of its fields.
        if let Some(legacy) = change.get("job").and_then(|job| given_job(job).ok()) {
            for (field, value) in [("jobLine", legacy.line), ("jobDetails", legacy.details)] {
                if change.contains_key(field) {
                    continue;
                }
                change.insert(field.into(), json!(value));
                if let Some(at) = times.get("job").cloned() {
                    times.insert(field.into(), at);
                }
            }
            change.remove("job");
        }
        let edited = super::edit::edited_times(&self.inner.bots.join(bot))
            .map_err(|error| (if error.kind() == std::io::ErrorKind::NotFound { 404 } else { 503 }, error.to_string()))?;
        let at = |field: &str| edited.get(field).and_then(Value::as_i64).unwrap_or(0);
        // (An effort is its model's: one given before its model last changed here is stale too.)
        let last_edited = |field: &str| match field {
            "effort" => at("model").max(at("effort")),
            "jobLine" | "jobDetails" => at("job").max(at(field)),
            "job" => at("job").max(at("jobLine")).max(at("jobDetails")),
            _ => at(field),
        };
        let fresh: Vec<(String, Value)> = change
            .into_iter()
            .filter(|(field, _)| FIELDS.contains(&field.as_str()))
            .filter(|(field, _)| {
                times
                    .get(field)
                    .and_then(Value::as_i64)
                    .is_none_or(|given| given > last_edited(field))
            })
            .collect();
        // (An effort given with a model is that model's: not for the one it has once that model
        // isn't taken.)
        let model_given = given["change"].get("model").is_some();
        let taken: Vec<(String, Value)> =
            if model_given && !fresh.iter().any(|(field, _)| field == "model") {
                fresh
                    .into_iter()
                    .filter(|(field, _)| field != "effort")
                    .collect()
            } else {
                fresh
            };
        if taken.is_empty() {
            if super::here::BotHere::read(&self.inner.bots, bot).is_some_and(|here|
                here.described.get("jobPending") == Some(&Value::Bool(true)))
            {
                return self.change_as_of(bot, json!({}), Some(AsOf { times: &times, authorize })).await.map(|value| (200, value));
            }
            return Ok((200, json!({})));
        }
        self.change_what_it_can(bot, taken, &times, authorize).await
    }

    /// A held change done as far as it can be: whole, or, where that's refused for what's in it,
    /// each field on its own (a model with its effort), what's refused said.
    async fn change_what_it_can(
        &self,
        bot: &str,
        fields: Vec<(String, Value)>,
        times: &Map<String, Value>,
        authorize: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Answer {
        let as_of = || Some(AsOf { times, authorize });
        let change = |part: &[(String, Value)]| Value::Object(part.iter().cloned().collect());
        let whole = self
            .change_as_of(bot, change(&fields), as_of())
            .await
            .map(|value| (200, value));
        let refused_for_what = |answer: &Answer| matches!(answer, Err((400 | 422, _)));
        if fields.len() < 2 || !refused_for_what(&whole) {
            return whole;
        }
        let (together, apart): (Vec<_>, Vec<_>) =
            if fields.iter().any(|(field, _)| field == "model") {
                fields
                    .into_iter()
                    .partition(|(field, _)| field == "model" || field == "effort")
            } else {
                (Vec::new(), fields)
            };
        let mut parts: Vec<Vec<(String, Value)>> =
            apart.into_iter().map(|field| vec![field]).collect();
        if !together.is_empty() {
            parts.push(together);
        }
        if parts.len() < 2 {
            return whole;
        }
        let (mut took, mut refused) = (false, Vec::new());
        for part in parts {
            match self.change_as_of(bot, change(&part), as_of()).await {
                Err((status, message)) if status == 409 || status >= 500 => {
                    return Err((status, message));
                }
                Ok(_) => took = true,
                Err((_, message)) => refused.push(message),
            }
        }
        match took {
            true if refused.is_empty() => Ok((200, json!({}))),
            true => Ok((200, json!({ "message": refused.join(" ") }))),
            false => whole,
        }
    }
}

/// What a bot moved away answers: not here.
fn moved() -> Answer {
    Err((404, BOT_GONE.into()))
}

/// The bot a held edit or a refusal is for, as its computer says it now, else as known then.
fn bot_of(said: &mut Value, known: Option<&Value>) {
    let Some(known) = known else {
        return;
    };
    if let Some(name) = known["name"].as_str().filter(|name| !name.is_empty()) {
        said["name"] = json!(name);
    }
    if let Some(look) = known.get("look").filter(|look| look.is_object()) {
        said["look"] = look.clone();
    }
}

/// What an older computer would drop silently: the edit waits until it can take them.
fn missing_feature(
    change: Option<&Map<String, Value>>,
    features: &[String],
) -> Option<&'static str> {
    let change = change?;
    let takes = |feature: &str| features.iter().any(|each| each == feature);
    if change.contains_key("effort") && !takes(EFFORT_FEATURE) {
        return Some("an effort");
    }
    if (change.contains_key("jobLine") || change.contains_key("jobDetails"))
        && !takes(JOB_FIELDS_FEATURE)
    {
        return Some("separate Job and Instructions changes");
    }
    if change.get("look").and_then(|look| look.get("material")).and_then(Value::as_str).is_some_and(|material| material != kuvo_peers::directory::FLAT)
        && !takes(MATERIAL_FEATURE)
    {
        return Some("a material");
    }
    None
}

/// Who asked, as a held edit keeps it: this computer (its app, or a Mac over SSH), or a paired
/// device by its key and pairing; none for anything else that reaches its port.
fn submitter_of(caller: &Caller) -> Option<Value> {
    use kuvo_server::{LocalOrigin, Transport};
    if let Some(pairing) = caller.pairing() {
        return Some(
            json!({ "kind": "paired", "key": encode(&pairing.key), "pairing": pairing.id }),
        );
    }
    match caller.transport() {
        Transport::Http {
            origin: LocalOrigin::App | LocalOrigin::Mac,
            ..
        }
        | Transport::Ssh { .. }
        | Transport::AddressedSsh => Some(json!({ "kind": "computer" })),
        _ => None,
    }
}

/// A kept submitter: this computer (`None`), or a paired device's key and pairing.
fn submitter_of_value(value: &Value) -> Option<Option<(String, String)>> {
    match value["kind"].as_str()? {
        "computer" => Some(None),
        "paired" => Some(Some((
            value["key"].as_str()?.to_owned(),
            value["pairing"].as_str()?.to_owned(),
        ))),
        _ => None,
    }
}

/// The bots of your other computers as `kuvo/bots` says them: each as you left it (the name and
/// look a change held here gives it), marked `waiting` or `refused`; then any this box only holds
/// an edit for, or heard a refusal of, that no computer lists now (`unlisted`).
pub(super) fn elsewhere_said(
    listed: Vec<Value>,
    held: &[Value],
    refused: &[Value],
    here: impl Fn(&str) -> bool,
) -> Vec<Value> {
    let edit_of = |id: &str| held.iter().find(|each| each["bot"] == id);
    let refusal_of = |id: &str| refused.iter().any(|each| each["bot"] == id);
    let left = |said: &mut Value, edit: Option<&Value>| {
        if let Some(name) = edit
            .and_then(|edit| edit["change"]["name"].as_str())
            .filter(|name| !name.is_empty())
        {
            said["name"] = json!(name);
        }
        if let Some(look) = edit
            .map(|edit| &edit["change"]["look"])
            .filter(|look| kuvo_peers::directory::Look::fits(Some(look)))
        {
            // (A change from an app before materials leaves what the bot is made of.)
            let was = said["look"]["material"].take();
            let mut left = super::make::bot_look(look);
            match look.get("material").and_then(Value::as_str) {
                Some(kuvo_peers::directory::FLAT) => {}
                Some(material) => left["material"] = json!(material),
                None if was.is_string() => left["material"] = was,
                None => {}
            }
            said["look"] = left;
        }
    };
    let marks = |said: &mut Value, id: &str| {
        if edit_of(id).is_some() {
            said["waiting"] = json!(true);
        }
        if refusal_of(id) {
            said["refused"] = json!(true);
        }
    };
    let mut seen: HashSet<String> = listed
        .iter()
        .filter_map(|bot| bot["id"].as_str().map(str::to_owned))
        .collect();
    let mut all: Vec<Value> = listed
        .into_iter()
        .map(|mut bot| {
            let id = bot["id"].as_str().unwrap_or_default().to_owned();
            left(&mut bot, edit_of(&id));
            marks(&mut bot, &id);
            bot
        })
        .collect();
    for each in held.iter().chain(refused) {
        let id = each["bot"].as_str().unwrap_or_default();
        if seen.contains(id) || here(id) {
            continue;
        }
        seen.insert(id.to_owned());
        let mut said = json!({ "id": id });
        bot_of(&mut said, Some(each));
        left(&mut said, edit_of(id));
        said["box"] = each["box"].clone();
        said["computer"] = each["computer"].clone();
        marks(&mut said, id);
        said["unlisted"] = json!(true);
        all.push(said);
    }
    all
}

/// The edits lock (`HELD_EDITS`), waited for up to 3 s.
async fn edits_lock(run: &Path) -> Option<FileLock> {
    let lock = run.join(HELD_EDITS);
    for _ in 0..60 {
        if let Ok(held) = try_file_lock(&lock) {
            return Some(held);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{edits_lock, link_of};
    use crate::bots::setup::Setup;

    #[tokio::test(start_paused = true)]
    async fn a_late_delete_check_cannot_release_an_overdue_guest_job() {
        use std::time::Duration;
        let budget = Duration::from_secs(3);
        let reply = || tokio::time::sleep(Duration::from_secs(4));
        assert!(!super::checked_before_firing(true, budget, reply()).await);
        assert!(super::checked_before_firing(false, budget, reply()).await);
        assert!(super::checked_before_firing(true, budget, async {}).await);
    }

    /// A setup holding this computer's secret, as a Mac's does from your Keychain.
    struct Holding([u8; 32]);

    impl Setup for Holding {
        fn personalities(&self) -> Option<Vec<Value>> {
            Some(Vec::new())
        }
        fn time_zone(&self) -> Option<(String, Option<Vec<u8>>)> {
            None
        }
        fn link_id(&self) -> Option<String> {
            None
        }
        fn own_secret(&self) -> Option<[u8; 32]> {
            Some(self.0)
        }
    }

    #[test]
    fn a_macs_bots_take_its_secret_from_its_setup_as_its_link_file_has_none() {
        // (A Mac's link file never holds its secret: without one, its other computers' bots go unlisted.)
        let link = json!({ "setup": { "id": "set_one" } });
        let read = link_of(&serde_json::from_value(link).unwrap(), true, &Holding([7; 32]));
        assert_eq!(read.secret, Some([7; 32]));
        assert_eq!(read.setup, Some(("set_one".to_owned(), false)));
    }

    #[test]
    fn a_machines_bots_take_the_secret_its_link_file_keeps() {
        let link = json!({ "secret": kuvo_wire::keys::encode(&[9; 32]), "setup": { "id": "set_one", "managed": true } });
        let read = link_of(&serde_json::from_value(link).unwrap(), false, &Holding([7; 32]));
        assert_eq!(read.secret, Some([9; 32]));
        assert_eq!(read.setup, Some(("set_one".to_owned(), true)));
    }

    #[tokio::test(start_paused = true)]
    async fn the_lock_a_killed_box_left_refuses_no_held_change() {
        let run = tempfile::tempdir().unwrap();
        // (As one from before this lock left it, and as one with it does.)
        std::fs::create_dir(run.path().join(".bots-held.lock")).unwrap();
        std::fs::write(run.path().join(super::HELD_EDITS), "").unwrap();
        let held = edits_lock(run.path()).await.expect("free");
        assert!(edits_lock(run.path()).await.is_none(), "one in use refuses, once waited for");
        drop(held);
        assert!(edits_lock(run.path()).await.is_some());
    }
}
