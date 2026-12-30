//! Setup-wide catalogue and computer-local encrypted copies. Only an accepted
//! catalogue from the current main authorizes transfer or use of a new copy.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_peers::{
    directory::ComputerKey,
    relay::{RelayEvent, RelayHandle, Sender},
    setup_lists::Reader,
};
use kuvo_os::threads::in_place;
use kuvo_setup::SetupHandle;
use kuvo_wire::{
    keys::{Host, decode_exact, encode},
    mail::Envelope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use zeroize::Zeroizing;

use super::{
    Error, Grant, How, Item, Result, Values, Who, activity::Entry, crypto, routes::Resident,
    store::Choice,
};

pub const FEATURE: &str = "vault.copies";
/// Reads the list beside the setup document.
const LIST_FEATURE: &str = kuvo_setup::VAULT_LIST_FEATURE;
const COPY_FEATURES: [&str; 3] = [FEATURE, "vault.grants-default", pause::PAUSE_FEATURE];
/// A computer that changes or deletes an item it alone keeps when another computer asks it to
/// (#5646): the item's value never leaves it to do so.
pub const HOLDER_CHANGES: &str = "vault.holder-changes";
const HOLDER_CONDITIONAL: &str = "vault.holder-conditional";
/// How long a change asked of the computer that keeps an item waits for its answer: that computer
/// has the main accept it first.
const HOLDER_WAIT: Duration = Duration::from_secs(45);
const WAIT: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_secs(5);
const PART_BYTES: usize = 24_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_PARTS: usize = MAX_BYTES.div_ceil(PART_BYTES);
const FIELD: &str = "vaultCopies";

mod activity;
mod batches;
mod current;
mod draft;
mod list;
mod pause;
mod rows;
pub(super) use batches::{BYTES as BYTES_AT_ONCE, Batch, Copied, ITEMS as MOST_AT_ONCE};
pub(super) use list::Closed;
pub(super) use pause::{PauseChange, PauseTarget, PendingPause};
use current::{Current, refused_for_good, waits_on};
use draft::{Draft, Names};
use list::{Ask, List, RowsPage, Signed};
use rows::Late;
pub(super) use rows::Returned;
use kuvo_store::vault_list::{At, Missing, Row, Why, removal};
use activity::{ActivityQuery, ActivityReply, ActivityWaiters};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Catalogue {
    pub items: Vec<Item>,
    #[serde(default)]
    pub grants: Vec<Grant>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused_all: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_bots: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_items: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pause_versions: BTreeMap<String, String>,
    /// For the change that's being made: when items that come from an old main last changed there, and
    /// when the ones it removed were. The list keeps those numbers, so the later one of two counts
    /// whoever comes back first.
    #[serde(skip)]
    pub since: BTreeMap<String, At>,
    #[serde(skip)]
    pub gone: BTreeMap<String, (At, Option<u64>)>,
}

impl Catalogue {
    fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Proposal {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inline_key: bool,
    pub setup: String,
    pub sender: String,
    pub id: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Item>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_values"
    )]
    pub values: Option<Values>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated_name: Option<String>,
    #[serde(default)]
    pub grants: Vec<Grant>,
    /// Who may use a new item, chosen as it was added, each with its own Asks First (`[]`: nobody
    /// but you); none: its default. Sent only to a main that advertises `vault.run` (an older one
    /// would give its default instead, so it's refused before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<Vec<Choice>>,
    /// Where the list stood for whoever adds this (`kuvo_store::vault_list`), so an add that waited
    /// never brings back what was removed meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<At>,
    /// Why it was paused, for an item that's in the list again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
    /// The list's number at which that item itself last changed: a later change of it is newer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<At>,
    pub by: String,
}

fn serialize_optional_values<S: serde::Serializer>(
    values: &Option<Values>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    match values {
        None => serializer.serialize_none(),
        Some(values) => serializer.serialize_some(
            &values
                .iter()
                .map(|(field, secret)| (field, secret.expose()))
                .collect::<BTreeMap<_, _>>(),
        ),
    }
}

impl Proposal {
    // An inline save is never re-proposed. Only the main needs an encrypted
    // journal for the interval between publishing and installing. Requiring
    // the *new* revision as its predecessor makes even older readers discard
    // an uncommitted record. An accepted record is settled first as usual.
    pub(super) fn for_publication(mut self) -> Self {
        if self.inline_key {
            self.before = Some(self.revision.clone());
        }
        self
    }

    pub(super) fn accepted(&self, catalogue: &Catalogue) -> bool {
        let kept = catalogue.item(&self.id);
        match &self.item {
            Some(_) => kept.is_some_and(|item| item.revision.as_deref() == Some(&self.revision)),
            None => kept.is_none(),
        }
    }
    pub(super) fn fits(&self, catalogue: &Catalogue) -> bool {
        self.follows(catalogue.item(&self.id))
    }
    // A key approved for an integration must never inherit command permissions.
    // Recognize this from the signed list, even with a main that answers only 409.
    fn conflicts_with_grant(&self, catalogue: &Catalogue) -> bool {
        !self.inline_key && self.before.is_some()
            && self.item.as_ref().is_some_and(|item| !item.integration_approvals.is_empty())
            && catalogue.grants.iter().any(|grant| grant.item == self.id)
    }

