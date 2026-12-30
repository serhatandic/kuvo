//! Accepted setup roster, peer announcements, and record ownership.

use std::collections::{BTreeMap, BTreeSet};

use kuvo_protocol::bot_look::{COLORS, STAND_IN, is_word, meant, told};
use kuvo_protocol::json::{Null, Nullable};
use kuvo_protocol::routes::types::{
    GetKuvoBoxAtWorkStatus200AskingItem as Asking,
    GetKuvoComputersStatus200ComputersItemAgents as ComputerAgents,
    GetKuvoComputersStatus200ComputersItemAgentsState as AgentState,
    GetKuvoComputersStatus200ComputersItemAtWorkItem as AtWork,
    GetKuvoSetupOutputsStatus200PendingComputersItem as Computer,
    PostKuvoUpdateRetryStatus202 as FleetRow, PostKuvoUpdateRetryStatus202Cannot as CannotRow,
    PostKuvoUpdateRetryStatus202CannotState as CannotState,
    PostKuvoUpdateRetryStatus202UpToDateLine as FleetLine,
    PostKuvoUpdateRetryStatus202UpToDateLineTone as FleetTone,
};
use kuvo_wire::keys::{Address, Host, encode};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value};
use sha2::{Digest, Sha256};

use crate::{
    reach::{Millis, Reach, ReleaseState},
    session::ComputerKind,
};

pub type ComputerKey = [u8; 32];

/// How many feature names a computer's announcement is read with: past that, it's marked cut and
/// its list isn't shown, nor counted on as lacking anything. The cut was at 300 until a box came
/// to announce 301 (#5346): every computer's list was then cut, `kuvo/computers` showed none of
/// their features, and a member never heard that its main keeps the Work Queue (#5590). Well above
/// what a box says (`kuvo-box` checks its own list against this).
pub const ANNOUNCED_FEATURES: usize = 1000;

#[derive(Clone, Debug)]
pub struct Member {
    /// A machine id named by the roster, not a relay identity or an SSH grant.
    pub id: Option<String>,
    pub key: ComputerKey,
    pub address: Option<Address>,
    pub name: String,
    pub kind: ComputerKind,
}

impl Member {
    pub fn computer(&self) -> Computer {
        Computer {
            id: encode(&self.key),
            name: self.name.clone(),
        }
    }

