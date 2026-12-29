use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use kuvo_store::files;
use zeroize::Zeroizing;

use super::{
    Encrypted, Error, File, Generation, Item, Result, Secret, Signed, TAMPERED, Values, check_id,
    activity::{Action, Activity, Entry}, crypto::{self, Key}, items, signed::Writer,
};

#[path = "store_copies.rs"]
mod copies;
use copies::Fence;
#[path = "store_rows.rs"]
mod rows;
pub(in crate::vault) use rows::Unavailable;

pub struct Vault {
    home: PathBuf,
    signed: Signed,
    backend: Backend,
    fence: Option<Fence>,
    /// Whether what a stopped write left was cleared, once in a run.
    swept: bool,
    /// A change that couldn't be finished, until whoever reads the vault may try it again.
    unfinished: Option<Unfinished>,
    /// Counts up as the items or permissions in `vault.db` change, for whoever shows them.
    pub(super) changes: tokio::sync::watch::Sender<u64>,
}

/// How long the first look after a change couldn't be finished waits to try again, and the longest.
const TRY_AGAIN: Duration = Duration::from_secs(2);
const SELDOM: Duration = Duration::from_secs(60);

struct Unfinished {
    since: Instant,
    wait: Duration,
    /// What it's refused with.
    status: u16,
    why: std::borrow::Cow<'static, str>,
}

enum Backend {
    Encrypted(Encrypted),
    Keychain(super::helper::Keychain),
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Who {
    Bot { bot: String },
    Project { project: String },
    Bots { bots: bool },
    Everyone { everyone: bool },
}

impl Who {
    pub(super) fn broad(&self) -> bool { matches!(self, Self::Bots {..} | Self::Everyone {..}) }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum How {
    Own,
    Ask,
}

/// One permission chosen as an item is added: who may use it, and whether it asks first (on its
/// own unless said). Written as the `who` it names, with `how` beside it where it asks:
/// `{"bot":"bot_…"}`, `{"project":"/…","how":"ask"}`.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Choice {
    #[serde(flatten)]
    pub who: Who,
    #[serde(default = "How::own", skip_serializing_if = "How::is_own")]
    pub how: How,
}

impl Choice {
    /// A bot by its id, a project by its absolute folder, or all bots or everyone.
    fn well_formed(&self) -> bool {
        match &self.who {
            Who::Bot { bot } => bot.strip_prefix("bot_").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric())),
            Who::Project { project } => kuvo_os::platform::absolute_anywhere(project),
            Who::Bots { bots } => *bots,
            Who::Everyone { everyone } => *everyone,
        }
    }
}

impl How {
    fn own() -> Self {
        Self::Own
    }