    /// Whether it's a change of the item as the list has it.
    fn follows(&self, listed: Option<&Item>) -> bool {
        listed.and_then(|item| item.revision.as_deref()) == self.before.as_deref()
    }
    fn for_peer(&self) -> Result<Value> {
        if self
            .item
            .as_ref()
            .is_some_and(|item| item.only_on_computer.is_some())
        {
            // Construct the metadata-only proposal without serializing its
            // local-only value, even into the relay's temporary allocation.
            Ok(json!({"setup":self.setup,"sender":self.sender,"id":self.id,
                "revision":self.revision,"before":self.before,"item":self.item,
                "migratedFrom":self.migrated_from,"migratedName":self.migrated_name,
                "grants":self.grants,"chosen":self.chosen,"at":self.at,"paused":self.paused,"changed":self.changed,"by":self.by}))
        } else {
            serde_json::to_value(self).map_err(|_| invalid())
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GrantChange {
    pub setup: String,
    pub sender: String,
    pub revision: String,
    // COMPAT(2027-03-11): beta grants and their pending files lack this field.
    // Remove the original-item fallback once all supported writers bind the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_revision: Option<String>,
    pub item: String,
    pub who: Who,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<How>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replace_scope: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub everyone_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<How>,
    pub at: u64,
}

impl GrantChange {
    // A scope reduction can only use access the target actually had. A
    // project is not covered by "all bots", and Ask must never become Own.
    // Require the exact previous grant and scope stamps, even after an edit.
    fn narrows(&self, catalogue: &Catalogue) -> bool {
        let Some(how) = self.how else { return false };
        let prior = self.current(catalogue);
        if prior.map(|g| (g.how, g.at)) != self.before.zip(self.before_at) {
            return false;
        }
        if !self.replace_scope || self.bots_before.is_none() && self.everyone_before.is_none() {
            return self.before == Some(How::Own) && how == How::Ask;
        }
        if self.bots_before != broad_at(catalogue, &self.item, true)
            || self.everyone_before != broad_at(catalogue, &self.item, false)
        {
            return false;
        }
        let broad = |who: Who| catalogue.grants.iter().find(|g| g.item == self.item && g.who == who);
        let covered = prior
            .or_else(|| matches!(self.who, Who::Bot { .. }).then(|| broad(Who::Bots { bots: true })).flatten())
            .or_else(|| broad(Who::Everyone { everyone: true }));
        covered.is_some_and(|g| how == How::Ask || g.how == How::Own)
    }

    fn may_retry(&self, catalogue: &Catalogue) -> bool {
        self.item_revision.is_some() || self.how.is_none() || self.narrows(catalogue)
    }

    fn same_item(&self, catalogue: &Catalogue) -> bool {
        if self.narrows(catalogue) || self.how.is_none() && self.current(catalogue).is_none_or(|grant| {
            Some(grant.at) == self.before_at && Some(grant.how) == self.before
        }) {
            return true;
        }
        let item = catalogue.item(&self.item);
        match &self.item_revision {
            Some(revision) => item.and_then(|item| item.revision.as_ref()) == Some(revision),
            // An inline replacement advances changed and clears grants.
            None => self.how.is_none() || item.is_some_and(|item| item.created == item.changed),
        }
    }

    fn current<'a>(&self, catalogue: &'a Catalogue) -> Option<&'a Grant> {
        catalogue.grants.iter().find(|grant| {
            grant.item == self.item && grant.who == self.who && grant.computer == self.computer
        })
    }
    fn accepted(&self, catalogue: &Catalogue) -> bool {
        let target = match self.how {
            Some(how) => self.current(catalogue).is_some_and(|grant| grant.how == how && grant.at == self.at),
            None => self.current(catalogue).is_none(),
        };
        // Once the reduction is applied, its previous grant no longer exists.
        // The exact target and date can settle the receipt, never authorize a write.
        let reduced = self.before == Some(How::Own) && self.how == Some(How::Ask)
            || self.replace_scope && (self.bots_before.is_some() || self.everyone_before.is_some());
        target && (reduced || self.same_item(catalogue))
            && (!self.replace_scope || !catalogue.grants.iter().any(|grant| grant.item == self.item && grant.who.broad()))
    }
    /// What's stricter counts also where the list said something else as it was asked for: the change
    /// then goes on from what the list says now, unless that was chosen later.
    fn stricter_on(&mut self, catalogue: &Catalogue) -> bool {
        let Some((how, at)) = self.current(catalogue).map(|grant| (grant.how, grant.at)) else { return false };
        if !self.same_item(catalogue) || at > self.at || !(self.how.is_none() || self.how == Some(How::Ask) && how == How::Own) {
            return false;
        }
        (self.before, self.before_at) = (Some(how), Some(at));
        if self.replace_scope {
            (self.bots_before, self.everyone_before) = (broad_at(catalogue, &self.item, true), broad_at(catalogue, &self.item, false));
        }
        true
    }
    fn fits(&self, catalogue: &Catalogue) -> bool {
        self.same_item(catalogue)
            && self.current(catalogue).map(|grant| grant.how) == self.before
            && self.current(catalogue).map(|grant| grant.at) == self.before_at
            && (!self.replace_scope || broad_at(catalogue, &self.item, true) == self.bots_before
                && broad_at(catalogue, &self.item, false) == self.everyone_before)
    }
}

fn broad_at(catalogue: &Catalogue, id: &str, bots: bool) -> Option<u64> {
    catalogue.grants.iter().find(|grant| grant.item == id && if bots {
        matches!(&grant.who, Who::Bots { bots: true })
    } else { matches!(&grant.who, Who::Everyone { everyone: true }) }).map(|grant| grant.at)
}

#[derive(Serialize, Deserialize)]
pub(super) struct PendingGrant {
    pub change: GrantChange,
    pub activity: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Message {
    Pause { change: PauseChange },
    ActivityQuery { query: ActivityQuery },
    ActivityReply { reply: ActivityReply },
    Grant {
        change: GrantChange,
    },
    CheckCatalogue {
        setup: String,
        epoch: u64,
    },
    CataloguePresence {
        setup: String,
        epoch: u64,
        seen: bool,
    },
    Propose {
        proposal: Proposal,
    },
    Answer {
        revision: String,
        status: u16,
        #[serde(default)]
        message: String,
    },
    Want {
        setup: String,
        id: String,
        revision: String,
    },
    Copy {
        setup: String,
        item: Item,
        #[serde(serialize_with = "serialize_optional_values")]
        values: Option<Values>,
    },
    /// Many new items at once, from an import: the main answers with the reason for each it
    /// doesn't take, by its place among them.
    ProposeMany { setup: String, revision: String, proposals: Vec<Proposal> },
    /// Many copies at once, each named with its revision.
    WantMany { setup: String, items: Vec<(String, String)> },
    CopyMany { setup: String, copies: Vec<batches::Copied>, last: bool },
    /// An integration's token for the receiving computer's own sign-in (#5571). It isn't a
    /// catalogue item: the receiver keeps it as a credential of its own and answers with `request`.
    Token {
        request: String,
        app: String,
        name: String,
        token: Zeroizing<String>,
    },
    /// A large change of the list, from the main before it's signed.
    ListAhead { change: Value },
    ListAsk { ask: Ask },
    ListRows { page: RowsPage },
    /// The answer to an ask for a list the sender doesn't have.
    ListWithout { at: At },
    /// What a computer said while it was the main, and the main now never got: to the main.
    ListLate { setup: String, revision: String, late: Vec<Late> },
    /// The main's list is from before the last one the sender has: the main signs it again.
    ListOlder { setup: String, at: At },
    /// A change to an item only the receiving computer keeps (#5646), asked from another computer:
    /// the receiver makes it as its own edit (`given`; none: a removal), and answers with
    /// `request`. New values come sealed in this mail; nothing of the item's goes back.
    #[serde(alias = "changeIfCurrent")]
    Change {
        request: String,
        id: String,
        #[serde(default)]
        given: Option<Map<String, Value>>,
        by: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Part {
    id: String,
    index: usize,
    of: usize,
    data: String,
}

struct Assembly {
    deadline: Instant,
    parts: Vec<Option<Zeroizing<Vec<u8>>>>,
}

#[derive(Default)]
struct Assemblies {
    pending: HashMap<(ComputerKey, String), Assembly>,
}

impl Assemblies {
    fn receive(&mut self, key: ComputerKey, part: Part) -> Option<Message> {
        if part.id.len() != 22
            || decode_exact::<16>(&part.id).is_none()
            || part.of == 0
            || part.of > MAX_PARTS
            || part.index >= part.of
            || part.data.len() > PART_BYTES.div_ceil(3) * 4
        {
            return None;
        }
        let decoded = Zeroizing::new(URL_SAFE_NO_PAD.decode(part.data).ok()?);
        if decoded.is_empty()
            || decoded.len() > PART_BYTES
            || (part.index + 1 < part.of && decoded.len() != PART_BYTES)
        {
            return None;
        }
        let now = Instant::now();
        self.pending.retain(|_, value| value.deadline > now);
        let id = (key, part.id);
        if !self.pending.contains_key(&id)
            && (self.pending.len() >= 16
                || self.pending.keys().filter(|(from, _)| *from == key).count() >= 2)
        {
            return None;
        }
        let assembly = self.pending.entry(id.clone()).or_insert_with(|| Assembly {
            deadline: now + WAIT,
            parts: (0..part.of).map(|_| None).collect(),
        });
        if assembly.parts.len() != part.of {
            return None;
        }
        assembly.parts[part.index] = Some(decoded);
        // (A large list comes in many parts: it has time as long as they keep coming.)
        assembly.deadline = now + WAIT;
        if assembly.parts.iter().any(Option::is_none) {
            return None;
        }
        let assembly = self.pending.remove(&id)?;
        let mut bytes = Zeroizing::new(Vec::new());
        for chunk in assembly.parts.into_iter().flatten() {
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() > MAX_BYTES {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }
}

fn needs_import(item: &Item, setup: &str) -> bool {
    item.fleet_setup.as_deref() != Some(setup) && item.can_adopt() && !item.integration_credential()
}

fn invalid() -> Error {
    Error::refused(400, "This vault change cannot be read.")
}
fn offline() -> Error {
    Error::refused(
        503,
        "The main computer must be available to change this setup's vault.",
    )
}
/// (Nor would the next one be, then.)
fn unanswered(asked: &Result<()>) -> bool {
    asked.as_ref().is_err_and(|error| error.status == 503)
}
fn accepted_pending() -> Error {
    Error::refused(
        503,
        "The main saved the vault change; this computer is still keeping its copy. Check the list again in a moment.",
    )
}
fn conflict() -> Error {
    Error::refused(409, "The vault item changed. Read the list and try again.")
}
fn token() -> Result<String> {
    Ok(encode(&*crypto::random::<16>()?))
}

pub(super) enum Edit {
    /// A new item, and who may use it where that was chosen as it was added.
    Add(Map<String, Value>, Option<Vec<Choice>>),
    Change(String, Map<String, Value>),
    Remove(String),
}

pub(super) struct Fleet {
    owners: kuvo_peers::ownership::Handle,
    setup: SetupHandle,
    peers: Reader,
    relay: RelayHandle,
    // The serial section covers the catalogue decision and local pending intent.
    // Relay replies never need this lock, so a forwarded edit can await its receipt.
    serial: AsyncMutex<()>,
    replies: Mutex<HashMap<String, (ComputerKey, oneshot::Sender<(u16, String)>)>>,
    catalogue_votes: Mutex<HashMap<ComputerKey, (String, u64, bool)>>,
    activity_waiters: ActivityWaiters,
    /// The list beside the setup of this ID, once it was needed.
    list: Arc<Mutex<Option<(String, List)>>>,
    wanted: Mutex<batches::Wanted>,
    /// The setup whose list alone is kept here, once that's been seen to.
    kept_list: Mutex<Option<Option<String>>>,
    /// The main was asked in vain: for a kept batch, for what it never got from here, and for a
    /// change that was made while it couldn't take it.
    vain: [Mutex<batches::Vain>; 3],
    /// Told as the list beside the setup changes, or what's closed of it.
    moved: tokio::sync::watch::Sender<u64>,
    home: std::path::PathBuf,
}

impl Fleet {
    pub fn start(
        resident: Arc<Resident>,
        setup: SetupHandle,
        peers: Reader,
        relay: RelayHandle,
        owners: kuvo_peers::ownership::Handle,
    ) -> Option<Arc<Self>> {
        let events = relay.subscribe()?;
        let fleet = Arc::new(Self {
            owners,
            setup,
            peers,
            relay,
            serial: AsyncMutex::new(()),
            replies: Mutex::new(HashMap::new()),
            catalogue_votes: Mutex::new(HashMap::new()),
            activity_waiters: Mutex::new(HashMap::new()),
            list: Arc::default(),
            wanted: Mutex::default(),
            vain: Default::default(),
            kept_list: Mutex::default(),
            moved: tokio::sync::watch::channel(0).0,
            home: resident.broker.home.clone(),
        });
        let service = fleet.clone();
        // The resident owns this service. The event task uses a weak reference
        // to the resident so dropping it ends the task rather than retaining it.
        tokio::spawn(service.run(Arc::downgrade(&resident), events));
        Some(fleet)
    }

    pub fn catalogue(&self) -> Result<Option<Arc<Catalogue>>> {
        self.current().filter(|setup| setup.has_list()).map(|setup| setup.catalogue()).transpose()
    }
    pub fn managed(&self) -> bool {
        self.setup.vault_setup().is_some_and(|setup| {
            setup.list.is_some()
                || !setup.main_here
                || !self.peers.view().roster.members.is_empty()
        })
    }

    pub fn prepare_access(&self, vault: &mut super::Vault) -> Result<()> {
        match self.current() {
            Some(setup) if setup.is_here() => {
                vault.set_fleet_fence(&setup.id, &self.here()?, &setup.catalogue()?, self.closed(&setup)?)?
            }
            Some(setup) => vault.uncertain_fleet(&setup.id),
            None => vault.clear_fleet_fence(),
        }
        Ok(())
    }

    /// The items as the setup lists them, and those only this computer has. `unlisted`: see
    /// `unlisted`.
    pub fn listed(&self, available: Vec<Value>, unlisted: &[(Item, &'static str)]) -> Result<Option<Vec<Value>>> {
        let Some(catalogue) = self.catalogue()? else {
            return Ok(None);
        };
        let here: std::collections::HashSet<&str> = available.iter().filter_map(|local| local["id"].as_str()).collect();
        let mut listed: Vec<_> = catalogue
            .items
            .iter()
            .map(|item| {
                let mut value = item.public();
                value["availableHere"] = json!(here.contains(item.id.as_str()));
                value
            })
            .collect();
        // An older local item remains visible until it is adopted; connection
        // credentials are not part of the setup-wide vault catalogue.
        let known = catalogue.by_id();
        listed.extend(
            available
                .into_iter()
                .filter(|local| local["id"].as_str().is_none_or(|id| !known.contains_key(id))),
        );
        listed.extend(unlisted.iter().map(|(item, _)| {
            let mut value = item.public();
            value["availableHere"] = json!(true);
            value
        }));
        Ok(Some(listed))
    }

    fn here(&self) -> Result<String> {
        self.peers
            .view()
            .roster
            .here
            .as_ref()
            .map(|key| encode(key))
            .ok_or_else(offline)
    }
    fn host(&self, key: &ComputerKey) -> Option<Host> {
        host_of(&self.peers, key)
    }
    fn main(&self, setup: &Current) -> Result<Host> {
        let key = decode_exact::<32>(&setup.primary).ok_or_else(offline)?;
        self.host(&key).ok_or_else(offline)
    }

    async fn send(&self, host: Host, value: &Value) -> Result<()> {
        send(&self.relay.sender, &self.peers, host, value).await
    }

    /// An integration's token, to computer `to` only, over this encrypted lane; its answer once
    /// it has kept the token (or why it didn't).
    pub async fn send_token(&self, to: &str, app: &str, name: &str, secret: &str) -> Result<()> {
        let key = decode_exact::<32>(to).ok_or_else(offline)?;
        self.owners.before_work(key, &["marketplace.token-copies"]).await
            .map_err(|error| Error::refused(503, error.to_string()))?;
        let host = self.host(&key).ok_or_else(offline)?;
        let request = token()?;
        // (Sent as the vault's copies are: sealed to that computer in its encrypted mail, in parts
        // whose bytes are wiped once sent; never written down on the way.)
        let message = json!({"kind":"token","request":request,"app":app,"name":name,"token":secret});
        self.request_from(host, &request, &message).await
    }

    /// Whether computer `key` (an item's holder) is still one of the setup's.
    pub fn in_setup(&self, key: &str) -> bool {
        decode_exact::<32>(key).is_some_and(|key| self.peers.view().roster.member(&key).is_some())
    }

    /// The computer that alone keeps item `id`, where that's another one (its key).
    pub fn holder_elsewhere(&self, id: &str) -> Option<String> {
        let setup = self.current()?;
        let owner = setup.catalogue().ok()?.item(id)?.only_on_computer.clone()?;
        (owner != "here" && Some(&owner) != self.here().ok().as_ref()).then_some(owner)
    }

    /// Item `id`, kept only on computer `holder`, changed there (`given`; none: removed) as that
    /// computer's own edit, asked over this encrypted lane; once it's done, this computer's copy
    /// of the list says so. A computer that isn't answering changes nothing, and says so.
    pub async fn change_on_holder(&self, holder: &str, id: &str, given: Option<Map<String, Value>>, by: String) -> Result<Value> {
        let key = decode_exact::<32>(holder).ok_or_else(offline)?;
        let view = self.peers.view();
        let name = view.roster.member(&key).map(|member| member.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| "The computer that keeps it".into());
        // (Where it's kept stays as it is: a change from here never has the holder share its value.)
        if given.as_ref().is_some_and(|given| given.contains_key("onlyHere")) {
            return Err(Error::refused(400, format!("Where it’s kept can’t be changed from here: its value stays on {name}.")));
        }
        let away = || Error::refused(503, format!("{name} isn’t answering, so nothing was changed. Try again once it’s back."));
        let conditional = given.as_ref().is_some_and(|body| body.contains_key("expectedChanged"));
        if view.lacks(&key, HOLDER_CHANGES) || conditional && view.lacks(&key, HOLDER_CONDITIONAL) {
            return Err(Error::refused(409, format!("{name} can take this change once Kuvo updates, which it does by itself.")));
        }
        self.owners.before_work(key, &[HOLDER_CHANGES]).await
            .map_err(|error| Error::refused(503, error.to_string()))?;
        let view = self.peers.view();
        let host = self.host(&key).ok_or_else(away)?;
        if conditional && !view.advertises(&key, HOLDER_CONDITIONAL) {
            return Err(away());
        }
        let before = self.current().and_then(|setup| setup.catalogue().ok()).and_then(|catalogue| catalogue.item(id).map(|item| item.revision.clone()));
        let request = token()?;
        // Even if the holder rolls back after announcing support, an older
        // receiver must never interpret a conditional edit as a plain change.
        let kind = if conditional { "changeIfCurrent" } else { "change" };
        let message = json!({"kind":kind,"request":request,"id":id,"given":given,"by":by});
        // (Only where it was never reached is nothing changed for sure: once it has the change,
        // it may still save it after this stops waiting.)
        let (tx, rx) = oneshot::channel();
        self.replies.lock().map_err(|_| offline())?.insert(request.clone(), (key, tx));
        let answer = async {
            self.send(host, &message).await.map_err(|_| away())?;
            match tokio::time::timeout(HOLDER_WAIT, rx).await {
                Ok(Ok((200, _))) => Ok(()),
                Ok(Ok((409, words))) if conditional && words == crate::config::CHANGED_SINCE =>
                    Err(Error::refused(409, crate::config::CHANGED_SINCE)),
                Ok(Ok((status, words))) => Err(Error::refused(status, format!("{name} couldn’t save it. {words}"))),
                _ => Err(Error::refused(504, format!("{name} has the change but hasn’t said it’s saved yet. Check again in a moment."))),
            }
        }
        .await;
        if let Ok(mut pending) = self.replies.lock() {
            pending.remove(&request);
        }
        answer?;
        // (Its answer comes once the main has the change; this computer's copy follows.)
        let mut changes = self.changes();
        let _ = tokio::time::timeout(WAIT, async {
            loop {
                let now = self.current().and_then(|setup| setup.catalogue().ok()).map(|catalogue| catalogue.item(id).map(|item| item.revision.clone()));
                if now.is_none_or(|now| now != before) || !changes.changed().await {
                    return;
                }
            }
        })
        .await;
        // (An edit answers with the item as this computer's list now has it; its value isn't here.)
        let item = self.current().and_then(|setup| setup.catalogue().ok()).and_then(|catalogue| catalogue.item(id).map(Item::public));
        Ok(match item {
            Some(mut item) => {
                item["availableHere"] = json!(false);
                json!({"item":item})
            }
            None => json!({}),
        })
    }

    /// Another computer asks for a change to an item only this one keeps: made here, as this
    /// computer's own edit.
    async fn change_held(&self, resident: &Arc<Resident>, id: String, given: Option<Map<String, Value>>, by: String) -> Result<()> {
        if given.as_ref().is_some_and(|given| given.contains_key("onlyHere")) {
            return Err(Error::refused(400, "Where it’s kept is changed only here."));
        }
        let held = self.current().and_then(|setup| setup.catalogue().ok()).and_then(|catalogue| catalogue.item(&id).and_then(|item| item.only_on_computer.clone()));
        if held.is_none() || held != self.here().ok() {
            return Err(Error::refused(409, "This computer doesn’t keep that item on its own."));
        }
        let edit = match given {
            Some(given) => Edit::Change(id, given),
            None => Edit::Remove(id),
        };
        self.edit(resident, by, edit).await.map(|_| ())
    }

    async fn ask(&self, setup: &Current, proposal: &Proposal) -> Result<()> {
        self.request(
            setup,
            &proposal.revision,
            json!({"kind":"propose","proposal":proposal.for_peer()?}),
        )
        .await
    }

    async fn request(&self, setup: &Current, revision: &str, message: Value) -> Result<()> {
        let host = self.main(setup)?;
        self.request_from(host, revision, &message).await
    }

    async fn request_from(&self, host: Host, revision: &str, message: &Value) -> Result<()> {
        self.request_within(host, revision, message, WAIT).await
    }

    async fn request_within(&self, host: Host, revision: &str, message: &Value, wait: Duration) -> Result<()> {
        self.answered(host, revision, message, wait).await.map(drop)
    }

    /// The same, with the words of its answer.
    async fn answered(&self, host: Host, revision: &str, message: &Value, wait: Duration) -> Result<String> {
        let key = host.key;
        let (tx, rx) = oneshot::channel();
        self.replies
            .lock()
            .map_err(|_| offline())?
            .insert(revision.into(), (key, tx));
        let result = async {
            self.send(host, message).await?;
            let (status, message) = tokio::time::timeout(wait, rx)
                .await
                .map_err(|_| offline())?
                .map_err(|_| offline())?;
            if status == 200 {
                Ok(message)
            } else {
                let message = if message == super::TAMPERED {
                    let view = self.peers.view();
                    let name = view.roster.members.iter().find(|peer| peer.key == key)
                        .map_or("the other computer", |peer| peer.name.as_str());
                    format!("The Vault on {name} is damaged, so nothing was changed. To rebuild it, open Kuvo on {name} and go to Settings › Vault.")
                } else {
                    message
                };
                Err(Error::refused(status, message))
            }
        }
        .await;
        if let Ok(mut pending) = self.replies.lock() {
            pending.remove(revision);
        }
        result
    }

    /// Only computers known to lack a feature hold up catalogue writes.
    fn check_copy_features(&self) -> Result<()> {
        let view = self.peers.view();
        let behind: Vec<&str> = view
            .roster
            .members
            .iter()
            .filter(|peer| COPY_FEATURES.iter().any(|feature| view.lacks(&peer.key, feature)))
            .map(|peer| peer.name.as_str())
            .collect();
        if behind.is_empty() {
            return Ok(());
        }
        Err(Error::refused(409, needs_update(&behind)))
    }

    /// Only the current main decides the canonical item and its name. The
    /// proposal's previous revision is checked before writing either store.
    fn capable_setup(&self, setup: &Current) -> Result<()> {
        let view = self.peers.view();
        self.check_copy_features()?;
        if !setup.main_here {
            let host = self.main(setup)?;
            if !view.relay_connected || view.standing(host.key, self.peers.now()).away() {
                return Err(offline());
            }
        }
        Ok(())
    }

    async fn catalogue_ready(
        &self,
        resident: &Arc<Resident>,
        setup: &Current,
    ) -> Result<bool> {
        let setup_id = setup.id.clone();
        if !setup.has_list()
            && blocking(resident, move |vault| vault.had_fleet_catalogue(&setup_id)).await?
        {
            return Err(Error::refused(
                409,
                "The setup's vault list is unavailable. Its existing copies have been kept.",
            ));
        }
        if !setup.has_list() && setup.main_here {
            let roster = self.peers.view();
            let votes = self.catalogue_votes.lock().map_err(|_| offline())?;
            if roster.roster.members.iter().any(|peer| {
                votes.get(&peer.key).is_some_and(|(id, epoch, seen)| {
                    id == &setup.id && *epoch == setup.epoch && *seen
                })
            }) {
                return Err(Error::refused(
                    409,
                    "The setup's vault list is unavailable. The other computers' existing copies have been kept.",
                ));
            }
            if roster.roster.members.iter().any(|peer| {
                !votes.get(&peer.key).is_some_and(|(id, epoch, seen)| {
                    id == &setup.id && *epoch == setup.epoch && !*seen
                })
            }) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn catalogue_available(&self, resident: &Arc<Resident>, setup: &Current) -> Result<()> {
        if self.catalogue_ready(resident, setup).await? {
            return Ok(());
        }
        Err(Error::refused(
            503,
            "Kuvo is checking whether the other computers already have a vault list.",
        ))
    }

    // Called under serial, before preparing a local edit or deciding a peer's
    // proposal. Finish the same import as background sync, including recovery
    // of any published intent. Votes and signed catalogue updates arrive
    // independently of serial. Never stage the edit against a partial list.
    async fn prepare_catalogue(
        &self,
        resident: &Arc<Resident>,
        initial: &Current,
    ) -> Result<Current> {
        // Leave time for the peer's answer before its request deadline.
        let deadline = tokio::time::Instant::now() + WAIT / 2;
        loop {
            let mut local = resident.changes();
            let mut signed = self.changes();
            let setup = self.current().filter(|next| {
                next.id == initial.id && next.epoch == initial.epoch && next.primary == initial.primary
            }).ok_or_else(offline)?;
            self.capable_setup(&setup)?;
            let ready = self.catalogue_ready(resident, &setup).await;
            // The Vault thread may already have recorded the first signed list
            // while we were checking whether one had ever been received.
            if !setup.has_list() && self.current().is_some_and(|next| next.has_list()) {
                continue;
            }
            let ready = ready?;
            let id = setup.id.clone();
            if ready && !blocking(resident, move |vault| {
                Ok(vault.fleet_items()?.iter().any(|item| needs_import(item, &id)))
            }).await? {
                return Ok(setup);
            }

            // A definite refusal before publication must not look like a
            // lost reply (503), which would let the sender replay the add.
            let waiting = || Error::refused(409, if ready {
                "Kuvo is bringing over older vault items. Try again in a moment."
            } else {
                "Kuvo is checking whether the other computers already have a vault list."
            });
            if tokio::time::Instant::now() >= deadline {
                return Err(waiting());
            }
            self.reconcile_locked(resident).await?;
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => return Err(waiting()),
                changed = local.changed() => changed.map_err(|_| offline())?,
                changed = signed.changed() => if !changed { return Err(offline()); },
            }
        }
    }

    /// The current main decides a proposed change of one item, and makes it in `draft`.
    fn admit(&self, setup: &Current, draft: &mut Draft, from: &str, here: &str, proposal: &mut Proposal) -> Result<()> {
        draft.admit(proposal, &setup.id, from, here, |proposal| {
            let changed = proposal.changed.zip(proposal.item.as_ref().map(|item| item.changed));
            self.takes_add(setup, &proposal.id, proposal.at, changed)
        }, || {
            let view = self.peers.view();
            decode_exact::<32>(from).and_then(|key| view.roster.member(&key).map(|peer| peer.name.clone())).unwrap_or_else(|| view.roster.name.clone())
        })
    }

    async fn decide(
        &self,
        resident: &Arc<Resident>,
        from: &str,
        mut proposal: Proposal,
    ) -> Result<()> {
        let setup = self.current()
            .filter(|setup| setup.main_here && setup.id == proposal.setup)
            .ok_or_else(offline)?;
        self.capable_setup(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        if from != proposal.sender {
            return Err(invalid());
        }
        let here = self.here()?;
        blocking(resident, |vault| vault.check_fleet_health()).await?;
        let catalogue = setup.catalogue()?;
        if proposal.accepted(&catalogue) {
            return Ok(());
        }
        let catalogue = in_place(|| {
            let mut draft = Draft::of((*catalogue).clone());
            self.admit(&setup, &mut draft, from, &here, &mut proposal).map(|()| draft.catalogue)
        })?;
        let touched = proposal.id.clone();
        // The main's value (if any) is sealed durably before publishing its
        // signed metadata. A crash between these steps is recovered from intent.
        let stage = proposal
            .item
            .as_ref()
            .is_none_or(|item| item.only_on_computer.is_none() || from == here);
        let (proposal, waits) = if stage {
            // (One that waited here already goes on waiting where it can't be signed now.)
            lend(resident, proposal.for_publication(), |vault, proposal| {
                let waits = vault.waits(&proposal.id);
                vault.keep_fleet_pending(proposal).map(|()| waits)
            }).await?
        } else {
            (proposal, false)
        };
        let result = self.save(&setup, from, &catalogue, [touched].into()).await;
        if let Err(error) = result {
            if stage && !waits && error.status != 503 {
                blocking(resident, move |vault| vault.drop_fleet_pending(&proposal.id)).await?;
            }
            return Err(error);
        }
        if stage {
            blocking(resident, move |vault| {
                vault.settle_fleet_pending(&proposal, &catalogue, &here)
            })
            .await
            .map_err(|_| accepted_pending())?;
        }
        resident.vault_changed();
        Ok(())
    }

    pub async fn grant(
        &self,
        resident: &Arc<Resident>,
        id: &str,
        who: Who,
        how: Option<How>,
        now: u64,
        activity: Vec<Entry>,
        replace_scope: bool,
    ) -> Result<Vec<Grant>> {
        let _serial = self.serial.lock().await;
        let setup = self.current().ok_or_else(offline)?;
        // Choose the grant store under the same lock as migration, so the item
        // cannot move into the catalogue between this check and the write.
        let catalogue = setup.catalogue()?;
        let Some(item) = catalogue.item(id) else {
            return resident.grant_local(id, who, how, now, activity, replace_scope).await;
        };
        self.capable_setup(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        let here = self.here()?;
        let computer = matches!(&who, Who::Project { .. }).then(|| here.clone());
        let previous = catalogue
            .grants
            .iter()
            .find(|grant| grant.item == id && grant.who == who && grant.computer == computer);
        let change = GrantChange {
            setup: setup.id.clone(),
            sender: here,
            revision: token()?,
            item_revision: Some(item.revision.clone().ok_or_else(conflict)?),
            item: id.into(),
            who,
            computer,
            before: previous.map(|grant| grant.how),
            before_at: previous.map(|grant| grant.at),
            replace_scope,
            bots_before: replace_scope.then(|| broad_at(&catalogue, id, true)).flatten(),
            everyone_before: replace_scope.then(|| broad_at(&catalogue, id, false)).flatten(),
            how,
            at: now,
        };
        let pending = PendingGrant { change, activity };
        let (pending, ()) =
            lend(resident, pending, |vault, pending| vault.keep_pending_grant(pending)).await?;
        self.submit_grant(resident, &setup, &pending, false).await?;
        let accepted = self.await_grant(&pending.change).await?;
        blocking(resident, move |vault| vault.settle_pending_grant(&pending))
            .await
            .map_err(|_| accepted_pending())?;
        resident.vault_changed();
        Ok(accepted.grants.clone())
    }

    /// `waits`: nobody is told of an answer, so one that's only for now keeps the change.
    async fn submit_grant(
        &self,
        resident: &Arc<Resident>,
        setup: &Current,
        pending: &PendingGrant,
        waits: bool,
    ) -> Result<()> {
        let change = &pending.change;
        let result = if setup.main_here {
            self.decide_grant(resident, &change.sender, change).await
        } else {
            self.request(
                setup,
                &change.revision,
                json!({"kind":"grant","change":change}),
            )
            .await
        };
        if result.as_ref().is_err_and(|error| if waits { refused_for_good(error.status) } else { error.status != 503 }) {
            let revision = change.revision.clone();
            blocking(resident, move |vault| vault.drop_pending_grant(&revision)).await?;
        }
        result
    }

    async fn decide_grant(
        &self,
        resident: &Arc<Resident>,
        from: &str,
        change: &GrantChange,
    ) -> Result<()> {
        let setup = self.current()
            .filter(|setup| setup.main_here && setup.id == change.setup)
            .ok_or_else(offline)?;
        self.capable_setup(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        if change.replace_scope && (change.how.is_none() || !matches!(&change.who, Who::Bot {..} | Who::Project {..})) { return Err(invalid()); }
        if from != change.sender
            || decode_exact::<16>(&change.revision).is_none()
            || matches!(&change.who, Who::Project { .. })
                && change.computer.as_deref() != Some(from)
            || !matches!(&change.who, Who::Project { .. }) && change.computer.is_some()
        {
            return Err(invalid());
        }
        let mut catalogue = (*setup.catalogue()?).clone();
        if catalogue.item(&change.item).is_none() {
            return Err(super::store::missing());
        }
        if change.how.is_some() && catalogue.item(&change.item).is_some_and(|i| !i.integration_approvals.is_empty()) {
            return Err(Error::refused(409, "Set access in Integrations."));
        }
        if change.accepted(&catalogue) {
            return Ok(());
        }
        if !change.fits(&catalogue) {
            if change.item_revision.is_none() && !change.same_item(&catalogue) {
                let view = self.peers.view();
                let name = view.roster.members.iter().find(|peer| encode(&peer.key) == from)
                    .map(|peer| peer.name.as_str()).filter(|name| !name.trim().is_empty())
                    .unwrap_or("this computer");
                let update = format!("Kuvo on {name} needs an update.");
                // Keep the reply within the old conflict message even for a long name.
                let words = if json!(update).to_string().len() <= json!(conflict().to_string()).to_string().len() {
                    update
                } else {
                    "Kuvo on this computer needs an update.".into()
                };
                return Err(Error::refused(409, words));
            }
            return Err(conflict());
        }
        catalogue.grants.retain(|grant| {
            grant.item != change.item
                || grant.who != change.who
                || grant.computer != change.computer
        });
        if change.replace_scope {
            catalogue.grants.retain(|grant| grant.item != change.item || !grant.who.broad());
        }
        if let Some(how) = change.how {
            catalogue.grants.push(Grant {
                item: change.item.clone(),
                who: change.who.clone(),
                how,
                at: change.at,
                computer: change.computer.clone(),
            });
        }
        self.save(&setup, from, &catalogue, [change.item.clone()].into()).await?;
        resident.vault_changed();
        Ok(())
    }

    async fn await_grant(&self, change: &GrantChange) -> Result<Arc<Catalogue>> {
        let mut changes = self.changes();
        tokio::time::timeout(WAIT, async {
            loop {
                let setup = self.current()
                    .filter(|setup| setup.id == change.setup)
                    .ok_or_else(offline)?;
                let catalogue = setup.catalogue()?;
                if change.accepted(&catalogue) {
                    return Ok(catalogue);
                }
                if !change.fits(&catalogue) {
                    return Err(conflict());
                }
                if !changes.changed().await {
                    return Err(offline());
                }
            }
        })
        .await
        .map_err(|_| offline())?
    }

    pub async fn edit(&self, resident: &Arc<Resident>, by: String, edit: Edit) -> Result<Value> {
        let conditional = matches!(&edit, Edit::Change(_, body) if body.contains_key("expectedChanged"));
        match self.edit_item(resident, by, edit).await {
            // A racing proposal was refused by the main (including an older
            // main). Give Settings the same conflict as a local writer.
            Err(error) if conditional && error.status == 409 && error.message == conflict().message =>
                Err(Error::refused(409, crate::config::CHANGED_SINCE)),
            result => result,
        }
    }

    async fn edit_item(&self, resident: &Arc<Resident>, by: String, edit: Edit) -> Result<Value> {
        let _serial = self.serial.lock().await;
        let setup = self.current().ok_or_else(offline)?;
        let inline_key = matches!(&edit, Edit::Add(given, _) if given.get("inlineKey") == Some(&Value::Bool(true)));
        // Keep a private add as a local original while the catalogue cannot change.
        // Reconciliation registers its metadata and grants after the update. As for
        // pre-join items, the value never leaves this computer.
        let edit = match edit {
            Edit::Add(given, chosen) if !inline_key
                && given.get("onlyHere") == Some(&Value::Bool(true))
                && self.check_copy_features().is_err() =>
            {
                return resident.add_local(by, given, chosen).await;
            }
            edit => edit,
        };
        if inline_key && !setup.main_here {
            let main = decode_exact::<32>(&setup.primary).ok_or_else(offline)?;
            let feature = if matches!(&edit, Edit::Add(given, _) if given.contains_key("replaceSaved")) {
                "vault.request-save"
            } else { "vault.request-key" };
            if !self.peers.view().advertises(&main, feature) {
                return Err(Error::refused(409, "Try again after the main computer updates."));
            }
        }
        let setup = self.prepare_catalogue(resident, &setup).await?;
        let catalogue = setup.catalogue()?;
        let here = self.here()?;
        let (setup_id, here_) = (setup.id.clone(), here.clone());
        if let Edit::Remove(id) = &edit
            && catalogue.item(id).is_none()
            && self.remove_unlisted(resident, id, by.clone()).await?
        {
            return Ok(json!({}));
        }
        let mut proposal = blocking(resident, move |vault| {
            vault.prepare_fleet_edit(&setup_id, &here_, &catalogue, by, edit)
        })
        .await?;
        proposal.at = self.standing(&setup)?;
        // A staged member edit also covers the only-on-this-computer case:
        // only its metadata goes to main, and its local secret survives a lost reply.
        if setup.main_here {
            let revision = proposal.revision.clone();
            let id = proposal.id.clone();
            self.decide(resident, &here, proposal).await?;
            return self.result(&setup.id, &id, &revision, inline_key);
        }
        proposal = lend(resident, proposal, |vault, proposal| vault.keep_fleet_pending(proposal)).await?.0;
        if let Err(error) = self.ask(&setup, &proposal).await {
            // A definite rejection never leaves a pending edit. An unavailable
            // reply can be retried with the same revision (no duplicate add).
            if error.status != 503 {
                blocking(resident, move |vault| vault.drop_fleet_pending(&proposal.id)).await?;
            }
            return Err(error);
        }
        let accepted = self.await_accept(&proposal).await?;
        proposal = lend(resident, proposal, move |vault, proposal| {
            vault.settle_fleet_pending(proposal, &accepted, &here)
        })
        .await
        .map_err(|_| accepted_pending())?
        .0;
        resident.vault_changed();
        let id = proposal.id.clone();
        let revision = std::mem::take(&mut proposal.revision);
        self.result(&setup.id, &id, &revision, inline_key)
    }

    fn result(&self, setup: &str, id: &str, revision: &str, inline_key: bool) -> Result<Value> {
        let current = self.current()
            .filter(|current| current.id == setup)
            .ok_or_else(offline)?;
        let catalogue = current.catalogue()?;
        match catalogue.item(id) {
            Some(item) if item.revision.as_deref() == Some(revision) => {
                let mut item = item.public();
                item["availableHere"] = json!(true);
                let mut result = json!({"item":item});
                if inline_key { result["revision"] = json!(revision); }
                Ok(result)
            }
            None => Ok(json!({})),
            _ => Err(conflict()),
        }
    }

    async fn await_accept(&self, proposal: &Proposal) -> Result<Arc<Catalogue>> {
        let mut changes = self.changes();
        tokio::time::timeout(WAIT, async {
            loop {
                let setup = self.current()
                    .filter(|setup| setup.id == proposal.setup)
                    .ok_or_else(offline)?;
                let catalogue = setup.catalogue()?;
                if proposal.accepted(&catalogue) {
                    return Ok(catalogue);
                }
                if !proposal.fits(&catalogue) {
                    return Err(conflict());
                }
                if !changes.changed().await {
                    return Err(offline());
                }
            }
        })
        .await
        .map_err(|_| offline())?
    }

    // A member can hear our announcement and start importing before we hear
    // theirs. Wait in the bounded request worker, never in the relay reader.
    async fn announced(&self, key: &ComputerKey) -> bool {
        let mut peers = self.peers.clone();
        tokio::time::timeout(WAIT, async {
            loop {
                let view = peers.view();
                if view.roster.member(key).is_none() {
                    return false;
                }
                if view.advertises(key, FEATURE) {
                    return true;
                }
                // A cached list may predate the member's update.
                if view.confirmed_announcement(&encode(key)).is_some() || peers.changed().await.is_err() {
                    return false;
                }
            }
        }).await.unwrap_or(false)
    }

    async fn receive(&self, resident: &Arc<Resident>, key: ComputerKey, message: Message) {
        let Some(host) = self.host(&key) else {
            return;
        };
        match message {
            Message::ActivityQuery { query } => self.serve_activity(resident, key, query).await,
            Message::ActivityReply { reply } => self.receive_activity_reply(key, reply),
            message @ (Message::ListAhead { .. } | Message::ListAsk { .. } | Message::ListRows { .. } | Message::ListWithout { .. }) => {
                self.receive_list(resident, host, key, message).await;
            }
            Message::ListOlder { setup, at } => {
                let _serial = self.serial.lock().await;
                if let Some(current) = self.current().filter(|current| current.id == setup && self.host(&key).is_some())
                    && let Err(error) = self.sign_again(&current, Some(at)).await
                {
                    eprintln!("Vault: the list couldn't be signed again: {error}");
                }
            }
            Message::ListLate { setup, revision, late } => {
                let _serial = self.serial.lock().await;
                let result = match self.current().filter(|current| current.id == setup && self.host(&key).is_some()) {
                    Some(current) => self.decide_late(&current, &encode(&key), late).await,
                    None => Err(offline()),
                };
                if result.is_ok() {
                    resident.vault_changed();
                }
                let (status, message) = result.map_or_else(|error| (error.status, error.to_string()), |()| (200, String::new()));
                let _ = self.send(host, &json!({"kind":"answer","revision":revision,"status":status,"message":message})).await;
            }
            Message::Pause { change } => {
                let _serial = self.serial.lock().await;
                if self.host(&key).is_none() { return; }
                let result = self.decide_pause(resident, &encode(&key), &change).await;
                let (status, message) = match result {
                    Ok(()) => (200, String::new()),
                    Err(error) => (error.status, error.to_string()),
                };
                let _ = self.send(host, &json!({"kind":"answer","revision":change.revision,"status":status,"message":message})).await;
            }
            Message::Grant { change } => {
                let _serial = self.serial.lock().await;
                if self.host(&key).is_none() {
                    return;
                }
                let result = self.decide_grant(resident, &encode(&key), &change).await;
                let (status, message) = match result {
                    Ok(()) => (200, String::new()),
                    Err(error) => (error.status, error.to_string()),
                };
                let _ = self.send(host, &json!({"kind":"answer","revision":change.revision,"status":status,"message":message})).await;
            }
            Message::CheckCatalogue { setup, epoch } => {
                let Some(current) = self.current().filter(|current| {
                    current.id == setup && current.epoch == epoch && current.primary == encode(&key)
                }) else {
                    return;
                };
                let seen = current.has_list()
                    || blocking(resident, {
                        let setup = setup.clone();
                        move |vault| vault.had_fleet_catalogue(&setup)
                    })
                    .await
                        .unwrap_or(true);
                let _ = self.send(host, &json!({"kind":"cataloguePresence","setup":setup,"epoch":epoch,"seen":seen})).await;
            }
            Message::CataloguePresence { setup, epoch, seen } => {
                if self.current().is_some_and(|current| {
                    current.main_here
                        && current.id == setup
                        && current.epoch == epoch
                        && !current.has_list()
                }) {
                    if let Ok(mut votes) = self.catalogue_votes.lock() {
                        votes.insert(key, (setup, epoch, seen));
                    }
                    resident.vault_changed();
                }
            }
            Message::Change { request, id, given, by } => {
                let (status, message) = match self.change_held(resident, id, given, by).await {
                    Ok(()) => (200, String::new()),
                    Err(error) => (error.status, error.to_string()),
                };
                let _ = self.send(host, &json!({"kind":"answer","revision":request,"status":status,"message":message})).await;
            }
            Message::Token { request, app, name, token } => {
                let (status, message) = resident.keep_token(app, name, token).await;
                let _ = self.send(host, &json!({"kind":"answer","revision":request,"status":status,"message":message})).await;
            }
            Message::Answer {
                revision,
                status,
                message,
            } => {
                if let Ok(mut replies) = self.replies.lock() {
                    if replies.get(&revision).is_some_and(|(from, _)| *from == key) {
                        if let Some((_, reply)) = replies.remove(&revision) {
                            let _ = reply.send((status, message));
                        }
                    }
                }
            }
            Message::ProposeMany { setup, revision, proposals } => {
                let _serial = self.serial.lock().await;
                let result = async {
                    let current = self.current().filter(|current| current.main_here && current.id == setup).ok_or_else(offline)?;
                    self.prepare_catalogue(resident, &current).await?;
                    if self.host(&key).is_none() {
                        return Err(offline());
                    }
                    self.decide_many(resident, &encode(&key), &setup, proposals, true).await
                }.await;
                let (status, message) = match result {
                    Ok(refused) => (200, json!(refused).to_string()),
                    Err(error) => (error.status, error.to_string()),
                };
                let _ = self.send(host, &json!({"kind":"answer","revision":revision,"status":status,"message":message})).await;
            }
            Message::WantMany { setup, items } => self.give_many(resident, host, &setup, items).await,
            Message::CopyMany { setup, copies, last } => {
                let _serial = self.serial.lock().await;
                if self.host(&key).is_some() {
                    self.take_many(resident, &setup, copies, last).await;
                }
            }
            Message::Propose { proposal } => {
                let _serial = self.serial.lock().await;
                if self.host(&key).is_none() {
                    return;
                }
                let revision = proposal.revision.clone();
                let result = async {
                    let setup = self.current()
                        .filter(|setup| setup.main_here && setup.id == proposal.setup)
                        .ok_or_else(offline)?;
                    self.prepare_catalogue(resident, &setup).await?;
                    if self.host(&key).is_none() {
                        return Err(offline());
                    }
                    self.decide(resident, &encode(&key), proposal).await
                }.await;
                let (status, message) = match result {
                    Ok(()) => (200, String::new()),
                    Err(error) => (error.status, error.to_string()),
                };
                let _ = self.send(host, &json!({"kind":"answer","revision":revision,"status":status,"message":message})).await;
            }
            Message::Want {
                setup,
                id,
                revision,
            } => {
                let _serial = self.serial.lock().await;
                if self.host(&key).is_none() {
                    return;
                }
                let Some(current) = self.current()
                    .filter(|current| current.id == setup)
                else {
                    return;
                };
                let Ok(catalogue) = current.catalogue() else {
                    return;
                };
                let Some(item) = catalogue
                    .item(&id)
                    .filter(|item| {
                        item.revision.as_deref() == Some(&revision)
                            && item.only_on_computer.is_none()
                    })
                    .cloned()
                else {
                    return;
                };
                let (id_, revision_, fleet_setup_) =
                    (id.clone(), item.revision.clone(), item.fleet_setup.clone());
                let values = blocking(resident, move |vault| {
                    let id = id_;
                    if vault.item(&id)?.is_some_and(|kept| {
                        kept.revision == revision_
                            && kept.fleet_setup == fleet_setup_
                            && kept.only_on_computer.is_none()
                    }) {
                        vault.values(&id).map(Some)
                    } else {
                        Ok(None)
                    }
                })
                .await;
                if let Ok(Some(values)) = values {
                    // Only an authenticated setup member can request a copy,
                    // and only one the current signed catalogue shares.
                    let value = json!({"kind":"copy","setup":setup,"item":item,"values":values.iter().map(|(key, secret)| (key, secret.expose())).collect::<BTreeMap<_,_>>()});
                    let _ = self.send(host, &value).await;
                }
            }
            Message::Copy {
                setup,
                item,
                values,
            } => {
                let _serial = self.serial.lock().await;
                if self.host(&key).is_none() {
                    return;
                }
                let Some(current) = self.current()
                    .filter(|current| current.id == setup)
                else {
                    return;
                };
                let Ok(catalogue) = current.catalogue() else {
                    return;
                };
                let Some(accepted) = catalogue.item(&item.id).filter(|accepted| {
                    accepted.revision == item.revision && accepted.only_on_computer.is_none()
                }) else {
                    return;
                };
                if item.only_on_computer.is_some() {
                    return;
                }
                if let Some(values) = values {
                    let Ok(here) = self.here() else {
                        return;
                    };
                    let grants = catalogue
                        .grants
                        .iter()
                        .filter(|grant| grant.item == accepted.id)
                        .cloned()
                        .collect();
                    let accepted = accepted.clone();
                    if blocking(resident, move |vault| {
                        vault.install_fleet_copy(accepted, values, Some(grants), None, false, &here)
                    })
                    .await
                    .is_ok()
                    {
                        resident.vault_changed();
                    }
                }
            }
        }
    }

    async fn reconcile(&self, resident: &Arc<Resident>) -> Result<bool> {
        let _serial = self.serial.lock().await;
        self.reconcile_locked(resident).await
    }

    async fn reconcile_locked(&self, resident: &Arc<Resident>) -> Result<bool> {
        let setup = self.current();
        // (Until then the lists they were in stay, and nothing here is taken for another setup's.)
        let brought = match &setup {
            Some(setup) => self.bring_led(resident, setup).await?,
            None => true,
        };
        if brought {
            self.forget_left(setup.as_ref().map(|setup| setup.id.clone())).await?;
        }
        let Some(setup) = setup else {
            return Ok(false);
        };
        // (Its members follow none of what it signs before that, so not only once the Vault is open.)
        if self.sign_above(&setup).await? {
            return Ok(true);
        }
        if blocking(resident, |vault| Ok(vault.locked())).await? {
            return Ok(false);
        }
        if !brought {
            return Ok(true);
        }
        self.keep_left(resident, &setup.id).await?;
        if !self.managed() {
            return Ok(false);
        }
        let here = self.here()?;
        if self.capable_setup(&setup).is_err() && !setup.has_list() {
            return Ok(false);
        }
        if !setup.has_list() && !setup.main_here {
            if let Ok(host) = self.main(&setup)
                && !self.peers.view().away(&host.key)
            {
                let setup_id = setup.id.clone();
                let seen = blocking(resident, move |vault| vault.had_fleet_catalogue(&setup_id))
                    .await
                    .unwrap_or(true);
                let _ = self.send(host, &json!({"kind":"cataloguePresence","setup":setup.id,"epoch":setup.epoch,"seen":seen})).await;
            }
        }
        if !setup.has_list() && setup.main_here {
            let peers = self.peers.view();
            let missing: Vec<_> = {
                let votes = self.catalogue_votes.lock().map_err(|_| offline())?;
                peers
                    .roster
                    .members
                    .iter()
                    // An absent member still owes its vote. Ask when it returns.
                    .filter(|peer| peers.relay_connected && !peers.away(&peer.key))
                    .filter(|peer| {
                        !votes
                            .get(&peer.key)
                            .is_some_and(|(id, epoch, _)| id == &setup.id && *epoch == setup.epoch)
                    })
                    .filter_map(|peer| self.host(&peer.key))
                    .collect()
            };
            for host in missing {
                let _ = self
                    .send(
                        host,
                        &json!({"kind":"checkCatalogue","setup":setup.id,"epoch":setup.epoch}),
                    )
                    .await;
            }
        }
        if let Err(error) = self.catalogue_available(resident, &setup).await {
            return Ok(error.status == 503);
        }
        // (What the main won't have now is kept for later, and holds up nothing else.)
        let later = |done: Result<bool>| done.unwrap_or_else(|error| {
            if error.status != 503 {
                eprintln!("Vault: a kept change waits: {error}");
            }
            true
        });
        let unheard = self.unheard(&setup).await?;
        let mut again = later(self.keep_list(resident, &setup).await);
        // (Each may have changed the list.)
        let setup = self.current().ok_or_else(offline)?;
        if setup.has_list() && !setup.is_here() {
            return Ok(true);
        }
        again |= later(self.recover_batches(resident, &setup).await);
        let setup = self.current().ok_or_else(offline)?;
        if setup.has_list() && !setup.is_here() {
            return Ok(true);
        }
        let catalogue = setup.catalogue()?;
        // (What's refused for now is kept and asked again later, and holds up no other.)
        let mut may_ask = self.may_ask(&setup, batches::Kept::Change);
        let mut vain = false;
        let names = Names::of(&catalogue);
        let pause_intents = blocking(resident, |vault| vault.pending_pauses()).await?;
        for mut pending in pause_intents {
            if pending.change.setup != setup.id {
                blocking(resident, move |vault| vault.drop_pending_pause(&pending.change.revision)).await?;
            } else if let PauseTarget::Item(id) = &pending.change.target
                && self.returns_first(&setup, &catalogue, id).await?
            {
                again = true;
            } else if pending.change.accepted(&catalogue) {
                blocking(resident, move |vault| vault.settle_pending_pause(&pending)).await?;
                resident.vault_changed();
            } else if (pending.change.fits(&catalogue) || pending.change.stricter_on(&catalogue, &unheard)) && pending.change.target.valid(&catalogue) {
                if !may_ask {
                    again = true;
                    continue;
                }
                let asked = self.submit_pause(resident, &setup, &pending, true).await;
                if !waits_on(&asked) {
                    return Ok(true);
                }
                (again, vain, may_ask) = (true, true, !unanswered(&asked));
            } else {
                blocking(resident, move |vault| vault.drop_pending_pause(&pending.change.revision)).await?;
            }
        }
        let grant_intents = blocking(resident, |vault| vault.pending_grants()).await?;
        for mut pending in grant_intents {
            if pending.change.setup != setup.id {
                blocking(resident, move |vault| {
                    vault.drop_pending_grant(&pending.change.revision)
                })
                .await?;
            } else if self.returns_first(&setup, &catalogue, &pending.change.item).await? {
                again = true;
            } else if pending.change.accepted(&catalogue) {
                blocking(resident, move |vault| vault.settle_pending_grant(&pending)).await?;
                resident.vault_changed();
            // An unbound beta intent can remove or narrow a matching grant only.
            } else if pending.change.may_retry(&catalogue)
                && (pending.change.fits(&catalogue) || pending.change.stricter_on(&catalogue))
                && catalogue.item(&pending.change.item).is_some()
            {
                if !may_ask {
                    again = true;
                    continue;
                }
                let asked = self.submit_grant(resident, &setup, &pending, true).await;
                if !waits_on(&asked) {
                    return Ok(true);
                }
                (again, vain, may_ask) = (true, true, !unanswered(&asked));
            } else {
                blocking(resident, move |vault| {
                    vault.drop_pending_grant(&pending.change.revision)
                })
                .await?;
            }
        }
        let pending = blocking(resident, |vault| vault.fleet_pending()).await?;
        // First recover every durable intent whose decision was published.
        for mut proposal in pending {
            if proposal.setup != setup.id {
                blocking(resident, move |vault| vault.quarantine_fleet_pending(&proposal)).await?;
                continue;
            }
            if self.returns_first(&setup, &catalogue, &proposal.id).await? {
                again = true;
                continue;
            }
            if proposal.accepted(&catalogue) {
                let (catalogue, here) = (catalogue.clone(), here.clone());
                blocking(resident, move |vault| {
                    vault.settle_fleet_pending(&proposal, &catalogue, &here)
                })
                .await?;
                resident.vault_changed();
                continue;
            }
            if setup.has_list() && proposal.sender == here && proposal.conflicts_with_grant(&catalogue) {
                let here = here.clone();
                blocking(resident, move |vault| vault.keep_conflicting_key(&proposal, &here)).await?;
                resident.vault_changed();
                continue;
            }
            // (What it changes may be what the main lacks. The change isn't let go of for that: it goes
            // on from the older one the list has.)
            if let (false, Some(before), Some(listed)) = (proposal.fits(&catalogue), &proposal.before, catalogue.item(&proposal.id))
                && let Some((at, time)) = self.unheard_as(&setup, &proposal.id, before).await?
                && self.older_than(&proposal.id, at, proposal.item.as_ref().map_or(time, |item| item.changed)).await?
            {
                proposal.before = listed.revision.clone();
            }
            if proposal.fits(&catalogue) {
                if !may_ask {
                    again = true;
                    continue;
                }
                // (Its name was free as it was typed. Taken since, it comes in under another one.)
                if let Some(item) = proposal.item.as_ref().filter(|item| proposal.migrated_name.is_none() && names.taken(&item.name, &item.id)) {
                    proposal.migrated_name = Some(item.name.clone());
                }
                // (Whose it is, is as the list says: another computer may have brought it back.)
                if let (Some(item), Some(listed)) = (&mut proposal.item, catalogue.item(&proposal.id)) {
                    item.origin.clone_from(&listed.origin);
                }
                let for_good = |status: u16| refused_for_good(status) && setup.list.is_some();
                if setup.main_here {
                    let sender = proposal.sender.clone();
                    let id = proposal.id.clone();
                    let asked = self.decide(resident, &sender, proposal).await;
                    match &asked {
                        Err(error) if for_good(error.status) => {
                            // (Kept again, for what it alone may have: `refused`.)
                            let kept = blocking(resident, move |vault| Ok(vault.fleet_pending()?.into_iter().find(|kept| kept.id == id))).await?;
                            if let Some(kept) = kept {
                                self.refused(resident, kept, error.status).await?;
                            }
                        }
                        Err(_) => {
                            (again, vain, may_ask) = (true, true, !unanswered(&asked));
                            continue;
                        }
                        Ok(()) => {}
                    }
                } else {
                    // The reply is serviced by a separate event task. Do not
                    // await it while handling relay events.
                    if proposal.sender != here {
                        continue;
                    }
                    let asked = self.ask(&setup, &proposal).await;
                    match &asked {
                        Err(error) if for_good(error.status) => self.refused(resident, proposal, error.status).await?,
                        Err(_) => {
                            (again, vain, may_ask) = (true, true, !unanswered(&asked));
                            continue;
                        }
                        Ok(()) => {}
                    }
                }
                return Ok(true);
            } else {
                // (An item nobody can say anything of any more is kept with what was typed for it.)
                // (Not a key whose save was cut short: the person was told so.)
                let kept = setup.list.is_some() && proposal.item.is_some() && !proposal.inline_key && catalogue.item(&proposal.id).is_none() && !self.removed(&proposal.id)?;
                let here = here.clone();
                blocking(resident, move |vault| {
                    if kept {
                        vault.keep_unlisted(&proposal, &here)?;
                    }
                    vault.drop_fleet_pending(&proposal.id)
                }).await?;
            }
        }
        if vain {
            self.asked(&setup, batches::Kept::Change, false);
        }
        let mut current = blocking(resident, |vault| vault.fleet_items()).await?;
        // (One of this computer's own that's on its way by itself isn't sent once more.)
        let waiting: BTreeSet<_> = blocking(resident, |vault| vault.fleet_pending()).await?.into_iter().filter_map(|proposal| proposal.migrated_from).collect();
        current.retain(|item| !(waiting.contains(&item.id) && needs_import(item, &setup.id)));
        if setup.list.is_some() && current.iter().any(|item| needs_import(item, &setup.id)) {
            // (Those on their way already aren't sent once more.)
            let waiting = blocking(resident, |vault| vault.in_batches()).await?;
            current.retain(|item| !waiting.contains(&item.id));
        }
        for item in current
            .iter()
            .filter(|item| item.fleet_setup.as_deref() != Some(&setup.id) && !item.can_adopt())
        {
            let id = item.id.clone();
            blocking(resident, move |vault| vault.remove(&id).map(|_| ())).await?;
            resident.vault_changed();
        }
        // Register any old, still local item before considering managed
        // deletions. This is the one-time import of separate older vaults.
        if current.iter().any(|item| needs_import(item, &setup.id)) {
            if self.may_ask(&setup, batches::Kept::Batch) {
                let brought = self.import_own(resident, &setup, &catalogue, &current).await;
                self.asked(&setup, batches::Kept::Batch, brought.is_ok());
                match brought {
                    Ok(true) => return Ok(true),
                    brought => again |= later(brought),
                }
            } else {
                again = true;
            }
        }
        if !setup.has_list() {
            return Ok(again);
        }
        // Remove every withdrawn or stale managed copy before using a newer
        // signed catalogue. The local vault transaction retires values and grants together.
        // That takes the person's removal of the item (or its move to one computer): one that isn't
        // in the list, or that changed, is hidden and kept.
        // (One changed here that the main hasn't heard of yet keeps its password.)
        let unheard = self.unheard(&setup).await?;
        let listed = catalogue.by_id();
        for item in current
            .iter()
            .filter(|item| item.fleet_setup.as_deref() == Some(&setup.id))
        {
            let goes = match listed.get(item.id.as_str()) {
                Some(accepted) => accepted.only_on_computer.as_deref().is_some_and(|owner| owner != here),
                None => self.removed(&item.id)?,
            } && !unheard.contains(&item.id);
            if goes {
                let id = item.id.clone();
                blocking(resident, move |vault| vault.remove(&id).map(|_| ())).await?;
                resident.vault_changed();
            }
        }
        let catalogue_ = catalogue.clone();
        // (An item that's in the list again as it was may have another name there.)
        let named: BTreeMap<String, String> = current.iter()
            .filter(|item| item.fleet_setup.as_deref() == Some(&setup.id))
            .filter_map(|item| listed.get(item.id.as_str()).filter(|listed| listed.revision == item.revision && listed.name != item.name))
            .map(|listed| (listed.id.clone(), listed.name.clone())).collect();
        blocking(resident, move |vault| {
            let catalogue = catalogue_;
            vault.rename_fleet(named)?;
            vault.reconcile_fleet_grants(&catalogue)?;
            vault.reconcile_fleet_pauses(&catalogue)
        }).await?;
        let local = blocking(resident, |vault| vault.items()).await?;
        let local: HashMap<&str, &Option<String>> = local.iter().map(|kept| (kept.id.as_str(), &kept.revision)).collect();
        let missing: Vec<_> = catalogue
            .items
            .iter()
            .filter(|item| {
                item.only_on_computer.is_none()
                    && local.get(item.id.as_str()) != Some(&&item.revision)
                    && !unheard.contains(&item.id)
            })
            .collect();
        let wanted: Vec<_> = missing.iter().filter_map(|item| Some((item.id.clone(), item.revision.clone()?))).collect();
        if setup.list.is_some() && missing.len() > 1 {
            return Ok(self.want_many(&setup, wanted).await || again);
        }
        let hosts = self.copy_hosts(&setup).len();
        if wanted.is_empty() || hosts == 0 {
            return Ok(again);
        }
        if setup.list.is_some() && !self.may_want(&wanted, hosts) {
            return Ok(true);
        }
        self.wanted_in_vain();
        let mut requested = false;
        for item in &missing {
            let Some(revision) = item.revision.as_ref() else {
                continue;
            };
            let hosts = self.copy_hosts(&setup);
            for host in hosts.into_iter().take(3) {
                requested = true;
                let _ = self
                    .send(
                        host,
                        &json!({"kind":"want","setup":setup.id,"id":item.id,"revision":revision}),
                    )
                    .await;
            }
        }
        Ok(requested || again)
    }

    /// Has the main take one of this computer's items from before it had the setup's list, or many.
    async fn import_own(&self, resident: &Arc<Resident>, setup: &Current, catalogue: &Catalogue, current: &[Item]) -> Result<bool> {
        if self.check_copy_features().is_err() {
            return Ok(false);
        }
        if self.bring_over(resident, setup, current).await? {
            return Ok(true);
        }
        let here = self.here()?;
        if let Some(legacy) = current.iter().find(|item| needs_import(item, &setup.id)) {
            let (setup_id, here_, legacy) = (setup.id.clone(), here.clone(), legacy.clone());
            // (Under another ID where the setup has that one, or had: it's this computer's own item.)
            let known = catalogue.item(&legacy.id).is_some() || setup.list.is_some() && self.removed(&legacy.id)?;
            let at = self.standing(setup)?;
            let proposal = blocking(resident, move |vault| {
                Ok(Proposal { at, ..vault.prepare_fleet_migration(&setup_id, &here_, known, &legacy)? })
            })
            .await?;
            if setup.main_here {
                self.decide(resident, &here, proposal).await?;
            } else {
                let (proposal, ()) =
                    lend(resident, proposal, |vault, proposal| vault.keep_fleet_pending(proposal)).await?;
                if let Err(error) = self.ask(setup, &proposal).await {
                    if error.status != 503 {
                        blocking(resident, move |vault| vault.drop_fleet_pending(&proposal.id)).await?;
                    }
                    return Err(error);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Who may have a copy to give, the main first.
    fn copy_hosts(&self, setup: &Current) -> Vec<Host> {
        let view = self.peers.view();
        // Prefer the current main. If it took over before receiving a
        // copy, another trusted computer with the same signed revision can supply it.
        let mut hosts: Vec<_> = view
            .roster
            .members
            .iter()
            .filter(|peer| {
                view.advertises(&peer.key, FEATURE)
                    && view.relay_connected
                    && !view.standing(peer.key, self.peers.now()).away()
            })
            .filter_map(|peer| peer.host())
            .collect();
        hosts.sort_by_key(|host| encode(&host.key) != setup.primary);
        hosts
    }

    fn peer_tip(
        &self,
    ) -> (
        bool,
        Vec<(ComputerKey, Option<kuvo_wire::keys::Address>, bool, bool, bool)>,
    ) {
        let view = self.peers.view();
        let mut members: Vec<_> = view
            .roster
            .members
            .iter()
            .map(|peer| {
                (
                    peer.key,
                    peer.address,
                    view.advertises(&peer.key, FEATURE),
                    COPY_FEATURES.iter().any(|feature| view.lacks(&peer.key, feature)),
                    !view.away(&peer.key) && !view.standing(peer.key, self.peers.now()).away(),
                )
            })
            .collect();
        members.sort_by_key(|entry| entry.0);
        (view.relay_connected, members)
    }

    async fn run(
        self: Arc<Self>,
        resident: std::sync::Weak<Resident>,
        mut events: tokio::sync::broadcast::Receiver<Arc<RelayEvent>>,
    ) {
        let mut changes = self.changes();
        let mut local_changes = match resident.upgrade() {
            Some(resident) => resident.changes(),
            None => return,
        };
        let mut peers = self.peers.clone();
        let mut peer_tip = self.peer_tip();
        let mut assemblies = Assemblies::default();
        let workers = Arc::new(tokio::sync::Semaphore::new(16));
        let mut retry = true;
        // How often in a row there was more to do and nothing new.
        let mut rounds = 0u32;
        let mut sync: Option<tokio::task::JoinHandle<Result<bool>>> = None;
        loop {
            if sync.is_none() && retry {
                let Some(resident) = resident.upgrade() else {
                    break;
                };
                let service = self.clone();
                sync = Some(tokio::spawn(
                    async move { service.reconcile(&resident).await },
                ));
                retry = false;
            }
            tokio::select! {
                outcome = async { match sync.as_mut() { Some(task) => task.await, None => std::future::pending().await } } => {
                    sync = None;
                    retry |= !matches!(outcome, Ok(Ok(false)));
                    // Retry only incomplete reconciliation, not idle vaults.
                    if retry {
                        // Delay work without blocking the relay receiver.
                        let service = self.clone();
                        let weak = resident.clone();
                        let wait = RETRY * (1 << rounds.saturating_sub(12).min(4));
                        rounds = rounds.saturating_add(1);
                        sync = Some(tokio::spawn(async move {
                            tokio::time::sleep(wait).await;
                            match weak.upgrade() { Some(resident) => service.reconcile(&resident).await, None => Ok(false) }
                        }));
                        retry = false;
                    }
                }
                changed = changes.changed() => { if !changed { break; } (retry, rounds) = (true, 0); }
                changed = local_changes.changed() => { if changed.is_err() { break; } (retry, rounds) = (true, 0); }
                changed = peers.changed() => { if changed.is_err() { break; } let next = self.peer_tip(); if next != peer_tip { peer_tip = next; self.ask_anew(); (retry, rounds) = (true, 0); } }
                event = events.recv() => match event {
                    Ok(event) => {
                        match event.as_ref() {
                            RelayEvent::Disconnected(_) => self.end_activity_reads(None, false),
                            RelayEvent::Gone { address, .. } | RelayEvent::Unreachable { address, .. } => {
                                if let Some(peer) = self.peers.view().roster.at_address(*address) {
                                    self.end_activity_reads(Some(peer.key), matches!(event.as_ref(), RelayEvent::Gone { replaced: true, .. }));
                                }
                            }
                            _ => {}
                        }
                        if let RelayEvent::Mail { key, envelope, .. } = event.as_ref()
                            && let Some(value) = envelope.0.get(FIELD)
                            && self.peers.view().roster.member(key).is_some()
                            && let Ok(part) = serde_json::from_value::<Part>(value.clone())
                            && let Some(message) = assemblies.receive(*key, part)
                        {
                            let Some(resident) = resident.upgrade() else { break };
                            let service = self.clone();
                            let key = *key;
                            if matches!(message, Message::Answer { .. } | Message::ActivityReply { .. }) {
                                service.receive(&resident, key, message).await;
                            } else if let Ok(permit) = workers.clone().try_acquire_owned() {
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    if service.announced(&key).await {
                                        service.receive(&resident, key, message).await;
                                    }
                                });
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // The skipped events may include the reply itself.
                        self.end_activity_reads(None, true);
                        retry = true;
                    }
                    Err(_) => break,
                },
            }
        }
        self.end_activity_reads(None, false);
        if let Some(task) = sync {
            task.abort();
        }
    }
}

async fn send(sender: &Sender, peers: &Reader, host: Host, value: &Value) -> Result<()> {
    let bytes = Zeroizing::new(serde_json::to_vec(value).map_err(|_| invalid())?);
    if bytes.len() > MAX_BYTES {
        return Err(Error::refused(
            400,
            "A vault item is too large to copy to your computers.",
        ));
    }
    let id = token()?;
    let of = bytes.len().div_ceil(PART_BYTES);
    for (index, chunk) in bytes.chunks(PART_BYTES).enumerate() {
        let host = host_of(peers, &host.key).ok_or_else(offline)?;
        let part = Part {
            id: id.clone(),
            index,
            of,
            data: URL_SAFE_NO_PAD.encode(chunk),
        };
        let envelope = Envelope(Map::from_iter([(
            FIELD.into(),
            serde_json::to_value(part).map_err(|_| invalid())?,
        )]));
        sender.mail(host, envelope).await.map_err(|_| offline())?;
    }
    Ok(())
}

fn host_of(peers: &Reader, key: &ComputerKey) -> Option<Host> {
    let view = peers.view();
    view.roster
        .member(key)
        .filter(|_| view.advertises(key, FEATURE))
        .and_then(|peer| peer.host())
}

/// Name the computers that cannot follow a shared Vault change yet.
fn needs_update(names: &[&str]) -> String {
    let mut each: Vec<&str> = Vec::new();
    for name in names.iter().copied().filter(|name| !name.trim().is_empty()) {
        if !each.contains(&name) {
            each.push(name);
        }
    }
    match each.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!(
            "{} and {last} need a newer version of Kuvo to change the shared Vault. Try again after Kuvo updates automatically.",
            rest.join(", ")
        ),
        _ => kuvo_peers::needs_newer_kuvo(
            each.first().unwrap_or(&"Another computer"),
            "change the shared Vault",
        ),
    }
}

/// Stay off the async executor while Keychain or disk writes run: on the vault's own thread
/// (`Resident::block`). What the work reads is moved there or shared, never another plaintext
/// clone; see `lend`.
async fn blocking<T: Send + 'static>(
    resident: &Resident,
    work: impl FnOnce(&mut super::Vault) -> Result<T> + Send + 'static,
) -> Result<T> {
    resident.block(move |local| work(&mut local.vault)).await
}

/// The same, lending the work a value it hands back: a proposal and its secrets are never copied.
async fn lend<S: Send + 'static, T: Send + 'static>(
    resident: &Resident,
    lent: S,
    work: impl FnOnce(&mut super::Vault, &S) -> Result<T> + Send + 'static,
) -> Result<(S, T)> {
    resident
        .block(move |local| {
            let done = work(&mut local.vault, &lent)?;
            Ok((lent, done))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_grant_reply_never_allows_the_replacement() {
        let mut list: Catalogue = serde_json::from_value(json!({"items":[{
            "id":"v_key","name":"Service","kind":"key","sites":[],"fields":["value"],
            "created":2,"changed":2,"revision":"a".repeat(22)
        }]})).unwrap();
        let mail = json!({"setup":"set_1","sender":"lab","revision":"r","item":"v_key",
            "itemRevision":"a".repeat(22),"who":{"bots":true},"how":"own","at":3});
        let change: GrantChange = serde_json::from_value(mail.clone()).unwrap();
        let mut old = mail.clone();
        old.as_object_mut().unwrap().remove("itemRevision");
        let old: GrantChange = serde_json::from_value(old).unwrap();
        assert!(old.fits(&list));
        let bytes = |grant: &GrantChange| serde_json::to_vec(&json!({"kind":"grant","change":grant})).unwrap().len();
        assert_eq!(bytes(&change) - bytes(&old), 40);
        for n in 0..5000 {
            let mut item = list.items[0].clone();
            item.id = format!("v_{n:010}");
            list.items.push(item);
        }
        assert_eq!(bytes(&change) - bytes(&old), 40);
        assert!(change.fits(&list));
        list.grants.push(Grant { item: change.item.clone(), who: change.who.clone(),
            how: How::Own, at: 3, computer: None });
        assert!(change.accepted(&list));
        list.items[0].revision = Some("b".repeat(22));
        list.grants.clear();
        assert!(!change.fits(&list));
        list.items[0].changed = 4;
        let old = GrantChange { at: 10_000, ..old };
        assert!(!old.fits(&list));
        let mut retry: GrantChange = serde_json::from_value(mail).unwrap();
        retry.how = Some(How::Ask);
        list.grants.push(Grant { item: change.item.clone(), who: change.who.clone(),
            how: How::Own, at: 3, computer: None });
        assert!(!change.accepted(&list));
        assert!(!retry.stricter_on(&list));
        let revoke = GrantChange { how: None, before: Some(How::Own), before_at: Some(3), ..change };
        assert!(revoke.fits(&list));
        list.grants[0].at = 5;
        assert!(!revoke.fits(&list));
    }

    #[test]
    fn narrower_permissions_survive_an_edit_but_never_move_to_a_new_grant() {
        let mut list: Catalogue = serde_json::from_value(json!({"items":[{
            "id":"v_key","name":"Service","kind":"key","sites":[],"fields":["value"],
            "created":2,"changed":6,"revision":"different"
        }],"grants":[{"item":"v_key","who":{"bots":true},"how":"own","at":3}]})).unwrap();
        for revision in [None, Some("earlier")] {
            let change = |who: Value| {
                let mut raw = json!({"setup":"set_1","sender":"lab","revision":"r","item":"v_key",
                    "itemRevision":revision,"who":who,"how":"ask","at":5});
                if who["bots"] == true {
                    raw["before"] = "own".into();
                    raw["beforeAt"] = 3.into();
                } else {
                    raw["replaceScope"] = true.into();
                    raw["botsBefore"] = 3.into();
                }
                serde_json::from_value::<GrantChange>(raw).unwrap()
            };
            let ask = change(json!({"bots":true}));
            let one = change(json!({"bot":"bot_mail"}));
            assert!(ask.may_retry(&list) && ask.fits(&list));
            assert!(one.may_retry(&list) && one.fits(&list));
            assert!(!change(json!({"project":"/work"})).fits(&list));
            list.grants[0].how = How::Ask;
            list.grants[0].at = 5;
            assert!(ask.accepted(&list));
            list.grants[0].at = 3;
            assert!(!GrantChange { how: Some(How::Own), ..one }.fits(&list));
            list.grants[0].how = How::Own;
            list.grants[0].at = 7;
            assert!(!ask.fits(&list) && !change(json!({"bot":"bot_mail"})).fits(&list));
            list.grants[0].at = 3;
        }
        list.grants.clear();
        let mut old: GrantChange = serde_json::from_value(json!({"setup":"set_1","sender":"lab",
            "revision":"r","item":"v_key","who":{"bots":true},"how":"own","at":8})).unwrap();
        assert!(!old.may_retry(&list) && !old.fits(&list));
        old.how = None;
        assert!(old.may_retry(&list));
    }

    #[test]
    fn what_waited_and_is_stricter_goes_on_from_an_older_list_and_never_over_a_later_choice() {
        let revoked = || -> GrantChange {
            serde_json::from_value(json!({"setup": "set_1", "sender": "lab", "revision": "r", "item": "v_a", "who": {"bots": true}, "before": "own", "beforeAt": 5, "how": null, "at": 10})).unwrap()
        };
        let given = |at: u64| Catalogue { grants: vec![Grant { item: "v_a".into(), who: Who::Bots { bots: true }, how: How::Own, at, computer: None }], ..Default::default() };
        let mut change = revoked();
        assert!(!change.fits(&given(3)) && change.stricter_on(&given(3)) && change.fits(&given(3)));
        assert!(!revoked().stricter_on(&given(11)), "given again since");
        assert!(!GrantChange { how: Some(How::Own), ..revoked() }.stricter_on(&given(3)), "never wider");

        let pause = |paused: bool| -> PauseChange {
            serde_json::from_value(json!({"setup": "set_1", "sender": "lab", "revision": "r", "target": PauseTarget::Item("v_a".into()), "paused": paused, "before": "p2"})).unwrap()
        };
        let at = |version: Option<&str>| Catalogue { pause_versions: version.into_iter().map(|version| ("item:v_a".to_owned(), version.to_owned())).collect(), ..Default::default() };
        let (none, unheard) = (BTreeSet::new(), BTreeSet::from(["v_a".to_owned()]));
        for (list, unheard, counts) in [(at(None), &none, true), (at(Some("p1")), &unheard, true), (at(Some("p3")), &none, false)] {
            let mut change = pause(true);
            assert!(!change.fits(&list) && change.stricter_on(&list, unheard) == counts && change.fits(&list) == counts);
            assert!(!pause(false).stricter_on(&list, unheard));
        }
    }

    #[test]
    fn a_computer_listed_twice_during_restore_is_named_once() {
        assert_eq!(needs_update(&["Lab", "Lab"]), needs_update(&["Lab"]));
        for name in ["Lab", "Desk", "devbox"] {
            assert!(needs_update(&["Lab", "Desk", "devbox"]).contains(name));
        }
    }
}