    pub fn host(&self) -> Option<Host> {
        Some(Host {
            key: self.key,
            address: self.address?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Roster {
    pub here: Option<ComputerKey>,
    pub name: String,
    pub main: Option<ComputerKey>,
    /// Accepted enrolled members, in setup order. Neither the local key nor revoked keys belong here.
    pub members: Vec<Member>,
}

impl Roster {
    pub fn members_by_name(&self) -> Vec<&Member> {
        // A list is keyed by computer identity, not by the number of roster
        // entries received while its setup is being restored.
        let mut seen = BTreeSet::new();
        let mut peers: Vec<_> = self.members.iter()
            .filter(|peer| Some(peer.key) != self.here && seen.insert(peer.key))
            .collect();
        peers.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.key.cmp(&b.key))
        });
        peers
    }

    pub fn local(&self) -> Computer {
        Computer {
            id: self
                .here
                .as_ref()
                .map_or_else(|| "here".into(), |key| encode(key)),
            name: self.name.clone(),
        }
    }

    pub fn member(&self, key: &ComputerKey) -> Option<&Member> {
        self.members.iter().find(|peer| &peer.key == key)
    }

    pub fn at_address(&self, address: Address) -> Option<&Member> {
        self.members
            .iter()
            .find(|peer| peer.address == Some(address))
    }

    pub fn pending(
        &self,
        reach: &Reach,
        told: &Announcements,
        feature: &str,
        has_copy: impl Fn(&ComputerKey) -> bool,
    ) -> Vec<Computer> {
        let mut pending: Vec<_> = self
            .members
            .iter()
            .filter(|peer| {
                let key = encode(&peer.key);
                let supported = told.get(&key).is_none_or(|said| {
                    said.features_cut
                        || said
                            .features
                            .as_ref()
                            .is_none_or(|features| features.iter().any(|name| name == feature))
                });
                peer.address.is_some()
                    && reach.away_since(&key).is_none()
                    && supported
                    && !has_copy(&peer.key)
            })
            .map(Member::computer)
            .collect();
        pending.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        pending
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncedAgent {
    pub session: String,
    pub name: String,
    pub kind: AgentKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// A bot's look, as its computer has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// A bot's job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marketplace_agent: Option<String>,
    /// A bot whose making never finished: there only to be deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<bool>,
    #[serde(default, rename = "primarySetup", skip_serializing_if = "Option::is_none")]
    pub primary_setup: Option<String>,
    #[serde(default, rename = "primaryOnboardingDone", skip_serializing_if = "Option::is_none")]
    pub primary_onboarding_done: Option<bool>,
}

/// Whether a bot's id is Chief's, the main bot a setup makes (`bot_primary` and 20 hex digits).
pub fn is_primary_bot(id: &str) -> bool {
    id.strip_prefix("bot_primary")
        .is_some_and(|tail| tail.len() == 20 && tail.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

impl AnnouncedAgent {
    /// Whether it's Chief of `setup`, as its computer announces it: a former one, kept after a
    /// join, is an ordinary bot.
    pub fn is_chief_of(&self, setup: Option<&str>) -> bool {
        self.kind == AgentKind::Bot
            && self.unfinished != Some(true)
            && self.id.as_deref().is_some_and(is_primary_bot)
            && setup.is_some()
            && self.primary_setup.as_deref() == setup
    }

    /// The id, own session and name of a bot other computers can name in their work.
    pub(crate) fn work_bot(&self) -> Option<(&str, &str, &str)> {
        (self.kind == AgentKind::Bot && self.unfinished != Some(true))
            .then_some((self.id.as_deref()?, self.session.as_str(), self.name.as_str()))
    }
}

/// A bot's look: its colour, shape and face, each one of the words a bot can have, and what it's
/// made of. None is flat colour. A material or paint this version doesn't know is passed on as it was
/// told.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Look {
    pub color: String,
    pub shape: String,
    pub face: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// The name of a color not every version has: `color` is graphite then (`bot_look`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<String>,
}

/// The most agents a computer tells the others of: its bots first, the latest first among them.
pub const MOST_TOLD: usize = 120;

/// The material that is none: a look that names it goes back to flat colour.
pub const FLAT: &str = "flat";

const SHAPES: &[&str] = &[
    "round", "squircle", "pebble", "gem", "bloom", "loaf", "capsule", "dome",
];
const FACES: &[&str] = &["calm", "happy", "sleepy", "wink", "curious", "bright"];

impl Look {
    /// Whether `given` is a look a bot can have: each part one of the words.
    pub fn fits(given: Option<&serde_json::Value>) -> bool {
        given.is_some_and(|given| {
            [("color", COLORS), ("shape", SHAPES), ("face", FACES)]
                .iter()
                .all(|(name, words)| {
                    given[*name]
                        .as_str()
                        .is_some_and(|word| words.contains(&word))
                })
                && Self::extras_fit(given)
        })
    }

    /// Whether what `look` is made of and its paint can be ones, if it names any: a short word, also
    /// one only a newer version knows.
    pub fn extras_fit(look: &serde_json::Value) -> bool {
        ["material", "paint"].iter().all(|part| look.get(*part).is_none_or(|word| word.as_str().is_some_and(is_word)))
    }

    /// The look in a bot's `bot.json`, with its material and paint in it. Those are kept beside
    /// `look`: versions before them write `look` anew with only its other three parts.
    pub fn kept(look: Option<&serde_json::Value>, material: Option<&serde_json::Value>, paint: Option<&serde_json::Value>) -> Option<serde_json::Value> {
        let mut look = look?.clone();
        let painted = look["color"] == STAND_IN;
        if let Some(parts) = look.as_object_mut() {
            for (part, word) in [("material", material), ("paint", paint.filter(|_| painted))] {
                if let Some(word) = word.filter(|word| word.as_str().is_some_and(is_word)) {
                    parts.insert(part.into(), word.clone());
                }
            }
        }
        Some(look)
    }

    /// A look as it was told: each part one of the words, else the plain one.
    pub fn of(given: &serde_json::Value) -> Option<Self> {
        let given = given.as_object()?;
        let part = |name: &str, words: &[&str], plain: &str| {
            given
                .get(name)
                .and_then(serde_json::Value::as_str)
                .filter(|word| words.contains(word))
                .unwrap_or(plain)
                .to_owned()
        };
        let color = part("color", COLORS, STAND_IN);
        let (color, own) = told(meant(&color, given.get("paint").and_then(serde_json::Value::as_str)));
        Some(Self {
            color: color.to_owned(),
            paint: own.filter(|paint| *paint != STAND_IN).map(str::to_owned),
            shape: part("shape", SHAPES, "round"),
            face: part("face", FACES, "calm"),
            material: given
                .get("material")
                .and_then(serde_json::Value::as_str)
                .filter(|word| is_word(word) && *word != FLAT)
                .map(str::to_owned),
        })
    }
}

/// Text told of an agent, kept up to `most` characters; none when it's empty or not text.
fn kept_text(given: Option<serde_json::Value>, most: usize) -> Option<serde_json::Value> {
    let text = given?.as_str()?.chars().take(most).collect::<String>();
    (!text.is_empty()).then(|| text.into())
}

/// The Marketplace ID carried in bot announcements, whether kept here or told by a peer.
pub(crate) fn valid_marketplace_agent(agent: &str) -> bool {
    let mut bytes = agent.bytes();
    agent.len() <= 63
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A told agent's facts beyond its conversation, name and kind, kept as a box keeps them.
fn keep_agent_facts(fields: &mut serde_json::Map<String, serde_json::Value>) {
    let bot = fields.get("kind").and_then(serde_json::Value::as_str) == Some("bot");
    let look = fields
        .remove("look")
        .filter(|_| bot)
        .and_then(|look| Look::of(&look));
    let agent = fields
        .remove("marketplaceAgent")
        .filter(|_| bot)
        .filter(|agent| agent.as_str().is_some_and(valid_marketplace_agent));
    let texts = [("project", 200), ("about", 500), ("machine", 200)]
        .map(|(name, most)| (name, kept_text(fields.remove(name), most)));
    let kept = [
        ("look", look.map(|look| serde_json::json!(look))),
        ("marketplaceAgent", agent),
    ];
    for (name, value) in kept.into_iter().chain(texts) {
        if let Some(value) = value {
            fields.insert(name.into(), value);
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Session,
    Bot,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerFacts {
    #[serde(rename = "fleetUpdate", skip_serializing_if = "Option::is_none")]
    pub release: Option<FleetUpdate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kuvo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_work: Option<Vec<AtWork>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asking: Option<Vec<Asking>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<ComputerAgents>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wsl: Option<kuvo_os::ssh_address::WslFacts>,
    // COMPAT(2027-03-11): Compatibility fields for consumers of the retained announcement, including older boxes.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateFacts {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub feed_unreachable: bool,
    /// Why, where its feed is unreachable (a computer from before says only that it is).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_problem: Option<FeedProblem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kuvo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_manifest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_manifest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staged: Option<PreparedRelease>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switching: Option<PreparedRelease>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receiving: Option<ReleaseProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cannot: Option<CannotUpdate>,
    /// What its own updater says of itself; none from an older computer, which doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updater: Option<UpdaterFacts>,
    /// Whether it gets betas too; none from an older computer, which gets the kind it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub betas: Option<bool>,
}

impl UpdateFacts {
    /// Whether they say the same, but for when its updater last looked: that rides along with what's
    /// sent anyway, and is never a reason to send.
    pub(crate) fn same_news(&self, other: &Self) -> bool {
        let news = |facts: &Self| {
            let mut facts = facts.clone();
            if let Some(updater) = &mut facts.updater {
                updater.checked_at = None;
            }
            facts
        };
        news(self) == news(other)
    }
}

/// What a computer's updater is doing, and what came of its last look for a release (`updater`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdaterFacts {
    /// `preparing` (downloading a release or making it ready) or `installing`; none while nothing is
    /// under way. A newer computer may say another, which is neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doing: Option<String>,
    /// How its last look went, as `kuvo/info` says it (`releaseCheck`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// When that was (Unix milliseconds), as of its last announcement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<i64>,
    /// Why it can't take the release it found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The release its own feed has for it, newer than the one it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}

impl UpdaterFacts {
    pub const PREPARING: &str = "preparing";
    pub const INSTALLING: &str = "installing";

    pub fn installing(&self) -> bool {
        self.doing.as_deref() == Some(Self::INSTALLING)
    }

    pub fn under_way(&self) -> bool {
        self.installing() || self.doing.as_deref() == Some(Self::PREPARING)
    }
}

/// Why a computer's release feed has been unreachable a while, as its last check said
/// (`feedProblem`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct FeedProblem {
    /// `lookup` (its host name couldn't be looked up), `connect`, `timeout` or `answer` (it answered
    /// `status`); a newer computer may say another.
    pub cause: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PreparedRelease {
    pub version: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReleaseProgress {
    #[serde(flatten)]
    pub release: PreparedRelease,
    pub fill: Number,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CannotUpdate {
    #[serde(flatten)]
    pub release: PreparedRelease,
    pub reason: String,
    pub fixable: bool,
    /// The release ran there and didn't work: it's never tried again. (A computer from before
    /// doesn't tell this from one it couldn't get ready.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

impl CannotUpdate {
    pub fn row(
        &self,
        current: Option<String>,
        current_sha256: Option<String>,
        can_retry: bool,
    ) -> FleetRow {
        let mut words = match &current {
            Some(version) => {
                let short = version
                    .split_once('-')
                    .map_or(version.as_str(), |(_, short)| short);
                format!("{short} · {}", self.reason)
            }
            None => self.reason.clone(),
        };
        let (tone, short, brief) = if self.fixable {
            (FleetTone::Warning, Some("Can’t update".into()), "Can’t update")
        } else {
            words.push_str(" · Updates with the next release");
            (FleetTone::Blocked, None, "With the next release")
        };
        FleetRow::Cannot(CannotRow {
            can_retry: self.fixable && can_retry,
            current: current.map_or(Nullable::Null(Null), Nullable::Value),
            current_sha256,
            fill: None,
            fixable: self.fixable,
            last_failure_at: None,
            line: Some(FleetLine {
                words,
                tone,
                short,
                brief: Some(brief.into()),
                phase: None,
                fill: None,
            }),
            reason: self.reason.clone(),
            requires_update: None,
            seen: None,
            state: CannotState::Cannot,
            target: self.release.version.clone(),
            target_sha256: Some(self.release.sha256.clone()),
        })
    }
}

/// COMPAT(2027-03-11): The last TypeScript beta deployed before the Rust box. A computer
/// still on it reaches Rust only through the signed TypeScript bridge release, so while it says no
/// `releaseTarget` it is already in that hand-off, as a computer on the bridge itself is
/// (docs/architecture/updates-unstoppable.md). Goes once no computer can
/// still be on it.
const DEPLOYED_TYPESCRIPT_BETA: &str = "0.8.0-beta.48";

impl ComputerFacts {
    /// How its update stands, for whether its going quiet is only a switch: running a release on
    /// trial (`switching`) or holding one prepared (`staged`), as a Rust computer says it, else
    /// the setup update state a TypeScript one says (`fleetUpdate`).
    pub(crate) fn release_state(&self) -> Option<ReleaseState> {
        let has = |field| self.extra.get(field).is_some_and(Value::is_object);
        if has("switching") {
            Some(ReleaseState::Updating)
        } else if has("staged") {
            Some(ReleaseState::Ready)
        } else {
            Some(self.release.as_ref()?.state)
        }
    }

    pub(crate) fn in_bridge_handoff(&self, bridge: &PreparedRelease) -> bool {
        let Some(version) = self.kuvo.as_deref() else {
            return false;
        };
        let text = |field| self.extra.get(field).and_then(Value::as_str);
        if text("releaseTarget").is_none() {
            return version == DEPLOYED_TYPESCRIPT_BETA || version == bridge.version.as_str();
        }
        // While Rust is on trial, the last confirmed release can still be the bridge.
        version == bridge.version.as_str()
            && text("installedSha256") == Some(bridge.sha256.as_str())
            && self.extra.get("switching").is_some_and(Value::is_object)
    }

    pub(crate) fn updates(&self) -> UpdateFacts {
        let text = |field| {
            self.extra
                .get(field)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        UpdateFacts {
            feed_unreachable: self.extra.get("feedUnreachable").and_then(Value::as_bool).unwrap_or(false),
            feed_problem: self
                .extra
                .get("feedProblem")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            kuvo: self.kuvo.clone(),
            installed_sha256: text("installedSha256"),
            release_target: text("releaseTarget"),
            candidate: text("candidate"),
            release_manifest: text("releaseManifest"),
            running_manifest: text("runningManifest"),
            staged: self
                .extra
                .get("staged")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            switching: self
                .extra
                .get("switching")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            receiving: self
                .extra
                .get("receiving")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            cannot: self
                .extra
                .get("cannot")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            updater: self
                .extra
                .get("updater")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            betas: self.extra.get("betas").and_then(Value::as_bool),
        }
    }
}

impl<'de> Deserialize<'de> for ComputerFacts {
    fn deserialize<D: Deserializer<'de>>(value: D) -> Result<Self, D::Error> {
        let mut given = serde_json::Map::<String, Value>::deserialize(value)?;
        let release = given
            .remove("fleetUpdate")
            .and_then(|field| serde_json::from_value(field).ok());
        let count = |field: Value| {
            let count = field.as_f64()?;
            ((0.0..=10_000.0).contains(&count) && count.fract() == 0.0).then_some(count as u64)
        };
        let working = given.remove("working").and_then(count);
        let waiting = given.remove("waiting").and_then(count);
        let asked = given.remove("asking");
        let asking = waiting.map(|_| {
            asked
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(asking_session)
                .take(10)
                .collect()
        });
        let at_work = given.remove("atWork").and_then(|rows| {
            working?;
            Some(
                rows.as_array()?
                    .iter()
                    .filter_map(active_session)
                    .take(20)
                    .collect(),
            )
        });
        let agents = given.remove("agents").and_then(|field| {
            let state: AgentState = serde_json::from_value(field.get("state")?.clone()).ok()?;
            let why = field
                .get("why")
                .and_then(Value::as_str)
                .filter(|why| {
                    state == AgentState::Down
                        && matches!(
                            *why,
                            "engine"
                                | "notInstalled"
                                | "outdated"
                                | "keeper"
                                | "crashing"
                                | "stuck"
                                | "notStarting"
                                | "app"
                        )
                })
                .map(str::to_owned);
            Some(ComputerAgents { state, why })
        });
        let mut short = |key, limit| {
            let given = given.remove(key)?;
            let text = given.as_str()?;
            (!text.is_empty() && text.encode_utf16().count() <= limit).then(|| text.to_owned())
        };
        let version = short("version", 40);
        let engine = short("engine", 40);
        let system = short("system", 80);
        let system_type = short("systemType", 20).filter(|s| matches!(s.as_str(), "mac" | "linux" | "windows" | "unknown"));
        let kuvo = short("kuvo", 40);
        let addresses = given.remove("addresses").and_then(|value| {
            Some(
                value.as_array()?.iter()
                    .filter_map(Value::as_str)
                    .filter(|address| kuvo_os::ssh_address::advertised_address(address))
                    .take(8)
                    .map(str::to_owned)
                    .collect(),
            )
        });
        let wsl = given.remove("wsl").and_then(|value| {
            let version = u8::try_from(value.get("version")?.as_u64()?).ok()?;
            kuvo_os::ssh_address::WslFacts {
                version,
                distro: value.get("distro").and_then(Value::as_str).map(str::to_owned),
                host: value.get("host").and_then(Value::as_str).map(str::to_owned),
            }.checked()
        });
        let extra = given
            .into_iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "layout"
                        | "feedUnreachable"
                        | "feedProblem"
                        | "installedSha256"
                        | "staged"
                        | "switching"
                        | "receiving"
                        | "cannot"
                        | "updater"
                        | "candidate"
                        | "releaseManifest"
                        | "releaseTarget"
                        | "runningManifest"
                        | "oldApp"
                        | "release"
                )
            })
            .collect();
        Ok(Self {
            release,
            version,
            engine,
            system,
            system_type,
            kuvo,
            working,
            at_work,
            waiting,
            asking,
            agents,
            addresses,
            wsl,
            extra,
        })
    }
}

fn active_session(value: &Value) -> Option<AtWork> {
    let id = value.get("id")?.as_str()?;
    if !record_id(id, "ses_") {
        return None;
    }
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .and_then(work_title);
    Some(AtWork {
        id: id.into(),
        title,
        project: value.get("project").and_then(Value::as_str).and_then(work_title),
        bot: value.get("bot").and_then(Value::as_str).and_then(work_title),
        bot_id: value.get("botId").and_then(Value::as_str).filter(|id| record_id(id, "bot_")).map(str::to_owned),
        agent: value.get("agent").and_then(Value::as_str).and_then(work_title),
        since: value.get("since").and_then(Value::as_number).cloned(),
        since_words: None,
        since_short: None,
        waiting: None,
    })
}

fn asking_session(value: &Value) -> Option<Asking> {
    let AtWork { id, title, project, bot, .. } = active_session(value)?;
    let asks = value
        .get("asks")
        .and_then(Value::as_str)
        .and_then(work_title);
    Some(Asking { id, title, project, bot, asks })
}

pub(crate) fn work_title(text: &str) -> Option<String> {
    let title = crate::calls::plain(text, 200);
    (!title.is_empty()).then_some(title)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FleetUpdate {
    pub state: ReleaseState,
    #[serde(flatten)]
    pub facts: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Announcement {
    pub at: Millis,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heard: Option<Millis>,
    /// Local receipt time of the directory itself, not of other peer mail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<Millis>,
    /// A saved directory can predate the peer's update. Only a fresh
    /// announcement or its matching revision confirms these capabilities.
    #[serde(skip)]
    pub confirmed_this_run: bool,
    pub list: Vec<AnnouncedAgent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub features_cut: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owns: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer: Option<ComputerFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ComputerKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<MoveHint>,
    /// Where a bot deleted there ends up: the Finder's Trash (`trash`) or Kuvo's own trash
    /// folder (`kuvo`); none from a computer before it said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trash: Option<String>,
    /// Rented computers whose search copy arrived here, and when this computer took it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub search_copies: BTreeMap<String, Millis>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MoveHint {
    pub session: String,
    pub key: String,
    pub at: Millis,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub type Announcements = BTreeMap<String, Announcement>;

impl Announcement {
    pub fn release(&self) -> Option<ReleaseState> {
        self.computer.as_ref()?.release_state()
    }

    pub fn supports(&self, feature: &str) -> bool {
        self.features
            .as_ref()
            .is_some_and(|features| features.iter().any(|f| f == feature))
    }

    pub(crate) fn announces(&self, scope: RecordScope, id: &str) -> bool {
        if let Some(owns) = &self.owns {
            let digest = owned_digest(id);
            return owns
                .as_bytes()
                .as_chunks::<6>()
                .0
                .iter()
                .any(|entry| entry == digest.as_bytes());
        }
        match scope {
            RecordScope::Group => self
                .groups
                .as_ref()
                .is_some_and(|groups| groups.iter().any(|group| group == id)),
            RecordScope::Session => self.list.iter().any(|agent| agent.session == id),
            RecordScope::Bot => self.list.iter().any(|agent| {
                agent.kind == AgentKind::Bot
                    && (agent.session == id || agent.id.as_deref() == Some(id))
            }),
        }
    }

    pub(crate) fn received(
        mut given: serde_json::Value,
        peer: &Member,
        now: Millis,
    ) -> Option<Self> {
        let input = given.as_object_mut()?;
        let list = input.get_mut("list")?.as_array_mut()?;
        list.retain(|row| {
            row.get("session")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| record_id(id, "ses_"))
                && row.get("name").is_some_and(serde_json::Value::is_string)
                && matches!(
                    row.get("kind").and_then(serde_json::Value::as_str),
                    Some("session" | "bot")
                )
        });
        list.truncate(MOST_TOLD);
        for row in list {
            let fields = row.as_object_mut()?;
            if fields
                .get("id")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|id| !record_id(id, "bot_"))
            {
                fields.remove("id");
            }
            keep_agent_facts(fields);
        }
        // Where a bot deleted there ends up, as it said.
        if !matches!(
            input.get("trash").and_then(serde_json::Value::as_str),
            Some("trash" | "kuvo")
        ) {
            input.remove("trash");
        }
        let features = input.remove("features").and_then(|value| {
            let mut names: Vec<_> = value
                .as_array()?
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|name| name.encode_utf16().count() <= 60)
                .take(ANNOUNCED_FEATURES + 1)
                .map(str::to_owned)
                .collect();
            let cut = names.len() > ANNOUNCED_FEATURES;
            names.truncate(ANNOUNCED_FEATURES);
            Some((names, cut))
        });
        input.remove("featuresCut");
        if input
            .get("owns")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|owns| {
                !owns.len().is_multiple_of(6)
                    || owns.len() > 30_000
                    || !owns
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
        {
            input.remove("owns");
        }
        if let Some(groups) = input.remove("groups").and_then(|value| {
            Some(
                value
                    .as_array()?
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .filter(|id| {
                        record_id(id, "grp_") && !id.bytes().any(|b| b.is_ascii_uppercase())
                    })
                    .take(100)
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )
        }) {
            input.insert("groups".into(), serde_json::json!(groups));
        }
        let moved: Vec<_> = input
            .remove("moved")
            .and_then(|value| value.as_array().cloned())
            .into_iter()
            .flatten()
            .filter_map(|value| serde_json::from_value::<MoveHint>(value).ok())
            .filter(|entry| {
                record_id(&entry.session, "ses_")
                    && kuvo_wire::keys::decode_exact::<32>(&entry.key).is_some()
            })
            .take(400)
            .collect();
        if let Some(copies) = input.remove("searchCopies").and_then(|value| value.as_object().cloned()) {
            let kept: BTreeMap<_, _> = copies.into_iter().filter_map(|(key, at)| {
                kuvo_wire::keys::decode_exact::<32>(&key)?;
                Some((key, at.as_i64().filter(|at| *at > 0)?))
            }).take(64).collect();
            input.insert("searchCopies".into(), serde_json::json!(kept));
        }
        input.remove("heard");
        input.remove("receivedAt");
        input.remove("kind");
        if !input
            .get("computer")
            .is_some_and(serde_json::Value::is_object)
        {
            input.remove("computer");
        }
        let mut announcement: Self = serde_json::from_value(given).ok()?;
        announcement.heard = Some(now);
        announcement.received_at = Some(now);
        announcement.confirmed_this_run = true;
        announcement.moved = moved;
        announcement.kind = Some(peer.kind);
        if let Some((names, cut)) = features {
            announcement.features = Some(names);
            announcement.features_cut = cut;
        }
        Some(announcement)
    }
}

fn record_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|suffix| {
        (1..=60).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

pub fn owned_digest(id: &str) -> String {
    encode(&Sha256::digest(id.as_bytes()))[..6].to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordScope {
    Session,
    Bot,
    Group,
}

/// Evidence only this resident can authorize. Moves supply journal destinations, while engine,
/// agents and work supply their held records. Peer announcements can only locate a record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ownership {
    pub held: BTreeSet<(RecordScope, String)>,
    pub frozen: BTreeSet<String>,
    pub journal: BTreeMap<(RecordScope, String), MoveLocation>,
    pub replacements: BTreeMap<ComputerKey, ComputerKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveLocation {
    pub key: ComputerKey,
    /// A committed departure has a time. A switch still in the journal
    /// takes precedence over announcements until it settles.
    pub departed_at: Option<Millis>,
    /// The destination confirmed activation. Only source cleanup remains.
    pub(crate) retiring: bool,
}

#[derive(Clone, Debug)]
pub struct Owner {
    pub key: Option<ComputerKey>,
    pub name: String,
    pub local: bool,
    pub reachable: bool,
}

impl Ownership {
    pub fn owner_of(
        &self,
        scope: RecordScope,
        id: &str,
        roster: &Roster,
        told: &Announcements,
        reach: &Reach,
        now: Millis,
    ) -> Option<Owner> {
        if id.is_empty()
            || id.len() > 100
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return None;
        }
        let record = (scope, id.to_owned());
        if let Some(MoveLocation { key, .. }) = self.journal.get(&record) {
            return Some(named(
                roster,
                told,
                reach,
                *self.replacements.get(key).unwrap_or(key),
                now,
            ));
        }
        if !self.frozen.contains(id) && self.held.contains(&record) {
            return Some(here(roster));
        }
        let mut peers = roster.members.iter().filter(|peer| {
            told.get(&encode(&peer.key))
                .is_some_and(|said| said.announces(scope, id))
        });
        let peer = peers.next()?;
        peers
            .next()
            .is_none()
            .then(|| named(roster, told, reach, peer.key, now))
    }
}

fn here(roster: &Roster) -> Owner {
    Owner {
        key: roster.here,
        name: roster.name.clone(),
        local: true,
        reachable: true,
    }
}

fn named(
    roster: &Roster,
    told: &Announcements,
    reach: &Reach,
    key: ComputerKey,
    now: Millis,
) -> Owner {
    if roster.here == Some(key) {
        return here(roster);
    }
    let text = encode(&key);
    let peer = roster.member(&key);
    let heard = told.get(&text).map(|said| said.heard.unwrap_or(said.at));
    Owner {
        key: Some(key),
        name: peer.map_or_else(|| text.clone(), |peer| peer.name.clone()),
        local: false,
        reachable: peer.is_some() && !reach.peer_is_away(&text, heard, now),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_computer_list_has_one_row_per_identity_even_if_its_roster_repeats_it() {
        let member = |key, name: &str| Member {
            id: None, key: [key; 32], name: name.into(), address: None,
            kind: ComputerKind::Mac,
        };
        let roster = Roster {
            here: Some([1; 32]), name: "Studio".into(), main: Some([1; 32]),
            members: vec![member(1, "Studio"), member(2, "Lab"), member(2, "Lab"), member(3, "Lab")],
        };
        assert_eq!(roster.members_by_name().iter().map(|peer| peer.key).collect::<Vec<_>>(),
            vec![[2; 32], [3; 32]]);
    }

    #[test]
    fn a_told_agent_keeps_a_bots_look_job_and_where_its_deleted_bots_go() {
        let peer = Member {
            id: None,
            key: [7; 32],
            address: None,
            name: "Studio".into(),
            kind: ComputerKind::Machine,
        };
        let told = Announcement::received(
            json!({ "at": 5, "trash": "trash", "list": [
                { "session": "ses_far1", "name": "Far", "kind": "bot", "id": "bot_far1",
                  "look": { "color": "sky", "shape": "star", "face": "wink" }, "about": "x".repeat(600),
                  "marketplaceAgent": "news-reader", "project": "" },
                { "session": "ses_plans", "name": "Plans", "kind": "session", "look": { "color": "sky" },
                  "marketplaceAgent": "news-reader", "project": "Trips" },
            ] }),
            &peer,
            9,
        )
        .expect("taken");
        assert_eq!(told.trash.as_deref(), Some("trash"));
        let [far, plans] = &told.list[..] else {
            panic!("two agents: {:?}", told.list);
        };
        // (A part that isn't one of the words is the plain one's.)
        assert_eq!(
            far.look,
            Some(Look {
                color: "sky".into(),
                shape: "round".into(),
                face: "wink".into(),
                material: None,
                paint: None
            })
        );
        assert_eq!(far.about.as_ref().map(|about| about.len()), Some(500));
        assert_eq!(far.marketplace_agent.as_deref(), Some("news-reader"));
        assert_eq!(far.project, None);
        // (A look and a marketplace agent are a bot's alone.)
        assert_eq!(plans.look, None);
        assert_eq!(plans.marketplace_agent, None);
        assert_eq!(plans.project.as_deref(), Some("Trips"));
        let unsaid =
            Announcement::received(json!({ "at": 5, "trash": "bin", "list": [] }), &peer, 9);
        assert_eq!(unsaid.expect("taken").trash, None);
    }

    #[test]
    fn what_a_bot_is_made_of_goes_on_as_told_and_flat_costs_no_bytes() {
        let plain = json!({ "color": "sky", "shape": "gem", "face": "wink" });
        let of = |material: serde_json::Value| {
            let mut look = plain.clone();
            look["material"] = material;
            json!(Look::of(&look).unwrap())
        };
        // (One a newer version has goes on too: a computer between the two loses nothing.)
        for word in ["plush", "yarn", "glass"] {
            assert_eq!(of(json!(word)), json!({ "color": "sky", "shape": "gem", "face": "wink", "material": word }));
        }
        for none in [json!("flat"), json!(null), json!(7), json!("Not a word")] {
            assert_eq!(of(none), plain);
        }
        assert_eq!(json!(Look::of(&plain).unwrap()), plain);
    }

    #[test]
    fn a_black_or_white_bot_is_told_as_graphite_with_its_paint_beside_it() {
        let look = |color: &str| json!({ "color": color, "shape": "gem", "face": "wink" });
        let painted = |color: &str, paint: &str| json!({ "color": color, "shape": "gem", "face": "wink", "paint": paint });
        let of = |given: serde_json::Value| json!(Look::of(&given).unwrap());
        // (One a newer version has goes on too, and graphite itself costs no bytes.)
        for color in ["black", "white"] {
            assert_eq!(of(look(color)), painted("graphite", color));
        }
        assert_eq!(of(painted("graphite", "teal")), painted("graphite", "teal"));
        assert_eq!(of(painted("graphite", "graphite")), look("graphite"));
        assert_eq!(of(painted("coral", "white")), look("coral"));
        for color in COLORS {
            assert!(Look::fits(Some(&look(color))) && Look::fits(Some(&of(look(color)))), "{color}");
        }
        assert!(!Look::fits(Some(&look("teal"))) && !Look::fits(Some(&painted("graphite", "Not a word"))));
        // Kept beside the look, until another color takes its place.
        let white = json!("white");
        assert_eq!(Look::kept(Some(&look("graphite")), None, Some(&white)), Some(painted("graphite", "white")));
        assert_eq!(Look::kept(Some(&look("coral")), None, Some(&white)), Some(look("coral")));
    }

    #[test]
    fn a_computer_announcing_as_many_features_as_a_box_does_is_heard_with_all_of_them() {
        let peer = Member { id: None, key: [7; 32], address: None, name: "Studio".into(), kind: ComputerKind::Mac };
        // (More than the 300 the list was once cut at: a box announces 301.)
        let mut names: Vec<String> = (0..340).map(|n| format!("a.feature-{n:03}")).collect();
        names.push(crate::WORK_QUEUE_MAIN.into());
        let told = Announcement::received(json!({ "at": 5, "list": [], "features": names }), &peer, 9)
            .expect("taken");
        assert!(!told.features_cut);
        assert_eq!(told.features.as_ref().map(Vec::len), Some(341));
        assert!(told.supports(crate::WORK_QUEUE_MAIN));
        let too_many: Vec<String> = (0..=ANNOUNCED_FEATURES).map(|n| format!("f{n}")).collect();
        let cut = Announcement::received(json!({ "at": 5, "list": [], "features": too_many }), &peer, 9)
            .expect("taken");
        assert!(cut.features_cut);
        assert_eq!(cut.features.map(|names| names.len()), Some(ANNOUNCED_FEATURES));
    }

    #[test]
    fn a_computer_that_cant_update_says_so_in_few_words_for_a_list() {
        let cannot = |fixable| CannotUpdate {
            release: PreparedRelease {
                version: "0.8.0-beta.42".into(),
                sha256: "a".repeat(64),
            },
            reason: "There isn’t room.".into(),
            fixable,
            refused: false,
        };
        let line = |row: FleetRow| match row {
            FleetRow::Cannot(row) => row.line.expect("its line"),
            _ => panic!("a cannot row"),
        };
        let fixable = line(cannot(true).row(Some("0.8.0-beta.41".into()), None, true));
        assert_eq!(fixable.words, "beta.41 · There isn’t room.");
        assert_eq!((fixable.short.as_deref(), fixable.brief.as_deref()), (Some("Can’t update"), Some("Can’t update")));
        let blocked = line(cannot(false).row(Some("0.8.0-beta.41".into()), None, true));
        assert_eq!((blocked.short, blocked.brief.as_deref()), (None, Some("With the next release")));
    }
}