    fn is_own(&self) -> bool {
        *self == Self::Own
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Grant {
    pub item: String,
    pub who: Who,
    pub how: How,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
}

impl Grant {
    /// What a newly added item allows: My Bots, on their own. (An integration's own token is
    /// never an agent's.)
    pub(super) fn default_for(item: &Item, now: u64) -> Option<Self> {
        item.for_agents().then(|| Self::own(item, Who::Bots { bots: true }, now))
    }

    /// The grants chosen as an item was added (each with its own Asks First), or its default
    /// where nothing was chosen. A project's names the computer it's on (`from`: in a setup, the
    /// one that added it). A choice that isn't well formed gives nothing: it can only narrow.
    pub(super) fn chosen_for(item: &Item, chosen: Option<&[Choice]>, now: u64, from: Option<&str>) -> Vec<Self> {
        match chosen {
            Some(chosen) if item.for_agents() => chosen
                .iter()
                .filter(|choice| choice.well_formed())
                .map(|choice| Self {
                    item: item.id.clone(),
                    computer: matches!(choice.who, Who::Project { .. }).then(|| from.map(str::to_owned)).flatten(),
                    who: choice.who.clone(),
                    how: choice.how,
                    at: now,
                })
                .collect(),
            Some(_) => Vec::new(),
            None => Self::default_for(item, now).into_iter().collect(),
        }
    }

    fn own(item: &Item, who: Who, now: u64) -> Self {
        Self { item: item.id.clone(), who, how: How::Own, at: now, computer: None }
    }
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
struct Pause {
    #[serde(skip_serializing_if = "Option::is_none")]
    all: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bots: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    items: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed: Option<BTreeMap<String, String>>,
}

/// One encrypted redo record covers the external value store and signed metadata.
/// It is published before either changes, and removed only after both are durable.
/// COMPAT(2027-03-11): Only for a vault that isn't in `vault.db` yet: one an earlier version left, and one that's
/// changed while an update is on trial. Goes with `items.json` and `grants.json` as files.
pub(super) const TRANSACTION: &str = "box/vault/transaction-v1";
const TRANSACTION_AAD: &str = "kuvo-vault-transaction-v1";

#[derive(Serialize, Deserialize, Default)]
struct Transaction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    items: Option<Plan<Vec<Item>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grants: Option<Plan<Vec<Grant>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause: Option<Plan<Pause>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    values: Option<ValueChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    activity: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Plan<T> {
    before: Generation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_hash: Option<String>,
    after: Generation,
    data: T,
}

impl Transaction {
    fn first_generations(&self) -> BTreeSet<File> {
        [(File::Items, self.items.as_ref().map(|plan| plan.before)),
         (File::Grants, self.grants.as_ref().map(|plan| plan.before)),
         (File::Paused, self.pause.as_ref().map(|plan| plan.before))]
            .into_iter().filter_map(|(file, before)| (before == Some(0)).then_some(file)).collect()
    }
}

#[derive(Serialize, Deserialize)]
enum ValueChange {
    Put {
        id: String,
        #[serde(serialize_with = "serialize_values")]
        values: Values,
    },
    Remove { id: String },
    /// Many at once. (A Kuvo that can't read this keeps the transaction as it is, and changes nothing.)
    PutMany(Vec<Put>),
}

/// The most values written to the disk together.
const PUT_AT_ONCE: usize = if cfg!(test) { 7 } else { 500 };

#[derive(Serialize, Deserialize)]
struct Put {
    id: String,
    #[serde(serialize_with = "serialize_values")]
    values: Values,
}

fn serialize_values<S: serde::Serializer>(values: &Values, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    values.iter().map(|(field, secret)| (field.as_str(), secret.expose()))
        .collect::<BTreeMap<_, _>>().serialize(serializer)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub made: bool,
    pub locked: bool,
    pub paused: bool,
    pub paused_bots: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_items: BTreeMap<String, String>,
    pub store: &'static str,
    /// Where the vault's key is (or a new vault's would be): `keychain` (a Mac
    /// with Kuvo Helper), `safe-store` or `file`.
    pub key_kept: &'static str,
    /// The account that alone can read the key file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_account: Option<String>,
    /// Why a locked vault couldn't be opened, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_why: Option<String>,
    pub kept_days: u32,
    pub agents: bool,
    pub ssh_agent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_agent_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tampered: bool,
    pub generations: BTreeMap<String, Generation>,
}

impl Vault {
    pub fn open(home: &Path, mac: bool, input: super::helper::Launch) -> Self {
        let backend = if mac {
            Backend::Keychain(super::helper::Keychain::new(home, input))
        } else {
            Backend::Encrypted(Encrypted::new(home))
        };
        Self {
            home: home.to_owned(),
            signed: Signed::new(home),
            backend,
            fence: None,
            swept: false,
            unfinished: None,
            changes: Default::default(),
        }
    }

    /// Explicit stand-in for integration tests with disposable homes.
    pub fn open_fixture(home: &Path) -> Self {
        Self { home: home.to_owned(), signed: Signed::new(home), backend: Backend::Encrypted(Encrypted::fixture(home)), fence: None, swept: false, unfinished: None, changes: Default::default() }
    }

    /// A vault whose key is kept the given way, for tests.
    #[cfg(test)]
    pub(super) fn open_with_key(home: &Path, key: impl FnOnce(&Path) -> super::system_key::Store) -> Self {
        let folder = home.join("box/vault");
        let store = key(&folder);
        Self { home: home.to_owned(), signed: Signed::new(home), backend: Backend::Encrypted(Encrypted::with_store(folder, store)), fence: None, swept: false, unfinished: None, changes: Default::default() }
    }

    /// The refusal for a locked vault, with its reason when known.
    pub fn locked_error(&self) -> Error {
        match &self.backend {
            Backend::Encrypted(store) => store.locked_error(),
            Backend::Keychain(_) => Error::refused(423, super::LOCKED),
        }
    }

    /// The plain reason a locked vault couldn't be opened.
    pub fn locked_why(&self) -> Option<&str> {
        match &self.backend {
            Backend::Encrypted(store) => store.locked_why(),
            Backend::Keychain(_) => None,
        }
    }

    pub(super) fn key_kept(&self) -> (&'static str, Option<String>) {
        match &self.backend {
            Backend::Keychain(_) => ("keychain", None),
            Backend::Encrypted(store) => match store.kept() {
                super::system_key::Kept::File => ("file", kuvo_os::platform::Account::current()
                    .ok().map(|account| account.name.to_string_lossy().into_owned())),
                kept => (kept.as_str(), None),
            },
        }
    }

    pub fn on_host(&self) -> bool {
        matches!(self.backend, Backend::Keychain(_))
    }

    pub fn made(&self) -> bool {
        match &self.backend {
            Backend::Encrypted(store) => store.made(),
            Backend::Keychain(_) => true,
        }
    }

    pub fn locked(&self) -> bool {
        matches!(&self.backend, Backend::Encrypted(store) if store.locked())
    }

    pub fn make(&mut self) -> Result<Secret> {
        let _writer = Writer::acquire(&self.home)?;
        match &mut self.backend {
            Backend::Encrypted(store) => store.make(),
            Backend::Keychain(_) => Err(Error::refused(
                409,
                "This Mac's vault is its Keychain: there's nothing to make.",
            )),
        }
    }

    pub fn unlock(&mut self, key: &str) -> bool {
        self.unlock_legacy(key).unwrap_or(false)
    }

    // COMPAT(2027-03-11): Adopt the old encrypted vault key format. Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub(super) fn unlock_legacy(&mut self, key: &str) -> Result<bool> {
        let _writer = Writer::acquire(&self.home)?;
        match &mut self.backend {
            Backend::Encrypted(store) => store.unlock_legacy(key),
            Backend::Keychain(_) => Ok(false),
        }
    }

    pub fn unlock_key(&self) -> Option<Secret> {
        match &self.backend {
            Backend::Encrypted(store) => store.unlock_key(),
            Backend::Keychain(_) => None,
        }
    }

    pub(super) fn unlock_proof(&self, tag: &str, nonce: &str) -> Option<String> {
        match &self.backend {
            Backend::Encrypted(store) => store.unlock_proof(tag, nonce),
            Backend::Keychain(_) => None,
        }
    }

    /// A mark of an agent's `words` under this vault's own key (`asks::mark`), the same after a
    /// restart; none while the key isn't here.
    pub(super) fn words_mark(&self, words: &str) -> Option<String> {
        Some(super::asks::mark(&self.file_key()?, words))
    }

    pub(super) fn proves_unlock(&self, tag: &str, nonce: &str, proof: &str) -> bool {
        matches!(&self.backend, Backend::Encrypted(store) if store.proves_unlock(tag, nonce, proof))
    }

    pub fn prime(&mut self) -> Result<()> {
        if !self.swept {
            // (A box that was killed may have left its lock, too, which counts for a few seconds:
            // nothing waits for that, and the next one that comes tries again.)
            self.swept = self.sweep_drafts().unwrap_or_else(|error| {
                eprintln!("Vault: what a stopped write left couldn't be cleared: {error}");
                true
            });
        }
        if let Backend::Encrypted(store) = &mut self.backend {
            store.prime();
        }
        if self.on_host() {
            let pending_first = self.pending_first()?;
            if let Backend::Keychain(store) = &mut self.backend {
                store.prime(&mut self.signed, &pending_first);
            }
        }
        Ok(())
    }

    fn file_key(&self) -> Option<Key> {
        match &self.backend {
            Backend::Encrypted(store) => store.file_key(),
            Backend::Keychain(store) => store.file_key(),
        }
    }

    fn backend_values(&self, id: &str) -> Result<Values> {
        match &self.backend {
            Backend::Encrypted(store) => store.values(id),
            Backend::Keychain(store) => store.values(id),
        }
    }

    pub fn values(&mut self, id: &str) -> Result<Values> {
        self.read_values(id, None)
    }

    /// Hold the same writer lock for the version check and secret read.
    pub(crate) fn values_for_use(&mut self, expected: &Item) -> Result<Values> {
        self.read_values(&expected.id, Some(expected))
    }

    fn read_values(&mut self, id: &str, expected: Option<&Item>) -> Result<Values> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let item = items.iter().find(|item| item.id == id).filter(|item| self.fleet_visible(item)).ok_or_else(missing)?;
        if expected.is_some_and(|approved| approved.version() != item.version()) {
            return Err(Error::refused(409, "The item changed. Ask again before using it."));
        }
        let values = self.backend_values(id)?;
        if item.fields.iter().map(String::as_str).collect::<std::collections::BTreeSet<_>>()
            != values.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>()
        {
            return Err(Error::refused(409, "This item's stored values don't match its metadata."));
        }
        Ok(values)
    }

    fn put_values(&self, id: &str, values: &Values) -> Result<()> {
        match &self.backend {
            Backend::Encrypted(store) => store.put_values(id, values),
            Backend::Keychain(store) => store.put_values(id, values),
        }
    }

    fn put_many(&self, all: &[Put]) -> Result<()> {
        match &self.backend {
            Backend::Encrypted(store) => store.put_many(all.iter().map(|put| (put.id.as_str(), &put.values))),
            Backend::Keychain(store) => all.iter().try_for_each(|put| store.put_values(&put.id, &put.values)),
        }
    }

    fn delete_values(&self, id: &str) -> Result<()> {
        match &self.backend {
            Backend::Encrypted(store) => store.delete_values(id),
            Backend::Keychain(store) => store.delete_values(id),
        }
    }

    fn require_file_key(&self) -> Result<Key> {
        if let Backend::Keychain(store) = &self.backend && !store.primed() {
            return Err(Error::refused(503, store.waiting().unwrap_or("This Mac's vault is starting.").to_owned()));
        }
        self.file_key().ok_or_else(|| if self.on_host() {
            Error::refused(503, "Kuvo on this Mac didn't give its vault its key. Quit Kuvo and open it again.")
        } else {
            self.locked_error()
        })
    }

    fn read_for_change<T: serde::de::DeserializeOwned + Clone + Send + Sync + 'static>(&mut self, file: File) -> Result<Option<T>> {
        let key = self.require_file_key()?;
        self.signed.read_for_change(file, &key)
    }

