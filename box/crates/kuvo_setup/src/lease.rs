use std::time::Duration;

use ed25519_dalek::{Signer, SigningKey};
use kuvo_peers::relay::{RelayHandle, renewal::{Connection, Renewed}};
use kuvo_wire::{frames::Pass, keys::encode};
use serde::{Deserialize, Serialize};

use crate::{
    Error,
    model::{Identity, Link, Role, SharedKind},
    storage::Files,
};

const RECORD: &str = "run/setup-relay-lease.json";
const DOMAIN: &[u8] = b"kuvo-link setup lease v1\0";
const MAX_TIME: u64 = 120_000;
/// What a renewal gives, at the relay.
const RENEWED_FOR: u64 = 60_000;

pub(crate) use kuvo_store::now_ms_u64 as wall;

/// Like the relay, allow even a turn per second since 1970. A signature
/// identifies the sender, but is no proof that the turn actually happened.
/// Allow the relay's 30 seconds of clock skew when checking its answer.
pub(crate) fn plausible_turn(turn: u64) -> bool {
    (1..=wall() / 1000 + 30).contains(&turn)
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Timestamp {
    wall: u64,
    uptime: f64,
}

/// Two clocks, and a lease is over by whichever says so first. `uptime` counts since the computer
/// started, asleep too, and nobody can set it (`kuvo_os::clock`). `wall` shows a restart in between.
#[derive(Clone)]
pub(crate) struct Clock {
    offset_file: Option<Files>,
}

impl Clock {
    fn test_offset(&self) -> Option<i64> {
        self.offset_file.as_ref().map(|files| {
            files.read::<serde_json::Value>("run/test-setup-clock.json")
                .ok().flatten()
                .and_then(|file| file.get("offset").and_then(serde_json::Value::as_i64))
                .unwrap_or_default()
        })
    }

    /// How much further than the wall clock a test's computer slept (one set back meanwhile).
    fn test_slept(&self) -> i64 {
        self.offset_file.as_ref()
            .and_then(|files| files.read::<serde_json::Value>("run/test-setup-clock.json").ok().flatten()?.get("slept")?.as_i64())
            .unwrap_or_default()
    }

    fn now(&self) -> Timestamp {
        let offset = self.test_offset().unwrap_or_default();
        Timestamp {
            wall: wall().saturating_add_signed(offset),
            uptime: kuvo_os::clock::since_start().as_secs_f64() * 1000.0 + (offset + self.test_slept()) as f64,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Observation {
    pub setup: String,
    pub holder: String,
    pub sign: String,
    pub term: u64,
    pub expires: u64,
    pub high: u64,
    number_floor: Option<u64>,
    pub relay_host: bool,
    since: Timestamp,
    valid_after: Timestamp,
    duration: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    roster_digest: Option<String>,
}

impl Observation {
    pub(crate) fn number_bounds(&self) -> Option<(u64, u64)> {
        Some((self.number_floor?, self.high))
    }

    fn remaining(&self, clock: &Clock) -> u64 {
        let now = clock.now();
        let age = now
            .wall
            .checked_sub(self.since.wall)
            .unwrap_or(u64::MAX)
            .max((now.uptime - self.since.uptime).max(0.0) as u64);
        self.duration.saturating_sub(age)
    }

    fn starts_in(&self, clock: &Clock) -> u64 {
        let now = clock.now();
        self.valid_after
            .wall
            .saturating_sub(now.wall)
            .max((self.valid_after.uptime - now.uptime).max(0.0) as u64)
    }

    fn fresh(&self, clock: &Clock) -> bool {
        let now = clock.now();
        [self.since, self.valid_after].iter().all(|start| {
            now.wall
                .checked_sub(start.wall)
                .is_some_and(|age| age < self.duration)
                && (0.0..self.duration as f64).contains(&(now.uptime - start.uptime))
        })
    }
}

/// A lease reading kept for later. Whether it's still fresh is judged when asked, by the lease's
/// own clock: by wall time and uptime both, so a sleep since it was read counts (a monotonic
/// clock alone stops while a computer sleeps, and a wall clock can be set back).
#[derive(Clone)]
pub(crate) struct Reading {
    observation: Observation,
    clock: Clock,
}

impl Reading {
    /// The holder of the lease, while this reading is still fresh.
    pub(crate) fn holder(&self) -> Option<&str> {
        self.observation.fresh(&self.clock).then_some(self.observation.holder.as_str())
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Read,
    Claim,
    Renew,
    Transfer,
}

/// Evidence for reconciling a grant with a signed setup checkpoint after
/// the relay has restarted its count. Only the holder can raise the count.
pub(crate) enum Recovery {
    None,
    Raise(u64),
    Follow(Vec<(String, String, u64)>),
}

/// A restored relay can be ready for takeover without being up to date.
/// Its older grant must never become an observation here.
pub(crate) enum Check {
    Observed(Option<(Observation, u64)>),
    OfferSavedTurn(u64),
}

impl Check {
    fn observation(self) -> Result<Option<(Observation, u64)>, Error> {
        match self {
            Self::Observed(value) => Ok(value),
            Self::OfferSavedTurn(_) => Err(Error::Conflict),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    action: Action,
    setup: &'a str,
    computer: &'a str,
    sign: &'a str,
    at: u64,
    term: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    term_floor: Option<u64>,
    bootstrap: bool,
    always_on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    high: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    roster: Option<std::collections::BTreeMap<String, String>>,
    /// The computers that were removed, where the relay hasn't heard it yet: it keeps them out for good,
    /// also under a main that takes over before it hears. Said with the list that has them no more, so
    /// there's no moment between the two.
    #[serde(skip_serializing_if = "Option::is_none")]
    removed: Option<Vec<String>>,
    /// Its relay address while it's connected, for a pass to renew on that connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<String>,
}

/// What a renewal says besides the time. One that would say the same as the last signed one needs
/// no signature of its own (`Client::renew_on_connection`).
#[derive(Clone, PartialEq)]
struct Terms {
    setup: String,
    term: u64,
    high: u64,
    roster: String,
}

/// The relay's leave to renew on `connection` as long as `terms` stay what they are.
struct Renewable {
    connection: Connection,
    pass: Pass,
    terms: Terms,
}

#[derive(Deserialize)]
struct Lease {
    holder: String,
    sign: String,
    term: u64,
    expires: u64,
    high: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    lease: Option<Lease>,
    #[serde(default)]
    raised: bool,
    #[serde(default)]
    remaining: u64,
    #[serde(default)]
    starts_in: u64,
    #[serde(default)]
    takeover_in: u64,
    #[serde(default)]
    relay_host: bool,
    #[serde(default)]
    pass: Option<String>,
    /// A computer this one removed said to the relay that it's done.
    #[serde(default)]
    done: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakeoverSettings {
    always_on: Option<bool>,
}

/// What was left with the relay for this computer, and who left it, leading the setup then.
#[derive(Deserialize)]
pub(crate) struct Left {
    pub holder: String,
    pub sign: String,
    pub term: u64,
    pub removal: String,
}

/// The largest removal the relay takes.
pub(crate) const NOTE_BYTES: usize = 8 * 1024;
/// How often in a row the relay says that this computer isn't in the setup until it's asked no more, for
/// as long as nothing changes here: about a quarter of an hour.
const REFUSED_FOR_GOOD: u32 = 10;

/// Whether the relay said that this computer isn't one of the setup's.
pub(crate) fn refused(error: &Error) -> bool {
    matches!(error, Error::Relay(error) if error.status() == Some(reqwest::StatusCode::FORBIDDEN))
}

/// What the relay answered, and None where it refused: it has none, or knows nothing of the kind.
async fn unless_refused<T: serde::de::DeserializeOwned>(answer: reqwest::Response) -> Result<Option<T>, Error> {
    if answer.status().is_client_error() && answer.status() != reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Ok(None);
    }
    Ok(Some(answer.error_for_status()?.json().await?))
}

fn client() -> Result<reqwest::Client, Error> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?)
}

fn address(relay: &str) -> Result<reqwest::Url, Error> {
    if !crate::relay_allowed(relay) { return Err(Error::SetupUnavailable); }
    let url = reqwest::Url::parse(relay).map_err(|_| Error::Invalid("setup relay URL"))?;
    // Rebuild from the relay authority because the url crate does not allow replacing every scheme.
    let mut url = match url.scheme() {
        "ws" => reqwest::Url::parse(&format!("http{}", &url.as_str()[2..])),
        "wss" => reqwest::Url::parse(&format!("https{}", &url.as_str()[3..])),
        _ => return Err(Error::Invalid("setup relay URL scheme")),
    }
    .map_err(|_| Error::Invalid("setup relay URL"))?;
    url.set_path("/setup-lease");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// Says what this removed computer signed about its removal, for its main to read. Answers whether the
/// relay keeps it, and None where nothing of the kind waits there.
pub(crate) async fn say_removed(relay: &str, said: &kuvo_wire::documents::Envelope) -> Result<Option<bool>, Error> {
    #[derive(Deserialize)]
    struct Said { kept: bool }
    let answer = client()?.post(address(relay)?).json(&serde_json::json!({"done": said})).send().await?;
    Ok(unless_refused::<Said>(answer).await?.map(|said| said.kept))
}

pub(crate) struct Client {
    http: reqwest::Client,
    clock: Clock,
    /// This computer's connection to the relay.
    pub(crate) relay: Option<RelayHandle>,
    renewable: Option<Renewable>,
    /// A relay that renewed this grant without taking the requested floor
    /// doesn't understand floors. Don't ask again on each ordinary renewal.
    ignored_floor: Option<(u64, Option<Connection>)>,
    /// Delay between questions while the relay's backup is behind us.
    behind: Duration,
    /// Restored term, expiry and when the relay first allowed us to take it over.
    restore_wait: Option<(u64, u64, Timestamp)>,
    pub seen: Option<Observation>,
    /// The same lease as `seen`, renewed since: by the word of the main that renewed it, which
    /// spares each member a request to the relay every 40 seconds. Shows that the main is there.
    /// What gives this computer the lead or takes another's, the relay alone says (`seen`).
    vouched: Option<Observation>,
    observed_here: bool,
    // First local opportunity to claim this expired term. The relay's
    // absolute expiry and this computer's wall clock need not agree.
    skill_wait: Option<(u64, Timestamp)>,
    always_on: bool,
    /// How often in a row the relay said that this computer isn't in the setup.
    refusals: u32,
    /// Whether the relay keeps what's left for a removed computer: not an earlier one.
    pub(crate) keeps_removals: bool,
    /// The relay says that a computer this one removed is done.
    pub(crate) removals_done: bool,
}

impl Client {
    pub(crate) fn forget_setup(&mut self) {
        self.seen = None;
        self.vouched = None;
        self.renewable = None;
        self.ignored_floor = None;
        self.behind = Duration::ZERO;
        self.restore_wait = None;
        self.observed_here = false;
        self.skill_wait = None;
        self.refusals = 0;
    }

    /// When to ask again after the relay said that this computer isn't in the setup: less and less often,
    /// and at some point no more by itself (`refused_for_good`).
    pub(crate) fn after_refusal(&self) -> Option<Duration> {
        (!self.refused_for_good()).then(|| Duration::from_secs(300.min(1 << self.refusals.min(9))))
    }

    pub(crate) fn refused_last(&self) -> bool {
        self.refusals > 0
    }

    pub(crate) fn refused_for_good(&self) -> bool {
        self.refusals >= REFUSED_FOR_GOOD
    }

    /// It's connected anew, or its main writes to it: worth another question.
    pub(crate) fn ask_anew(&mut self) {
        self.refusals = 0;
        self.behind = Duration::ZERO;
        self.keeps_removals = true;
    }

    pub(crate) fn retry_after_conflict(&self) -> Option<Duration> {
        (!self.behind.is_zero()).then_some(self.behind)
    }

    fn longer_wait(&self) -> Duration {
        (self.behind * 2).clamp(Duration::from_secs(2), Duration::from_secs(300))
    }

    pub(crate) fn retry_blocked_offer(&mut self) -> Duration {
        self.behind = self.longer_wait();
        let left = self.skill_wait_left(self.clock.now());
        if left.is_zero() { self.behind } else { self.behind.min(left) }
    }

    fn behind(&mut self, takeover_in: u64) -> Error {
        let wait = self.longer_wait();
        // The later main can reclaim at expiry. Don't sleep through the
        // end of the restart grace, or ask in a tight loop just before it.
        self.behind = if takeover_in == 0 { wait } else {
            wait.min(Duration::from_millis(takeover_in.max(2_000)))
        };
        Error::Conflict
    }

    pub fn new(files: &Files, link: &Link, test_clock: bool) -> Result<Self, Error> {
        let settings = files
            .read::<TakeoverSettings>("setup-takeover.json")
            .ok()
            .flatten();
        let seen = files.read::<Observation>(RECORD)?.filter(|lease| {
            link.setup
                .as_ref()
                .is_some_and(|s| s.position.id == lease.setup)
        });
        Ok(Self {
            http: client()?,
            clock: Clock {
                offset_file: test_clock.then(|| files.clone()),
            },
            relay: None,
            renewable: None,
            ignored_floor: None,
            behind: Duration::ZERO,
            restore_wait: None,
            seen,
            vouched: None,
            observed_here: false,
            skill_wait: None,
            always_on: settings
                .and_then(|settings| settings.always_on)
                .unwrap_or(kuvo_os::platform::ON_LINUX),
            refusals: 0,
            keeps_removals: true,
            removals_done: false,
        })
    }

    /// Only the isolated relay fixture has a clock file. Its actual offset,
    /// not an unrelated directory notification, advances the lease deadline.
    pub(crate) fn test_clock_offset(&self) -> Option<i64> {
        self.clock.test_offset()
    }

    fn latest(&self) -> Option<&Observation> {
        let seen = self.seen.as_ref()?;
        self.vouched.as_ref().filter(|lease| lease.setup == seen.setup && lease.term == seen.term).or(Some(seen))
    }

    /// Whether the main's word of a lease says more than is known here.
    pub(crate) fn news(&self, term: u64, expires: u64) -> bool {
        self.latest().is_none_or(|lease| term > lease.term || term == lease.term && expires > lease.expires)
    }

    /// Takes the main's word that it renewed its lease, for as long as a renewal lasts from when
    /// it came, `waited` ago.
    /// Only while the lease is known to hold here already, and is still the same one: None is for
    /// this computer to ask the relay.
    pub(crate) fn vouch(&mut self, link: &Link, term: u64, expires: u64, waited: Duration) -> Option<Observation> {
        let latest = self.latest().filter(|lease| lease.term == term && lease.expires < expires)?;
        if !self.holds(link) {
            return None;
        }
        let mut now = self.clock.now();
        let waited = waited.as_millis() as u64;
        now.wall = now.wall.saturating_sub(waited);
        now.uptime -= waited as f64;
        let vouched = Observation { expires, since: now, valid_after: now, duration: RENEWED_FOR, ..latest.clone() };
        self.vouched = Some(vouched.clone());
        Some(vouched)
    }

    /// As if the relay had just named this computer, the main one of `link`, the holder.
    #[cfg(test)]
    pub(crate) fn hold(&mut self, link: &Link) {
        let (setup, now) = (link.setup().unwrap(), self.clock.now());
        self.observed_here = true;
        self.seen = Some(Observation {
            setup: setup.position.id.clone(), holder: setup.position.primary.clone(), sign: setup.sign.clone(),
            term: 1, expires: 0, high: 0, number_floor: None, relay_host: false, since: now, valid_after: now,
            duration: MAX_TIME, roster_digest: None,
        });
    }

    pub fn holds(&self, link: &Link) -> bool {
        self.observed_here
            && self.latest().is_some_and(|lease| {
                link.setup().is_ok_and(|setup| {
                    setup.position.id == lease.setup
                        && setup.position.primary == lease.holder
                        && setup.sign == lease.sign
                        && lease.fresh(&self.clock)
                })
            })
    }

    /// The lease as last heard from the relay here, to ask again whether it still holds.
    pub(crate) fn current(&self) -> Option<Reading> {
        self.observed_here.then(|| self.latest().map(|seen| self.reading(seen))).flatten()
    }

    pub(crate) fn needs_number_reserve(&self, files: &Files, link: &Link) -> bool {
        let Ok(setup) = link.setup() else {
            return false;
        };
        if setup.role != Role::Primary {
            return false;
        }
        let Some(seen) = &self.seen else { return true };
        let Ok((known, requested)) = ledger_bounds(files, &setup.position.id) else {
            return false;
        };
        seen.high < NUMBER_MAX && (requested > seen.high || known.saturating_add(50) > seen.high)
    }

    pub(crate) fn roster_current(&self, link: &Link) -> bool {
        let digest = roster_digest(link).ok();
        self.seen.as_ref().is_some_and(|seen| {
            seen.setup
                == link
                    .setup()
                    .map(|s| s.position.id.as_str())
                    .unwrap_or_default()
                && seen.roster_digest == digest
        })
    }

    /// Wake for renewal twenty seconds before expiry, for the activation of a transferred
    /// grant, or for takeover at the relay's earliest allowed time. Do not trust another
    /// computer's claimed expiration; its mail only asks us to observe the relay again.
    pub(crate) fn next_observation(&self, holder: bool, takeover_in: u64) -> Duration {
        let Some(seen) = self.latest() else {
            return Duration::from_secs(2);
        };
        let begins = seen.starts_in(&self.clock);
        let remaining = seen.remaining(&self.clock);
        let millis = if begins > 0 {
            begins
        } else if holder && remaining > 20_000 {
            remaining - 20_000
        } else if holder && remaining > 0 {
            remaining.min(2_000)
        } else if remaining > 0 {
            remaining
        } else {
            takeover_in.max(2_000)
        };
        Duration::from_millis(millis.max(500))
    }

    pub(crate) fn skill_grace(&mut self, term: u64) -> Duration {
        let now = self.clock.now();
        if self.skill_wait.is_none_or(|(waiting, _)| waiting != term) {
            self.skill_wait = Some((term, now));
        }
        self.skill_wait_left(now)
    }

    fn skill_wait_left(&self, now: Timestamp) -> Duration {
        let Some((_, since)) = self.skill_wait else { return Duration::ZERO };
        let elapsed = now.wall.saturating_sub(since.wall)
            .max((now.uptime - since.uptime).max(0.0) as u64);
        Duration::from_secs(120).saturating_sub(Duration::from_millis(elapsed))
    }

    pub(crate) fn waiting_for_skills(&self) -> bool {
        self.skill_wait.is_some() && !self.skill_wait_left(self.clock.now()).is_zero()
    }

    pub(crate) fn offer_waits_for_skills(&self) -> bool {
        self.restore_wait.is_some() && self.waiting_for_skills()
    }

    pub(crate) fn can_promote(&self, identity: &Identity) -> bool {
        self.observed_here
            && self.seen.as_ref().is_some_and(|lease| {
                lease.holder == identity.public
                    && lease.sign == identity.sign
                    && lease.fresh(&self.clock)
            })
    }

    /// The lease renewed on the open connection, when it would say what the last signed renewal said:
    /// the same answer as a request gets. None for whatever reason: to be asked with a request, which
    /// brings another pass.
    async fn renew_on_connection(&mut self, identity: &Identity, terms: &Terms) -> Option<Reply> {
        let renewable = self.renewable.take().filter(|renewable| renewable.terms == *terms)?;
        let relay = self.relay.as_ref().filter(|relay| relay.connection() == Some(renewable.connection))?;
        let seen = self.seen.as_ref().filter(|seen| {
            seen.setup == terms.setup && seen.term == terms.term && seen.holder == identity.public && seen.sign == identity.sign
        })?;
        let Renewed { expires, remaining } =
            relay.renew_lease(renewable.connection, renewable.pass, wall()).await.ok().flatten()?;
        let remaining = remaining.into();
        let reply = Reply {
            lease: Some(Lease { holder: seen.holder.clone(), sign: seen.sign.clone(), term: seen.term, expires, high: seen.high }),
            raised: false,
            remaining,
            starts_in: 0,
            takeover_in: remaining,
            relay_host: seen.relay_host,
            pass: None,
            done: false,
        };
        self.renewable = Some(renewable);
        Some(reply)
    }

    async fn post(&self, url: reqwest::Url, identity: &Identity, body: &[u8]) -> Result<reqwest::Response, Error> {
        let signature = SigningKey::from_bytes(&identity.seed).sign(&[DOMAIN, body].concat());
        Ok(self
            .http
            .post(url)
            .json(&serde_json::json!({
                "data": encode(body), "signature": encode(&signature.to_bytes()),
            }))
            .send()
            .await?)
    }

    async fn ask(&self, url: reqwest::Url, identity: &Identity, body: &[u8]) -> Result<Reply, Error> {
        Ok(self.post(url, identity, body).await?.error_for_status()?.json().await?)
    }

    /// A request about removals, not about the lease.
    async fn about_removals<T: serde::de::DeserializeOwned>(&self, link: &Link, identity: &Identity, more: serde_json::Value) -> Result<Option<T>, Error> {
        let mut body = serde_json::json!({
            "setup": link.setup()?.position.id, "computer": identity.public, "sign": identity.sign, "at": wall(),
        });
        body.as_object_mut().expect("an object").extend(crate::object(more));
        let relay = link.relay.as_deref().ok_or(Error::Invalid("missing setup relay"))?;
        unless_refused(self.post(address(relay)?, identity, &serde_json::to_vec(&body).expect("removal request serializes")).await?).await
    }

    /// What this computer's main left for it as it removed it.
    pub(crate) async fn removal_left(&self, link: &Link, identity: &Identity) -> Result<Option<Left>, Error> {
        self.about_removals(link, identity, serde_json::json!({"action": "removal"})).await
    }

    /// What the computers this one removed said, by computer.
    pub(crate) async fn removals_said(&self, link: &Link, identity: &Identity) -> Result<std::collections::BTreeMap<String, kuvo_wire::documents::Envelope>, Error> {
        #[derive(Deserialize)]
        struct Said { done: std::collections::BTreeMap<String, kuvo_wire::documents::Envelope> }
        let said: Option<Said> = self.about_removals(link, identity, serde_json::json!({"action": "removal"})).await?;
        Ok(said.map(|said| said.done).unwrap_or_default())
    }

    /// Leaves a removal for `target` (what it signs with, the operation and the removal, sealed), or takes
    /// back what's there. Answers whether that's so now, and None where the relay refuses it. (It may be
    /// done with it already, as another main left it: `removals_done`.)
    pub(crate) async fn leave_removal(&mut self, link: &Link, identity: &Identity, target: &str, left: Option<(&str, &str, &str)>) -> Result<Option<bool>, Error> {
        #[derive(Deserialize)]
        struct Said {
            #[serde(default)]
            kept: bool,
            #[serde(default)]
            gone: bool,
            #[serde(default)]
            done: bool,
        }
        let body = match left {
            Some((sign, operation, note)) => serde_json::json!({"action": "remove", "target": target, "targetSign": sign, "operation": operation, "note": note}),
            None => serde_json::json!({"action": "remove", "target": target, "note": null}),
        };
        let said: Option<Said> = self.about_removals(link, identity, body).await?;
        self.keeps_removals &= said.is_some() || left.is_none();
        self.removals_done |= said.as_ref().is_some_and(|said| said.done);
        Ok(said.map(|said| said.kept || said.gone))
    }

    pub async fn request(
        &mut self,
        files: &Files,
        link: &Link,
        identity: &Identity,
        action: Action,
        term: u64,
        target: Option<&str>,
    ) -> Result<Option<(Observation, u64)>, Error> {
        self.ask_lease(files, link, identity, action, term, target, Recovery::None).await?.observation()
    }

    /// After an update the relay may understand the request. Use the
    /// signed renewal already needed for the new connection to find out.
    pub(crate) fn retry_floor(&self, term: u64) -> bool {
        let Some(connection) = self.relay.as_ref().and_then(RelayHandle::connection) else { return false };
        self.ignored_floor.is_some_and(|(old, sent)| old == term && sent != Some(connection))
    }

    /// The relay restarted its count. Advance it before signing the next
    /// checkpoint so a computer that remembers that term can follow us.
    pub(crate) async fn renew_past(&mut self, files: &Files, link: &Link, own: &Identity, previous: u64) -> Result<(), Error> {
        let term = self.seen.as_ref().ok_or(Error::Conflict)?.term;
        if previous >= term {
            if self.ignored_floor.is_some_and(|(old, _)| old == term) || previous >= kuvo_wire::documents::MAX_SEQUENCE - 1 {
                return Err(Error::Conflict);
            }
            let (grant, _) = self.ask_lease(files, link, own, Action::Renew, term, None, Recovery::Raise(previous + 1))
                .await?.observation()?.ok_or(Error::Conflict)?;
            if grant.term <= previous { return Err(Error::Conflict); }
        }
        if !self.can_promote(own) { return Err(Error::Conflict); }
        Ok(())
    }

    pub(crate) async fn ask_lease(
        &mut self,
        files: &Files,
        link: &Link,
        identity: &Identity,
        action: Action,
        term: u64,
        target: Option<&str>,
        recovery: Recovery,
    ) -> Result<Check, Error> {
        let term_floor = match recovery { Recovery::Raise(term) => Some(term), _ => None };
        let setup = link.setup()?;
        let relay = link
            .relay
            .as_deref()
            .ok_or(Error::Invalid("missing setup relay"))?;
        let url = address(relay)?;
        let bootstrap = matches!(action, Action::Claim) && term == 0 && setup.role == Role::Primary;
        let roster = if matches!(action, Action::Renew | Action::Transfer) || bootstrap {
            Some(relay_lists(link)?)
        } else {
            None
        };
        let roster_hash = roster.as_ref().map(digest_lists);
        let (roster, removed) = roster.unzip();
        let removed = removed.filter(|removed| !removed.is_empty() && !self.roster_current(link));

        let next = link
            .value(SharedKind::QueueNumberAllocation)
            .and_then(|value| value.get("next"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            .saturating_sub(1);
        let old = setup
            .extra
            .get("numberCeiling")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let (known, requested) = if matches!(action, Action::Read) {
            (0, 0)
        } else {
            number_high(files, &setup.position.id)?
        };
        let local = if matches!(action, Action::Read) {
            0
        } else {
            local_ceiling(files, &setup.position.id)?
        };
        let high = next.max(old).max(known).max(requested).max(local);
        let outgoing = match action {
            Action::Read => None,
            Action::Renew => {
                let floor = self
                    .seen
                    .as_ref()
                    .map_or(0, |l| l.number_floor.unwrap_or(l.high));
                Some(
                    high.max(floor)
                        .saturating_add(200)
                        .max(requested)
                        .min(999_999),
                )
            }
            _ => Some(high),
        };
        let connection = self.relay.as_ref().and_then(RelayHandle::connection);
        // Raising the term needs a signature, but can still get a pass
        // for the next renewal on this connection.
        let terms = matches!(action, Action::Renew).then(|| Terms {
            setup: setup.position.id.clone(),
            term,
            high: outgoing.unwrap_or_default(),
            roster: roster_hash.clone().unwrap_or_default(),
        });
        // (From before it's said: the relay counts from when it hears it, which is never earlier.)
        let mut since = self.clock.now();
        let mut renewed = None;
        if setup.role == Role::Primary && term_floor.is_none() && let Some(terms) = &terms {
            renewed = self.renew_on_connection(identity, terms).await;
        }
        let reply = if let Some(reply) = renewed {
            reply
        } else {
            since = self.clock.now();
            let connection = terms.as_ref().and(connection);
            let body = serde_json::to_vec(&Request {
                action,
                setup: &setup.position.id,
                computer: &identity.public,
                sign: &identity.sign,
                at: wall(),
                term,
                term_floor,
                bootstrap,
                always_on: self.always_on,
                target,
                high: outgoing,
                roster,
                removed,
                connection: connection.map(|connection| encode(&connection.address)),
            })
            .expect("lease request serializes");
            let reply = self.ask(url, identity, &body).await;
            match &reply {
                Ok(reply) => {
                    self.refusals = 0;
                    self.removals_done |= reply.done;
                }
                Err(error) if refused(error) => self.refusals = self.refusals.saturating_add(1),
                Err(_) => {}
            }
            let reply = reply?;
            if let (Some(mut terms), Some(connection), Some(pass)) =
                (terms, connection, reply.pass.as_deref().and_then(kuvo_wire::keys::decode_exact::<16>))
            {
                if let Some(grant) = &reply.lease {
                    terms.term = grant.term;
                }
                self.renewable = Some(Renewable { connection, pass, terms });
            }
            reply
        };
        let Some(lease) = reply.lease else {
            self.restore_wait = None;
            return Ok(Check::Observed(None));
        };
        if !plausible_turn(lease.term) {
            self.renewable = None;
            return Err(self.behind(0));
        }
        if kuvo_wire::keys::decode_exact::<32>(&lease.holder).is_none()
            || kuvo_wire::keys::decode_exact::<32>(&lease.sign).is_none()
        {
            return Err(Error::Invalid("relay lease reply"));
        }
        let mut valid_after = since;
        if reply.starts_in > 0 {
            let received = self.clock.now();
            valid_after = Timestamp {
                wall: received.wall.saturating_add(reply.starts_in),
                uptime: received.uptime + reply.starts_in as f64,
            };
        }
        let saved = self
            .seen
            .as_ref()
            .filter(|saved| saved.setup == setup.position.id);
        if let Some(saved) = saved && (saved.term > lease.term || saved.term == lease.term
            && (saved.expires > lease.expires || saved.since.wall > since.wall))
        {
            // Once takeover is allowed, give the later main one renewal
            // period to return. Check the same expired grant again before
            // offering our count. The relay still decides who gets it.
            if setup.role == Role::Member && saved.term > lease.term && plausible_turn(saved.term)
                && saved.since.wall <= since.wall && reply.remaining == 0
                && reply.starts_in == 0 && reply.takeover_in == 0
            {
                if matches!(action, Action::Read) {
                    let now = self.clock.now();
                    let start = self.restore_wait
                        .filter(|(term, expires, _)| (*term, *expires) == (lease.term, lease.expires))
                        .map_or(now, |(_, _, start)| start);
                    self.restore_wait = Some((lease.term, lease.expires, start));
                    let left = RENEWED_FOR.saturating_sub((now.uptime - start.uptime).max(0.0) as u64);
                    if left == 0 {
                        return Ok(Check::OfferSavedTurn(saved.term));
                    }
                    self.behind = Duration::from_millis(left);
                    return Err(Error::Conflict);
                }
            } else {
                self.restore_wait = None;
            }
            // A computer can have reclaimed its grant several times after
            // signing its last checkpoint. Only follow a different, enrolled
            // signer at a strictly higher setup number, confirmed directly
            // by the relay. Never claim, promote or accept a word this way.
            let follows = matches!(&recovery, Recovery::Follow(tips) if tips.iter().any(|(key, sign, term)|
                *key == lease.holder && *sign == lease.sign && *term <= lease.term));
            if !follows || lease.holder == identity.public || saved.since.wall > since.wall
                || reply.remaining == 0 || reply.starts_in > 0
            {
                return Err(self.behind(reply.takeover_in));
            }
        }
        // A stale renewal can also read back a higher term naming us.
        // Only a receipt for this write preserves the reservation and
        // confirms the roster that went with it.
        let raised = reply.raised && matches!(action, Action::Renew) && lease.holder == identity.public
            && lease.sign == identity.sign && lease.term > term
            && saved.is_some_and(|old| old.term == term && old.holder == lease.holder && old.sign == lease.sign);
        let number_floor = saved
            .filter(|saved| saved.term == lease.term || raised)
            .map_or(lease.high, |saved| {
                saved.number_floor.unwrap_or(saved.high.max(high))
            });
        let roster_digest = if roster_hash.is_some()
            && match action {
                Action::Claim => bootstrap && saved.is_none() && lease.holder == identity.public,
                Action::Renew => {
                    lease.holder == identity.public
                        && saved.is_some_and(|saved| {
                            raised || saved.term == lease.term && lease.expires > saved.expires
                        })
                }
                Action::Transfer => {
                    target == Some(lease.holder.as_str())
                        && saved.is_some_and(|saved| saved.term < lease.term)
                }
                Action::Read => false,
            } {
            roster_hash
        } else {
            saved
                .filter(|saved| saved.term == lease.term && saved.holder == lease.holder)
                .and_then(|saved| saved.roster_digest.clone())
        };
        let observed = Observation {
            setup: setup.position.id.clone(),
            holder: lease.holder,
            sign: lease.sign,
            term: lease.term,
            expires: lease.expires,
            high: lease.high,
            number_floor: Some(number_floor),
            relay_host: reply.relay_host,
            since,
            valid_after,
            duration: reply.remaining.min(MAX_TIME),
            roster_digest,
        };
        files.write(RECORD, &observed)?;
        self.behind = Duration::ZERO;
        self.restore_wait = None;
        if !saved.is_some_and(|old| old.term == observed.term && old.holder == observed.holder) {
            self.ignored_floor = None;
        } else if term_floor.is_some() && observed.term == term && observed.holder == identity.public
            && observed.sign == identity.sign && observed.fresh(&self.clock)
        {
            self.ignored_floor = Some((term, connection));
        }
        if !Self::expired(&observed) || self.skill_wait.is_some_and(|(term, _)| term != observed.term) {
            self.skill_wait = None;
        }
        self.seen = Some(observed.clone());
        self.vouched = None;
        self.observed_here = true;
        Ok(Check::Observed(Some((observed, reply.takeover_in))))
    }

    /// `observation`, kept to say later who holds the lease, by this lease's own clock.
    pub(crate) fn reading(&self, observation: &Observation) -> Reading {
        Reading { observation: observation.clone(), clock: self.clock.clone() }
    }

    pub fn expired(observation: &Observation) -> bool {
        observation.duration == 0
    }
}

/// Who is in the setup, and who was removed from it.
type Lists = (std::collections::BTreeMap<String, String>, Vec<String>);

/// How many of the removed ones the relay is told, the latest: with 128 computers it's within what the
/// relay takes in one request.
const REMOVED: usize = 64;

fn relay_lists(link: &Link) -> Result<Lists, Error> {
    let list = link.member_list()?;
    let mut removed: Vec<_> = list
        .left
        .iter()
        .rev()
        .filter(|key| !list.boxes.iter().any(|peer| peer.key == **key))
        .take(REMOVED)
        .cloned()
        .collect();
    removed.sort();
    let roster = list.boxes.into_iter().filter_map(|peer| Some((peer.key, peer.sign?))).collect();
    Ok((roster, removed))
}
fn digest_lists(lists: &Lists) -> String {
    use sha2::{Digest, Sha256};
    // (Without one that was removed, as the releases before wrote it.)
    let bytes = if lists.1.is_empty() { serde_json::to_vec(&lists.0) } else { serde_json::to_vec(lists) };
    encode(&Sha256::digest(bytes.expect("roster serializes")))
}
fn roster_digest(link: &Link) -> Result<String, Error> {
    Ok(digest_lists(&relay_lists(link)?))
}

const LOCAL_NUMBERS: &str = "run/setup-local-numbers.json";
const NUMBER_MAX: u64 = 999_999;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalNumbers {
    format_version: u64,
    setup: String,
    high: u64,
}

pub(crate) fn local_ceiling(files: &Files, setup: &str) -> Result<u64, Error> {
    let Some(numbers) = files.read::<LocalNumbers>(LOCAL_NUMBERS)? else {
        return Ok(0);
    };
    if numbers.format_version != 1 {
        return Err(Error::Version("solo Work Queue number reservation"));
    }
    Ok(if numbers.setup == setup {
        numbers.high.min(NUMBER_MAX)
    } else {
        0
    })
}

/// Also cover kept numbers and pending merge reservations that predate the local ceiling.
pub(crate) fn required_local_high(files: &Files, setup: &str) -> Result<u64, Error> {
    let (known, requested) = number_high(files, setup)?;
    Ok(known.max(requested).max(local_ceiling(files, setup)?))
}

/// Reserve locally before giving the number ledger a ceiling, so a join racing a ledger
/// write can never announce a relay ceiling below numbers the ledger is allowed to give out.
/// The actor cannot take the ledger lock here: the ledger holds it while asking the actor.
pub(crate) fn reserve_local_numbers(files: &Files, setup: &str, floor: u64) -> Result<u64, Error> {
    let previous = local_ceiling(files, setup)?;
    let (known, requested) = if previous == 0 {
        number_high(files, setup)?
    } else {
        ledger_bounds(files, setup)?
    };
    let high = known
        .max(floor)
        .saturating_add(200)
        .max(requested)
        .max(previous)
        .min(NUMBER_MAX);
    if high != previous {
        files.write(
            LOCAL_NUMBERS,
            &LocalNumbers {
                format_version: 1,
                setup: setup.into(),
                high,
            },
        )?;
    }
    Ok(high)
}

fn ledger_bounds(files: &Files, setup: &str) -> Result<(u64, u64), Error> {
    use kuvo_store::work_queue::state;
    use serde_json::Value;
    let ledger = files
        .queue_state::<Value>(state::NUMBERS)?
        .unwrap_or(Value::Null);
    if ledger
        .get("formatVersion")
        .is_some_and(|version| !matches!(version.as_f64(), Some(0.0 | 1.0)))
    {
        return Err(Error::Version("Work Queue ledger"));
    }
    let mut high = ledger["next"].as_u64().unwrap_or(1).saturating_sub(1);
    for field in ["leases", "used"] {
        if let Some(ranges) = ledger[field].as_array() {
            high = ranges
                .iter()
                .filter_map(|range| range.get(1).and_then(Value::as_u64))
                .fold(high, u64::max);
        }
    }
    high = high
        .max(
            ledger["quorum"]["votes"][setup]["to"]
                .as_u64()
                .unwrap_or_default(),
        )
        .max(
            ledger["quorum"]["observed"][setup]
                .as_u64()
                .unwrap_or_default(),
        );
    if let Some(given) = ledger["given"].as_object() {
        for grant in given.values() {
            high = high.max(grant["to"].as_u64().unwrap_or_default());
            if let Some(ranges) = grant["granted"].as_array() {
                high = ranges
                    .iter()
                    .filter_map(|range| range.get(1).and_then(serde_json::Value::as_u64))
                    .fold(high, u64::max);
            }
        }
    }
    Ok((
        high.min(NUMBER_MAX),
        ledger["reserveThrough"]
            .as_u64()
            .unwrap_or_default()
            .min(NUMBER_MAX),
    ))
}

fn number_high(files: &Files, setup: &str) -> Result<(u64, u64), Error> {
    use kuvo_store::work_queue::state;
    let (high, requested) = ledger_bounds(files, setup)?;
    // (What computers on older versions told of their own items counts too.)
    let (own, states) = files.queue(|tables| Ok((tables.highest_number()?, tables.states()?)))?.unwrap_or_default();
    let high = states.iter().filter(|(name, _)| name.starts_with(state::PEER))
        .flat_map(|(_, told)| {
            told["items"].as_array().into_iter().flatten().filter_map(|item| item["number"].as_u64())
                .chain(["number", "top"].into_iter().filter_map(|field| told[field].as_u64()))
        })
        .fold(high.max(own), u64::max);
    Ok((high.min(999_999), requested))
}

#[cfg(test)]
mod freshness_tests {
    use super::*;

    /// A computer names the holder of its last lease reading as main on its account calls for as
    /// long as that reading stays fresh (`SetupHandle::lease_holder`, from `Client::reading`).
    /// A Mac that read the lease as its own and then slept past that reading has no word on who is
    /// main when it wakes: a sandbox may have taken main and been stopped as main meanwhile. Its
    /// wall clock moved on while it slept (the test clock stands in for that); its uptime didn't,
    /// nor did `std::time::Instant`, which on macOS is CLOCK_UPTIME_RAW and stops while asleep.
    #[tokio::test]
    async fn a_reading_from_before_a_sleep_names_no_main_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path().to_owned());
        let client = Client {
            http: reqwest::Client::new(),
            clock: Clock { offset_file: Some(files.clone()) },
            relay: None,
            renewable: None,
            ignored_floor: None,
            behind: Duration::ZERO,
            restore_wait: None,
            seen: None,
            vouched: None,
            observed_here: true,
            skill_wait: None,
            always_on: false,
            refusals: 0,
            keeps_removals: true,
            removals_done: false,
        };
        let now = client.clock.now();
        let reading = Observation {
            setup: "setup".into(), holder: "mac".into(), sign: "sign".into(), term: 1, expires: 0,
            high: 0, number_floor: None, relay_host: false, since: now, valid_after: now,
            duration: MAX_TIME, roster_digest: None,
        };
        let kept = client.reading(&reading);
        assert_eq!(kept.holder(), Some("mac"), "fresh as read");

        // Asleep for three minutes, longer than any reading stays fresh.
        files.write("run/test-setup-clock.json", &serde_json::json!({"offset": 180_000})).unwrap();
        assert!(!reading.fresh(&client.clock));
        assert_eq!(kept.holder(), None, "the reading from before the sleep still names a main");
    }
}