    fn start_transaction(&mut self, transaction: Transaction) -> Result<()> {
        if !transaction.activity.is_empty() {
            Activity::new(&self.home).check(&transaction.activity)?;
        }
        // (Also what this change leaves alone, as finishing it reads both: nothing is kept beside records
        // that were lost or changed. Where only the permissions were, the person can still pause.)
        let _: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        if transaction.items.is_some() || transaction.grants.is_some() || transaction.values.is_some() {
            let _: Option<Vec<Grant>> = self.read_for_change(File::Grants)?;
        }
        if self.signed.in_rows()? {
            return self.start_in_rows(transaction);
        }
        self.keep_transaction(&transaction)?;
        super::cut("intent kept")?;
        self.apply_transaction(&transaction)
    }

    fn keep_transaction(&self, transaction: &Transaction) -> Result<()> {
        let key = self.require_file_key()?;
        let mut plain = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *plain, transaction)
            .map_err(|_| Error::refused(503, "Couldn't encode the vault transaction."))?;
        let encoded = crypto::seal(&key, plain, TRANSACTION_AAD)?;
        files::write_secret(&self.home.join(TRANSACTION), encoded.as_bytes())
            .map_err(|error| Error::disk("Couldn't keep the vault transaction.", error))
    }

    fn read_transaction(&self) -> Result<Option<Transaction>> {
        let raw = files::read(&self.home.join(TRANSACTION))
            .map_err(|error| Error::disk("Couldn't read the vault transaction.", error))?;
        let Some(raw) = raw else { return Ok(None) };
        let key = self.file_key().ok_or_else(|| self.locked_error())?;
        let plain = std::str::from_utf8(&raw).ok()
            .and_then(|encoded| crypto::open(&key, encoded, TRANSACTION_AAD))
            .ok_or_else(|| Error::refused(409, "The kept vault transaction can't be verified."))?;
        serde_json::from_slice(&plain).map(Some)
            .map_err(|_| Error::refused(409, "The kept vault transaction can't be read."))
    }

    /// Call under the one writer lock. Re-seal visible intent or absence
    /// before applying it or starting any later transaction.
    fn recover_locked(&mut self) -> Result<()> {
        if self.signed.in_rows()? {
            self.recover_in_rows()?;
        } else {
            self.recover_in_files()?;
            self.bring_into_rows();
        }
        self.unfinished = None;
        Ok(())
    }

    /// The same for who only reads, or brings over what another computer has. One that couldn't be
    /// finished waits longer each time, however many ask meanwhile: they get what it was refused
    /// with. (A change of the person's tries at once.)
    fn recover_when_due(&mut self) -> Result<()> {
        let wait = match &self.unfinished {
            Some(last) if last.since.elapsed() < last.wait => {
                if self.under_way()? {
                    return Err(Error::refused(last.status, last.why.clone()));
                }
                TRY_AGAIN
            }
            Some(last) => (last.wait * 2).min(SELDOM),
            None => TRY_AGAIN,
        };
        self.recover_locked().inspect_err(|error| {
            self.unfinished = Some(Unfinished { since: Instant::now(), wait, status: error.status, why: error.message.clone() });
        })
    }

    fn recover_in_files(&mut self) -> Result<()> {
        let path = self.home.join(TRANSACTION);
        let Some(transaction) = self.read_transaction()? else {
            return files::seal_state(&path).map_err(|error| Error::disk("Couldn't settle the vault transaction.", error));
        };
        files::seal_file(&path).map_err(|error| Error::disk("Couldn't seal the vault transaction.", error))?;
        if !transaction.activity.is_empty() {
            Activity::new(&self.home).check(&transaction.activity)?;
        }
        self.apply_transaction(&transaction)
    }

    pub(super) fn recover_if_pending(&mut self) -> Result<()> {
        if self.file_key().is_some() && self.under_way()? {
            let _writer = Writer::acquire(&self.home)?;
            self.recover_when_due()?;
        }
        Ok(())
    }

    fn plan<T: serde::de::DeserializeOwned + Clone + Send + Sync + 'static>(&mut self, file: File, data: T) -> Result<Plan<T>> {
        let prior: Option<T> = self.read_for_change(file)?;
        let before = self.signed.newest(file).unwrap_or_default();
        let after = before.checked_add(1)
            .ok_or_else(|| Error::refused(409, "The vault's generation is out of range."))?;
        Ok(Plan { before, before_hash: prior.and_then(|_| self.signed.digest(file).map(str::to_owned)), after, data })
    }

    /// Verify *every* affected generation before any backend side effects.
    /// An intent recovered at its target is a retry, not a new generation.
    fn verify_plan<T: Serialize + serde::de::DeserializeOwned + Clone + Send + Sync + 'static>(&mut self, file: File, plan: &Plan<T>) -> Result<bool> {
        let current = self.read_for_change::<T>(file)?.and_then(|_| self.signed.digest(file).map(str::to_owned));
        let generation = self.signed.newest(file).unwrap_or_default();
        if plan.before.checked_add(1) != Some(plan.after) {
            return Err(Error::refused(409, "Invalid vault transaction generation."));
        }
        if generation == plan.after {
            let target = serde_json::to_value(&plan.data)
                .map_err(|_| Error::refused(503, "Couldn't encode the vault's metadata."))?;
            if current == Some(super::signed::digest(&super::signed::stringify(&target))) {
                return Ok(true);
            }
        }
        if generation == plan.before && current == plan.before_hash {
            return Ok(false);
        }
        Err(Error::refused(409, "The kept vault transaction conflicts with newer metadata."))
    }

    fn publish_plan<T: Serialize + Clone + Send + Sync + 'static>(&mut self, file: File, plan: &Plan<T>, applied: bool) -> Result<()> {
        if applied {
            self.signed.seal(file)?;
        } else {
            let key = self.require_file_key()?;
            self.signed.publish_generation(file, &key, plan.after, &plan.data)?;
        }
        if let Backend::Keychain(store) = &mut self.backend {
            store.remember(file, plan.after)?;
        }
        Ok(())
    }

    fn apply_transaction(&mut self, transaction: &Transaction) -> Result<()> {
        let items = transaction.items.as_ref().map(|plan| self.verify_plan(File::Items, plan)).transpose()?;
        let grants = transaction.grants.as_ref().map(|plan| self.verify_plan(File::Grants, plan)).transpose()?;
        let pause = transaction.pause.as_ref().map(|plan| self.verify_plan(File::Paused, plan)).transpose()?;
        if transaction.values.is_some() && items.is_none() {
            return Err(Error::refused(409, "The kept vault transaction has no item metadata."));
        }
        // Values precede their references; removal follows both durable
        // signed records. Replay repeats the same value operation and exact
        // generations, never overwrites newer signed records.
        if let Some((plan, applied)) = transaction.pause.as_ref().zip(pause) {
            self.publish_plan(File::Paused, plan, applied)?;
            super::cut("pause")?;
        }
        if let Some(ValueChange::Put { id, values }) = &transaction.values {
            self.put_values(id, values)?;
            super::cut("values")?;
        }
        if let Some(ValueChange::PutMany(all)) = &transaction.values {
            for some in all.chunks(PUT_AT_ONCE) {
                self.put_many(some)?;
                super::cut("first values")?;
            }
            super::cut("values")?;
        }
        if let Some((plan, applied)) = transaction.items.as_ref().zip(items) {
            self.publish_plan(File::Items, plan, applied)?;
            super::cut("items")?;
        }
        if let Some((plan, applied)) = transaction.grants.as_ref().zip(grants) {
            self.publish_plan(File::Grants, plan, applied)?;
            super::cut("grants")?;
        }
        if let Some(ValueChange::Remove { id }) = &transaction.values {
            self.delete_values(id)?;
        }
        let mut activity = Activity::new(&self.home);
        match transaction.activity.as_slice() {
            [entry] => activity.note_locked(entry)?,
            all => activity.notes_locked(all)?,
        }
        super::cut("activity")?;
        files::remove_file_synced(&self.home.join(TRANSACTION))
            .map_err(|error| Error::disk("Couldn't retire the vault transaction.", error))
    }

    fn read<T: serde::de::DeserializeOwned + Clone + Send + Sync + 'static>(&mut self, file: File) -> Result<Option<T>> {
        let key = self.file_key();
        self.signed.read(file, key.as_ref())
    }

    pub fn items(&mut self) -> Result<Vec<Item>> {
        Ok(self.fleet_items()?.into_iter().filter(|item| self.fleet_visible(item)).collect())
    }

    pub(super) fn fleet_items(&mut self) -> Result<Vec<Item>> {
        self.recover_if_pending()?;
        Ok(self.read(File::Items)?.unwrap_or_default())
    }

    pub fn item(&mut self, id: &str) -> Result<Option<Item>> {
        Ok(self.items()?.into_iter().find(|item| item.id == id))
    }

    pub fn named(&mut self, named: &str) -> Result<Option<Item>> {
        let name = named.trim();
        if name.is_empty() {
            return Ok(None);
        }
        let items = self.items()?;
        let lower = name.to_lowercase();
        let index = items.iter().position(|item| item.id == name).or_else(|| {
            items
                .iter()
                .position(|item| item.name.to_lowercase() == lower)
        });
        Ok(index.and_then(|index| items.into_iter().nth(index)))
    }

    pub fn add(&mut self, given: Map<String, Value>, now: u64) -> Result<Item> {
        self.add_logged(given, now, None)
    }

    pub(super) fn add_logged(&mut self, given: Map<String, Value>, now: u64, by: Option<String>) -> Result<Item> {
        self.add_for(given, now, by, None)
    }

    /// The items before new ones are added, and what a vault without a pause record yet gets.
    fn items_for_add(&mut self) -> Result<(Vec<Item>, Option<Plan<Pause>>)> {
        let roster: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        if roster.is_none() && !self.on_host() {
            match std::fs::read_dir(self.home.join("box/vault/values")) {
                Ok(mut entries) => {
                    if entries.next().is_some() { return Err(Error::refused(409, TAMPERED)); }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(Error::disk("Couldn't read the vault's values.", error)),
            }
        }
        let current = roster.unwrap_or_default();
        let pause = match self.read_for_change::<Pause>(File::Paused)? {
            Some(_) => None,
            None if !current.is_empty() => return Err(Error::refused(409, TAMPERED)),
            None => Some(self.plan(File::Paused, Pause::default())?),
        };
        Ok((current, pause))
    }

    /// Adds many new items in one write, each with who may use it, as an import does: the answer
    /// for each, in their order. All that are added are, or none is.
    pub(super) fn add_many_for(&mut self, given: Vec<(Map<String, Value>, Option<Vec<Choice>>)>, now: u64, by: &str) -> Result<Vec<Result<Item>>> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let (mut current, pause) = self.items_for_add()?;
        let mut names: std::collections::HashSet<String> = current.iter().map(|item| item.name.to_lowercase()).collect();
        let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        let (mut puts, mut activity) = (Vec::new(), Vec::new());
        let results: Vec<Result<Item>> = given.into_iter().map(|(mut given, who)| {
            let mut item = Item::new(&given, &[], now)?;
            if names.contains(&item.name.to_lowercase()) {
                return Err(items::name_taken(&item.name));
            }
            let mut values = Values::new();
            items::merge(&mut values, items::changes(given.remove("values"), false)?);
            item.finish_values(&mut values, &given)?;
            activity.push(Entry::client(Action::Added, Some(&item), None, None, by.to_owned(), now)?);
            grants.extend(Grant::chosen_for(&item, who.as_deref(), now, None));
            names.insert(item.name.to_lowercase());
            puts.push(Put { id: item.id.clone(), values });
            current.push(item.clone());
            Ok(item)
        }).collect();
        if puts.is_empty() {
            return Ok(results);
        }
        let transaction = Transaction { items: Some(self.plan(File::Items, current)?), pause,
            grants: Some(self.plan(File::Grants, grants)?), values: Some(ValueChange::PutMany(puts)), activity };
        self.start_transaction(transaction)?;
        Ok(results)
    }

    /// Adds an item; a person's add (`by`) also says who may use it, in the same step: `who`
    /// (`[]`: nobody but you), else My Bots.
    pub(super) fn add_for(&mut self, mut given: Map<String, Value>, now: u64, by: Option<String>, who: Option<&[Choice]>) -> Result<Item> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let (mut current, pause) = self.items_for_add()?;
        let replacing = given.contains_key("replaceSaved");
        if replacing && !who.is_some_and(<[Choice]>::is_empty) {
            return Err(Error::refused(400, "A replacement cannot grant access."));
        }
        let mut item = Item::from_card(&given, &current, now)?;
        let mut values = Values::new();
        if given.contains_key("generate") && given.get("values").and_then(Value::as_object).is_some_and(|fields| fields.contains_key("private_key")) { return Err(Error::refused(400, "Paste a key or generate one, not both.")); }
        items::merge(&mut values, items::changes(given.remove("values"), false)?);
        item.finish_values(&mut values, &given)?;
        let chosen = if by.is_some() { Grant::chosen_for(&item, who, now, None) } else { Vec::new() };
        let grants = if replacing {
            current.retain(|old| old.id != item.id);
            let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
            grants.retain(|grant| grant.item != item.id);
            Some(self.plan(File::Grants, grants)?)
        } else if chosen.is_empty() { None } else {
            let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
            grants.extend(chosen);
            Some(self.plan(File::Grants, grants)?)
        };
        current.push(item.clone());
        let transaction = Transaction { items: Some(self.plan(File::Items, current)?), pause, grants,
            values: Some(ValueChange::Put { id: item.id.clone(), values }),
            activity: client_activity(if replacing { Action::Changed } else { Action::Added }, &item, by, now)?, ..Default::default() };
        self.start_transaction(transaction)?;
        Ok(item)
    }

    pub fn change(&mut self, id: &str, given: Map<String, Value>, now: u64) -> Result<Item> {
        self.change_logged(id, given, now, None)
    }

    pub(super) fn change_logged(&mut self, id: &str, mut given: Map<String, Value>, now: u64, by: Option<String>) -> Result<Item> {
        check_id(id)?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let mut current: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let previous = current.iter().find(|item| item.id == id).ok_or_else(missing)?.clone();
        let mut item = previous.clone().apply(&given, &current, now)?;
        if !item.integration_approvals.is_empty() && self.read_for_change::<Vec<Grant>>(File::Grants)?.unwrap_or_default().iter().any(|grant| grant.item == id) {
            return Err(Error::refused(409, "Bots can read this key in commands. Paste a fresh key."));
        }
        let changes = items::changes(given.remove("values"), true)?;
        let mut edit = None;
        if !changes.is_empty() || given.contains_key("generate") {
            if given.contains_key("generate") && changes.iter().any(|(field, _)| field == "private_key") { return Err(Error::refused(400, "Paste a key or generate one, not both.")); }
            let mut values = self.backend_values(id)?;
            if previous.fields.iter().map(String::as_str).collect::<std::collections::BTreeSet<_>>()
                != values.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>()
            {
                return Err(Error::refused(409, "This item's stored values don't match its metadata."));
            }
            items::merge(&mut values, changes);
            item.finish_values(&mut values, &given)?;
            edit = Some(ValueChange::Put { id: id.into(), values });
        }
        *current.iter_mut().find(|kept| kept.id == id).expect("known item") = item.clone();
        let transaction = Transaction { items: Some(self.plan(File::Items, current)?), values: edit,
            activity: client_activity(Action::Changed, &item, by, now)?, ..Default::default() };
        self.start_transaction(transaction)?;
        Ok(item)
    }

    pub fn remove(&mut self, id: &str) -> Result<Item> {
        self.remove_logged(id, None, 0)
    }

    pub(super) fn remove_logged(&mut self, id: &str, by: Option<String>, now: u64) -> Result<Item> {
        check_id(id)?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let mut items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let item = items.iter().find(|item| item.id == id).cloned().ok_or_else(missing)?;
        items.retain(|item| item.id != id);
        let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        grants.retain(|grant| grant.item != id);
        let pause = match self.read_for_change::<Pause>(File::Paused) {
            Ok(Some(mut local)) => {
                let removed = local.items.as_mut().and_then(|items| items.remove(id)).is_some();
                let stamp = local.observed.as_mut().and_then(|observed| observed.remove(&format!("item:{id}"))).is_some();
                if removed || stamp { Some(self.plan(File::Paused, local)?) } else { None }
            }
            // Keep an unreadable policy untouched; deleting a value reduces access.
            _ => None,
        };
        let transaction = Transaction { pause, items: Some(self.plan(File::Items, items)?),
            grants: Some(self.plan(File::Grants, grants)?),
            values: Some(ValueChange::Remove {id: id.into()}),
            activity: client_activity(Action::Removed, &item, by, now)?, ..Default::default() };
        self.start_transaction(transaction)?;
        Ok(item)
    }

    pub(super) fn note_used(&mut self, id: &str, now: u64, entry: Entry) -> Result<()> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let mut items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        if let Some(item) = items.iter_mut().find(|item| item.id == id) {
            item.used = Some(now);
        }
        let transaction = Transaction { items: Some(self.plan(File::Items, items)?), activity: vec![entry], ..Default::default() };
        self.start_transaction(transaction)
    }

    pub fn grants(&mut self) -> Result<Vec<Grant>> {
        self.recover_if_pending()?;
        let grants = self.read(File::Grants)?.unwrap_or_default();
        self.fleet_grants(grants)
    }

    pub(super) fn set_grant(
        &mut self,
        id: &str,
        who: Who,
        how: Option<How>,
        now: u64,
        activity: Vec<Entry>,
    ) -> Result<Vec<Grant>> {
        self.set_grant_with_scope(id, who, how, now, activity, false)
    }

    pub(super) fn set_grant_with_scope(&mut self, id: &str, who: Who, how: Option<How>, now: u64, activity: Vec<Entry>, replace_scope: bool) -> Result<Vec<Grant>> {
        check_id(id)?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let item = items.iter().find(|item| item.id == id).ok_or_else(missing)?;
        if how.is_some() && !item.integration_approvals.is_empty() {
            return Err(Error::refused(409, "Set access in Integrations."));
        }
        let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        grants.retain(|grant| grant.item != id || (grant.who != who && !(replace_scope && grant.who.broad())));
        if let Some(how) = how {
            grants.push(Grant {
                item: id.into(),
                who,
                how,
                at: now,
                computer: None,
            });
        }
        let transaction = Transaction { grants: Some(self.plan(File::Grants, grants.clone())?), activity, ..Default::default() };
        self.start_transaction(transaction)?;
        Ok(grants)
    }

    fn pause(&mut self) -> Result<Pause> {
        let all = || Pause {
            all: Some(true),
            ..Default::default()
        };
        if !self.signed.exists(File::Paused) {
            return if self.signed.newest(File::Paused).is_some() || self.signed.exists(File::Items)
            {
                self.signed.mark_tampered(File::Paused);
                Ok(all())
            } else {
                Ok(Pause::default())
            };
        }
        Ok(self.read(File::Paused)?.unwrap_or_else(all))
    }

    pub(super) fn set_paused(&mut self, paused: bool, who: Option<&str>, why: &str, entry: Entry) -> Result<()> {
        let target = who.filter(|who| !who.is_empty()).map_or(super::copies::PauseTarget::All, |who| super::copies::PauseTarget::Bot(who.into()));
        self.set_local_pause(target, paused, why, entry)
    }

    pub fn paused_for(&mut self, bot: Option<&str>, root: Option<&str>) -> Result<Option<String>> {
        self.recover_if_pending()?;
        if let Backend::Keychain(store) = &self.backend
            && let Some(why) = store.waiting()
        {
            return Ok(Some(why.to_owned()));
        }
        let now = self.effective_pause()?;
        if now.all == Some(true) {
            return Ok(Some(if self.signed.was_tampered(File::Paused) {
                TAMPERED.into()
            } else {
                "The user paused the vault on this computer.".into()
            }));
        }
        let bots = now.bots.unwrap_or_default();
        Ok(bot
            .and_then(|bot| bots.get(bot))
            .filter(|why| !why.is_empty())
            .map(|why| format!("The user paused this bot's use of the vault: {why}"))
            .or_else(|| {
                root.and_then(|root| bots.get(root))
                    .filter(|why| !why.is_empty())
                    .map(|why| {
                        format!("The user paused this conversation's use of the vault: {why}")
                    })
            }))
    }

    pub fn state(&mut self, agents: bool) -> Result<State> {
        self.recover_if_pending()?;
        let pause = self.effective_pause()?;
        let ssh_agent = kuvo_store::vault_ssh::path_supported(&self.home);
        let ssh_agent_reason = (!ssh_agent).then_some("Kuvo's run folder is too long for an SSH socket.");
        let (key_kept, key_account) = self.key_kept();
        Ok(State {
            made: self.made(),
            locked: self.locked(),
            paused: pause.all.unwrap_or_default(),
            paused_bots: pause.bots.unwrap_or_default(),
            paused_items: pause.items.unwrap_or_default(),
            store: if self.on_host() {
                "keychain"
            } else {
                "encrypted"
            },
            key_kept,
            key_account,
            locked_why: self.locked_why().map(str::to_owned),
            kept_days: 365,
            agents,
            ssh_agent,
            ssh_agent_reason,
            tampered: self.signed.tampered(),
            generations: self.signed.generations(),
        })
    }
}

fn client_activity(what: Action, item: &Item, by: Option<String>, now: u64) -> Result<Vec<Entry>> {
    by.map(|by| Entry::client(what, Some(item), None, None, by, now))
        .transpose().map(|entry| entry.into_iter().collect())
}

pub(crate) fn missing() -> Error {
    Error::refused(404, "That item isn't in this vault.")
}

#[cfg(test)]
mod keys_files_notes {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::json;

    fn given(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    /// #5655: a file keeps its size and is refused, in plain words, empty or over 700 KB; a new
    /// key, file or note may be used by My Bots, unless Add chose who; an integration's own
    /// token never is.
    #[test]
    fn files_are_checked_as_they_are_kept_and_new_items_go_to_my_bots_or_whom_add_chose() {
        let home = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(home.path(), false, super::super::helper::Launch::default());
        vault.make().unwrap();
        let file = |name: &str, bytes: &[u8]| given(json!({"kind":"file","name":name,"fileName":"a.json","values":{"file":STANDARD.encode(bytes)}}));
        let big = vault.add_logged(file("Big", &vec![7; 700_001]), 1, Some("mac".into())).err().unwrap();
        assert_eq!(big.message, "That file is too big for the vault: it keeps files of at most 700 KB.");
        let empty = vault.add_logged(file("Empty", b""), 1, Some("mac".into())).err().unwrap();
        assert_eq!(empty.message, "That file is empty: there's nothing to keep.");
        let kept = vault.add_logged(file("Fits", &vec![0; 700_000]), 1, Some("mac".into())).unwrap();
        assert_eq!((kept.file_size, kept.public()["fileSize"].clone()), (Some(700_000), json!(700_000)));

        let key = vault.add_logged(given(json!({"kind":"key","name":"OPENAI_API_KEY","values":{"value":"sk-test-only"}})), 2, Some("mac".into())).unwrap();
        let note = vault.add_logged(given(json!({"kind":"note","name":"Notes","values":{"text":"a note, test only"}})), 2, Some("mac".into())).unwrap();
        let only_you = vault.add_for(given(json!({"kind":"key","name":"Nobody's","values":{"value":"test-only"}})), 3, Some("mac".into()), Some(&[])).unwrap();
        let bots = [Choice { who: Who::Bot { bot: "bot_one".into() }, how: How::Own }, Choice { who: Who::Bot { bot: "bot_two".into() }, how: How::Ask }];
        let named = vault.add_for(given(json!({"kind":"key","name":"Two bots'","values":{"value":"test-only"}})), 3, Some("mac".into()), Some(&bots)).unwrap();
        let token = vault.add_logged(given(json!({"kind":"key","name":"Marketplace · github · 0123456789abcdef","values":{"token":"test-only"}})), 4, Some("mac".into())).unwrap();
        let chosen_token = vault.add_for(given(json!({"kind":"key","name":"Marketplace · linear · 0123456789abcdef","values":{"token":"test-only"}})), 4, Some("mac".into()), Some(&[Choice { who: Who::Everyone { everyone: true }, how: How::Own }])).unwrap();
        let grants = vault.grants().unwrap();
        let of = |item: &Item| grants.iter().filter(|grant| grant.item == item.id).map(|grant| (grant.who.clone(), grant.how)).collect::<Vec<_>>();
        let my_bots = vec![(Who::Bots { bots: true }, How::Own)];
        for item in [&kept, &key, &note] {
            assert!(of(item) == my_bots, "{} goes to My Bots", item.name);
        }
        assert!(of(&only_you).is_empty());
        assert!(of(&named) == bots.iter().map(|choice| (choice.who.clone(), choice.how)).collect::<Vec<_>>(), "each with its own Asks First");
        assert!(of(&token).is_empty() && of(&chosen_token).is_empty() && !token.for_agents());
        assert!(key.for_commands() && kept.for_commands() && note.for_commands());
    }

    #[test]
    fn an_edit_cannot_overwrite_another_save_in_the_same_millisecond() {
        let home = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(home.path(), false, super::super::helper::Launch::default());
        vault.make().unwrap();
        let item = vault.add_logged(given(json!({"kind":"note","name":"Test","values":{"text":"initial"}})), 1, None).unwrap();
        let edit = |stamp, text: &str| given(json!({"expectedChanged":stamp,"values":{"text":text}}));
        let saved = vault.change(&item.id, edit(item.changed, "first"), 1).unwrap();
        assert!(saved.changed > item.changed);
        let conflict = vault.change(&item.id, edit(item.changed, "second"), 1).err().expect("stale edit");
        assert_eq!(conflict.status, 409);
        assert!(vault.values(&item.id).unwrap()["text"].expose() == "first");
        let retry = vault.change(&item.id, edit(saved.changed, "second"), 1).unwrap();
        assert!(retry.changed > saved.changed);
    }

    /// #5844: two adds at once, each from a vault of its own on the same folder (two writers, as
    /// two processes would be): both items land with their values, and neither takes the other's
    /// place. (The shared vault's adds go through the main computer, one at a time.)
    #[test]
    fn two_adds_at_once_both_land() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().to_owned();
        let key = Vault::open(&root, false, super::super::helper::Launch::default()).make().unwrap().expose().to_owned();
        let together = std::sync::Arc::new(std::sync::Barrier::new(2));
        let adders = ["FIRST_TEST_KEY", "SECOND_TEST_KEY"].map(|name| {
            let (root, key, together) = (root.clone(), key.clone(), together.clone());
            std::thread::spawn(move || {
                let mut vault = Vault::open(&root, false, super::super::helper::Launch::default());
                assert!(vault.unlock(&key));
                together.wait();
                vault.add_for(given(json!({"kind":"key","name":name,"values":{"value":format!("test-only-{name}")}})), 1, Some("mac".into()), None).unwrap()
            })
        });
        let added = adders.map(|adder| adder.join().unwrap());
        let mut vault = Vault::open(&root, false, super::super::helper::Launch::default());
        assert!(vault.unlock(&key));
        let mut names = vault.items().unwrap().into_iter().map(|item| item.name).collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["FIRST_TEST_KEY", "SECOND_TEST_KEY"]);
        for item in &added {
            assert_eq!(vault.values(&item.id).unwrap()["value"].expose(), format!("test-only-{}", item.name));
        }
    }
}

#[cfg(test)]
mod durability_scenarios {
    use super::*;
    use serde_json::json;

    /// While an update is on trial the vault is in the files an earlier version reads.
    fn on_trial(home: &Path) {
        std::fs::create_dir_all(home.join("run/previous")).unwrap();
    }

    #[test]
    fn vault_replays_activity_across_metadata_and_journal_cuts() {
        for activity_written in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let root = home.path();
            on_trial(root);
            let mut vault = Vault::open(root, false, super::super::helper::Launch::default());
            let key = vault.make().unwrap();
            let now = 1_800_000_000_000;
            let given = json!({"kind":"login","name":"Original","sites":["example.test"],"values":{"password":"test"}});
            let item = vault.add_logged(given.as_object().unwrap().clone(), now, Some("mac".into())).unwrap();
            let mut changed = item.clone();
            changed.name = "Changed".into();
            let entry = Entry::client(Action::Changed, Some(&changed), None, None, "mac".into(), now + 1).unwrap();
            let transaction = Transaction {
                items: Some(vault.plan(File::Items, vec![changed]).unwrap()),
                activity: vec![entry],
                ..Default::default()
            };
            {
                let _writer = Writer::acquire(root).unwrap();
                vault.keep_transaction(&transaction).unwrap();
                vault.publish_plan(File::Items, transaction.items.as_ref().unwrap(), false).unwrap();
                // The last cut leaves both the metadata and the audit row
                // durable, but the encrypted intent is still present.
                if activity_written {
                    Activity::new(root).note_locked(&transaction.activity[0]).unwrap();
                }
            }
            drop(vault);
            let mut restarted = Vault::open(root, false, super::super::helper::Launch::default());
            assert!(restarted.unlock(key.expose()));
            assert_eq!(restarted.items().unwrap()[0].name, "Changed");
            assert!(!root.join(TRANSACTION).exists());
            let entries = Activity::new(root).list(Default::default(), "mac", now + 2).unwrap();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0]["what"], "changed");
            assert_eq!(entries[1]["what"], "added");
        }
    }

    #[test]
    fn vault_replays_values_and_metadata_after_interrupted_transaction() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        on_trial(root);
        let mut vault = Vault::open(root, false, super::super::helper::Launch::default());
        let key = vault.make().unwrap();
        let given = json!({"kind":"login","name":"First","sites":["example.test"],"values":{"password":"initial"}});
        let item = vault.add(given.as_object().unwrap().clone(), 1).unwrap();
        let mut replacement = item.clone();
        replacement.fields = vec!["token".into()];
        let transaction = Transaction {
            items: Some(vault.plan(File::Items, vec![replacement]).unwrap()),
            values: Some(ValueChange::Put {
                id: item.id.clone(),
                values: BTreeMap::from([("token".into(), Secret::new("changed".into()))]),
            }),
            ..Default::default()
        };
        // Exact cut: the encrypted intent and new values are durable, but
        // the signed item index still names the old fields.
        {
            let _writer = Writer::acquire(root).unwrap();
            vault.keep_transaction(&transaction).unwrap();
            let Some(ValueChange::Put { id, values }) = &transaction.values else { unreachable!() };
            vault.put_values(id, values).unwrap();
        }
        let old_intent = std::fs::read(root.join(TRANSACTION)).unwrap();
        assert!(!old_intent.windows(7).any(|part| part == b"changed"));
        drop(vault);
        let mut restarted = Vault::open(root, false, super::super::helper::Launch::default());
        assert!(restarted.unlock(key.expose()));
        let visible = restarted.items().unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].fields, ["token"]);
        let values = restarted.values(&item.id).unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(values["token"].expose(), "changed");
        assert!(!root.join(TRANSACTION).exists());
        assert_eq!(restarted.signed.newest(File::Items), Some(2));

        // A resurrected old intent must never overwrite a later confirmed edit.
        restarted.change(&item.id, json!({"name":"Later edit"}).as_object().unwrap().clone(), 3).unwrap();
        let index = root.join("box/vault/items.json");
        let later_index = std::fs::read(&index).unwrap();
        files::write_secret(&root.join(TRANSACTION), &old_intent).unwrap();
        assert!(restarted.items().is_err());
        assert_eq!(std::fs::read(&index).unwrap(), later_index);
        files::remove_file_synced(&root.join(TRANSACTION)).unwrap();
        assert_eq!(restarted.item(&item.id).unwrap().unwrap().name, "Later edit");

        // Exact cut after the item and grants stopped referring to the
        // values, but before reclaim. Restart completes the deletion.
        {
            let _writer = Writer::acquire(root).unwrap();
            let remove = Transaction { items: Some(restarted.plan(File::Items, vec![]).unwrap()),
                grants: Some(restarted.plan(File::Grants, vec![]).unwrap()),
                values: Some(ValueChange::Remove {id: item.id.clone()}), ..Default::default() };
            restarted.keep_transaction(&remove).unwrap();
            restarted.publish_plan(File::Items, remove.items.as_ref().unwrap(), false).unwrap();
            restarted.publish_plan(File::Grants, remove.grants.as_ref().unwrap(), false).unwrap();
        }
        drop(restarted);
        let mut again = Vault::open(root, false, super::super::helper::Launch::default());
        assert!(again.unlock(key.expose()));
        assert!(again.items().unwrap().is_empty());
        assert!(again.grants().unwrap().is_empty());
        assert_eq!(again.signed.newest(File::Items), Some(4));
        assert_eq!(again.signed.newest(File::Grants), Some(1));
        assert!(!root.join("box/vault/values").join(&item.id).exists());
        assert!(!root.join(TRANSACTION).exists());
    }
}
