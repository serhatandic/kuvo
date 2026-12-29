//! A change of a vault whose items and permissions are in `vault.db`: its rows, never the lists.
//!
//! A part of most changes is outside that file: a password, the pause, the Keychain's memory of the
//! numbers, what's told of it. So a change says in the file what's still to do (`UnderWay`, sealed),
//! in the same commit as its rows, and each of those steps can be done again. Whatever it's stopped
//! at, the next one to look finishes it first. A password is written before the row that names it,
//! and removed after the row is gone.
use super::*;
use crate::vault::signed::{rows_signature, unread};
use kuvo_store::vault_rows::{self, Change, Kind, Next};

const AAD: &str = "kuvo-vault-under-way-v1";
const CONFLICT: &str = "The kept vault transaction conflicts with newer metadata.";

#[derive(Default, Serialize, Deserialize)]
struct UnderWay {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rows: Vec<Rows>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause: Option<Plan<Pause>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    values: Option<ValueChange>,
    /// What's in the file already, for the Keychain to remember.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remember: Vec<Remember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    activity: Vec<Entry>,
    /// It takes away an item or a password: what's left of that in the file goes with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    takes_away: bool,
}

#[derive(Serialize, Deserialize)]
struct Rows {
    kind: Kind,
    /// The number and digest they're made for. None: there's nothing of the kind yet.
    before: Option<(Generation, String)>,
    after: Generation,
    change: Change,
}

impl Rows {
    fn first(&self) -> bool {
        self.before.as_ref().is_none_or(|(number, _)| *number == 0)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Remember {
    kind: Kind,
    number: Generation,
    /// Whether the Keychain never heard of the kind before.
    first: bool,
}

impl UnderWay {
    fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.pause.is_none() && self.values.is_none() && self.remember.is_empty() && self.activity.is_empty()
    }

    /// Whether something outside the file comes before its rows.
    fn starts_outside(&self) -> bool {
        self.pause.is_some() || matches!(self.values, Some(ValueChange::Put { .. } | ValueChange::PutMany(_)))
    }
}

fn unencoded<E>(_: E) -> Error {
    Error::refused(503, "Couldn't encode the vault's metadata.")
}

/// Each entry of a list with its ID, as a row has it. (A permission's is what it's told apart by.)
fn entries<T: Serialize>(kind: Kind, data: &T) -> Result<Vec<(String, String)>> {
    let Value::Array(all) = serde_json::to_value(data).map_err(unencoded)? else { return Err(unencoded(())) };
    all.into_iter().map(|entry| {
        let id = match kind {
            Kind::Items => entry["id"].as_str().map(str::to_owned),
            Kind::Grants => Some(serde_json::json!([entry["item"], entry["who"], entry["computer"]]).to_string()),
        };
        Ok((id.ok_or_else(|| unencoded(()))?, serde_json::to_string(&entry).map_err(unencoded)?))
    }).collect()
}

fn unwritten(error: vault_rows::Error) -> Error {
    if vault_rows::is_damage(&error) {
        return Error::refused(409, TAMPERED);
    }
    Error::disk("Couldn't write the vault's metadata.", error.into())
}

/// The items a rebuilt Vault can't open here at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::vault) struct Unavailable {
    pub all: usize,
    /// Those of them another computer shares, and sends again.
    pub shared: usize,
}

impl Vault {
    /// Whether what a rebuild makes anew, its items or who may use them, is damaged.
    pub(in crate::vault) fn records_damaged(&self) -> bool {
        self.signed.was_tampered(File::Items) || self.signed.was_tampered(File::Grants)
    }

    /// Start with the IDs alone, including those that no surviving list names.
    /// A rebuild never writes, moves or deletes a value.
    fn local_value_ids(&self) -> Result<BTreeSet<String>> {
        if let Backend::Keychain(store) = &self.backend {
            return store.ids();
        }
        let unreadable = |error| Error::disk("Couldn't read the vault's encrypted values.", error);
        let entries = match std::fs::read_dir(self.home.join("box/vault/values")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(error) => return Err(unreadable(error)),
        };
        let mut ids = BTreeSet::new();
        for entry in entries {
            let name = entry.map_err(unreadable)?.file_name();
            if let Some(id) = name.to_str().filter(|id| check_id(id).is_ok()) {
                ids.insert(id.to_owned());
            }
        }
        Ok(ids)
    }

    fn matches_local_value(&self, item: &Item) -> Result<bool> {
        // A temporary refusal by the Keychain or disk is not a missing value.
        match self.backend_values(&item.id) {
            Ok(values) => Ok(!values.is_empty() && values.keys().eq(item.fields.iter()) && item.key_matches(&values)),
            Err(error) if error.status == 409 => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(in crate::vault) fn rebuild_rows(
        &mut self,
        catalogue: &crate::vault::copies::Catalogue,
        setup: &str,
        here: &str,
        alone: bool,
        confirm: bool,
    ) -> Result<Unavailable> {
        let _writer = Writer::acquire(&self.home)?;
        if kuvo_store::kuvo_updates::on_trial(&self.home) || !self.signed.in_rows()? {
            return Err(Error::refused(409, "The Vault can’t be rebuilt during an update."));
        }
        let key = self.require_file_key()?;
        let inventory = self.signed.read::<Vec<Item>>(File::Items, Some(&key))?.unwrap_or_default();
        let _ = self.signed.read::<Vec<Grant>>(File::Grants, Some(&key))?;
        if !self.records_damaged() {
            return Err(Error::refused(409, "The Vault’s records are intact."));
        }
        self.read_for_change::<Pause>(File::Paused)?.ok_or_else(|| Error::refused(409, TAMPERED))?;
        let listed = catalogue.by_id();
        if listed.len() != catalogue.items.len() {
            return Err(Error::refused(409, TAMPERED));
        }
        let mut unavailable = self.local_value_ids()?;
        let mut items = Vec::new();
        let mut known = BTreeMap::new();
        for mut local in inventory {
            if listed.contains_key(local.id.as_str()) {
                known.insert(local.id.clone(), local);
            } else {
                // A local item outside the setup's list has no recoverable permissions.
                local.integration_approvals.clear();
                if self.matches_local_value(&local)? {
                    unavailable.remove(&local.id);
                } else {
                    unavailable.insert(local.id.clone());
                }
                items.push(local);
            }
        }
        let mut verified = BTreeSet::new();
        for current in &catalogue.items {
            let held_here = current.only_on_computer.as_deref().is_none_or(|owner| owner == here);
            if held_here {
                unavailable.insert(current.id.clone());
            }
            let eligible = held_here && current.fleet_setup.as_deref() == Some(setup) && current.revision.is_some();
            let original = match known.remove(&current.id) {
                Some(local) if eligible && local.revision == current.revision && local.fleet_setup == current.fleet_setup => local.local_original,
                Some(local) => {
                    // A restored main may need this exact revision back. Keep
                    // its proof, without the permissions of the listed one.
                    items.push(local);
                    continue;
                }
                None if eligible && (alone || current.only_on_computer.is_some()) => {
                    // The list can be signed before the value is installed.
                    // Leave the row absent so settlement writes the waiting
                    // password before it retires the only copy of that change.
                    if let Some(change) = self.waiting_change(&current.id, &key)?
                        && change.setup == setup && current.revision.as_ref() == Some(&change.revision)
                    {
                        continue;
                    }
                    Some(current.origin.as_deref() == Some(here) || current.only_on_computer.is_some())
                }
                None => continue,
            };
            if !self.matches_local_value(current)? {
                continue;
            }
            let mut item = current.clone();
            item.local_original = original;
            unavailable.remove(&item.id);
            verified.insert(item.id.clone());
            items.push(item);
        }
        // (Another computer that shares an item sends its copy again.)
        let shared = catalogue.items.iter().filter(|item| !alone && item.only_on_computer.is_none() && unavailable.contains(&item.id)).count();
        let unavailable = Unavailable { all: unavailable.len(), shared };
        if !confirm {
            return Ok(unavailable);
        }
        let grants: Vec<_> = catalogue.grants.iter().filter(|grant| verified.contains(&grant.item)).collect();
        let mut rows = Vec::new();
        for (kind, data) in [(Kind::Items, entries(Kind::Items, &items)?), (Kind::Grants, entries(Kind::Grants, &grants)?)] {
            let after = self.signed.newest(File::of(kind)).unwrap_or_default().checked_add(1)
                .ok_or_else(|| Error::refused(409, CONFLICT))?;
            rows.push(Rows { kind, before: None, after, change: Change::between(&[], data) });
        }
        let staged = vault_rows::VaultRows::rebuilding(&self.home);
        let original = self.home.join(vault_rows::FILE).try_exists()
            .map_err(|error| Error::disk("Couldn't check the Vault’s records.", error))?;
        // After the old file has moved only the signed replacement can still
        // prove the revision of a local-only item. Never start over without it.
        if original || staged.head(Kind::Items).map_err(unread)?.is_none() {
            let mut left = UnderWay::default();
            if self.on_host() {
                left.remember.extend(rows.iter().map(|row| Remember { kind: row.kind, number: row.after, first: false }));
            }
            staged.clear().map_err(unwritten)?;
            self.commit_to(&staged, &rows, &left)?;
        }
        for row in &rows {
            let kept = staged.read(row.kind).map_err(unread)?.ok_or_else(|| Error::refused(409, CONFLICT))?;
            if kept.head.number < row.after ||
                kept.head.signature != rows_signature(&key, row.kind, kept.head.number, &kept.head.digest)
            {
                return Err(Error::refused(409, CONFLICT));
            }
        }
        staged.seal_rebuild().map_err(unwritten)?;
        crate::vault::cut("replacement ready")?;
        self.signed.mark_moved()?;
        self.signed.rows.set_aside().map_err(unwritten)?;
        crate::vault::cut("set aside")?;
        self.signed.rows.publish_rebuild(staged).map_err(unwritten)?;
        crate::vault::cut("replacement published")?;
        self.unfinished = None;
        self.recover_in_rows()?;
        self.say_changed();
        let _: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        let _: Option<Vec<Grant>> = self.read_for_change(File::Grants)?;
        Ok(unavailable)
    }

    pub(super) fn start_in_rows(&mut self, transaction: Transaction) -> Result<()> {
        if transaction.values.is_some() && transaction.items.is_none() {
            return Err(Error::refused(409, "The kept vault transaction has no item metadata."));
        }
        let mut rows = Vec::new();
        if let Some(plan) = &transaction.items {
            rows.extend(self.rows_of(Kind::Items, plan)?);
        }
        if let Some(plan) = &transaction.grants {
            rows.extend(self.rows_of(Kind::Grants, plan)?);
        }
        // (From the first item on there's something of both, so one that's lost is missed.)
        if rows.iter().any(|rows| rows.kind == Kind::Items && rows.before.is_none())
            && !rows.iter().any(|rows| rows.kind == Kind::Grants)
            && self.signed.rows.head(Kind::Grants).map_err(unread)?.is_none()
        {
            rows.push(Rows { kind: Kind::Grants, before: None, after: 0, change: Change::default() });
        }
        let mut takes_away = rows.iter().any(|rows| rows.kind == Kind::Items && !rows.change.gone.is_empty());
        takes_away |= match &transaction.values {
            None => false,
            Some(ValueChange::Remove { .. }) => true,
            Some(ValueChange::Put { id, .. }) => self.signed.rows.has(Kind::Items, [id.as_str()]).map_err(unread)?,
            Some(ValueChange::PutMany(all)) => self.signed.rows.has(Kind::Items, all.iter().map(|put| put.id.as_str())).map_err(unread)?,
        };
        let change = UnderWay { rows, pause: transaction.pause, values: transaction.values, remember: Vec::new(), activity: transaction.activity, takes_away };
        let outside = change.starts_outside();
        if outside {
            self.commit(&[], &change)?;
            crate::vault::cut("intent kept")?;
        }
        self.finish(change, outside)
    }

    /// Goes on with a change, and says so where that got it any further: whoever hears of it reads
    /// the vault again, which tries what's still to do once more.
    fn finish(&mut self, change: UnderWay, kept: bool) -> Result<()> {
        let mut further = false;
        let done = self.go_on(change, kept, &mut further);
        if further || done.is_ok() {
            self.say_changed();
        }
        done
    }

    /// (Only this process changes `vault.db`, so nobody needs to watch the file.)
    fn say_changed(&self) {
        self.changes.send_modify(|revision| *revision += 1);
    }

    /// The rows that change with a plan. None: none do.
    fn rows_of<T: Serialize>(&self, kind: Kind, plan: &Plan<T>) -> Result<Option<Rows>> {
        let kept = self.signed.rows.read(kind).map_err(unread)?;
        let before = kept.as_ref().map(|kept| (kept.head.number, kept.head.digest.clone()));
        if before.as_ref().map_or(0, |(number, _)| *number) != plan.before || before.as_ref().map(|(_, digest)| digest) != plan.before_hash.as_ref() {
            return Err(Error::refused(409, CONFLICT));
        }
        let change = Change::between(kept.as_ref().map_or(&[], |kept| &kept.rows), entries(kind, &plan.data)?);
        Ok((before.is_none() || !change.is_empty()).then_some(Rows { kind, before, after: plan.after, change }))
    }

    /// Does what's left of a change. `kept`: whether the file says it's under way.
    fn go_on(&mut self, mut change: UnderWay, mut kept: bool, further: &mut bool) -> Result<()> {
        // Everything it's made for is checked before anything is touched.
        for rows in &change.rows {
            let here = self.signed.rows.head(rows.kind).map_err(unread)?;
            if here.map(|head| (head.number, head.digest)) != rows.before {
                return Err(Error::refused(409, CONFLICT));
            }
        }
        if let Some(plan) = change.pause.take() {
            let applied = self.verify_plan(File::Paused, &plan)?;
            self.publish_plan(File::Paused, &plan, applied)?;
            crate::vault::cut("pause")?;
        }
        match change.values.take() {
            Some(ValueChange::Put { id, values }) => {
                self.put_values(&id, &values)?;
                crate::vault::cut("values")?;
            }
            Some(ValueChange::PutMany(all)) => {
                for some in all.chunks(PUT_AT_ONCE) {
                    self.put_many(some)?;
                    crate::vault::cut("first values")?;
                }
                crate::vault::cut("values")?;
            }
            removes => change.values = removes,
        }
        let rows = std::mem::take(&mut change.rows);
        if !rows.is_empty() {
            if self.on_host() {
                change.remember.extend(rows.iter().filter(|rows| rows.after > 0).map(|rows| Remember { kind: rows.kind, number: rows.after, first: rows.first() }));
            }
            self.commit(&rows, &change)?;
            *further = true;
            kept = !change.is_empty();
            for rows in &rows {
                self.signed.remember(File::of(rows.kind), rows.after);
            }
            crate::vault::cut("items")?;
            crate::vault::cut("grants")?;
        }
        if let Backend::Keychain(store) = &mut self.backend {
            for made in &change.remember {
                store.remember(File::of(made.kind), made.number)?;
            }
            crate::vault::cut("remembered")?;
        }
        if let Some(ValueChange::Remove { id }) = &change.values {
            self.delete_values(id)?;
            crate::vault::cut("value removed")?;
        }
        let mut activity = Activity::new(&self.home);
        match change.activity.as_slice() {
            [entry] => activity.note_locked(entry)?,
            all => activity.notes_locked(all)?,
        }
        crate::vault::cut("activity")?;
        self.say_moved()?;
        if change.takes_away {
            self.signed.rows.forget();
        }
        if kept {
            self.signed.rows.done().map_err(unwritten)?;
        }
        Ok(())
    }

    /// Puts these rows in, together with what's then still to do.
    fn commit(&self, rows: &[Rows], left: &UnderWay) -> Result<()> {
        self.commit_to(&self.signed.rows, rows, left)
    }

    fn commit_to(&self, db: &vault_rows::VaultRows, rows: &[Rows], left: &UnderWay) -> Result<()> {
        let key = self.require_file_key()?;
        let sealed = match left.is_empty() {
            true => None,
            false => {
                let mut plain = Zeroizing::new(Vec::new());
                serde_json::to_writer(&mut *plain, left).map_err(unencoded)?;
                Some(crypto::seal(&key, plain, AAD)?)
            }
        };
        let next: Vec<_> = rows.iter().map(|rows| Next {
            kind: rows.kind,
            before: rows.before.as_ref().map(|(number, digest)| (*number, digest.as_str())),
            number: rows.after,
            change: &rows.change,
        }).collect();
        db.commit(&next, sealed.as_deref(), |kind, number, digest| rows_signature(&key, kind, number, digest)).map_err(unwritten)
    }

    fn read_under_way(&self) -> Result<Option<UnderWay>> {
        let Some(sealed) = self.signed.rows.pending().map_err(unread)? else { return Ok(None) };
        let key = self.file_key().ok_or_else(|| self.locked_error())?;
        let plain = crypto::open(&key, &sealed, AAD)
            .ok_or_else(|| Error::refused(409, "The kept vault transaction can't be verified."))?;
        serde_json::from_slice(&plain).map(Some)
            .map_err(|_| Error::refused(409, "The kept vault transaction can't be read."))
    }

    /// Finishes a change that was stopped, under the one writer lock.
    pub(super) fn recover_in_rows(&mut self) -> Result<()> {
        // (A lost or damaged file is each reader's and writer's to refuse, by what they need of it.)
        let change = match self.signed.rows.pending() {
            Err(error) if vault_rows::is_damage(&error) => return Ok(()),
            Err(error) => return Err(unread(error)),
            Ok(None) => None,
            Ok(Some(_)) => self.read_under_way()?,
        };
        let Some(change) = change else { return self.say_moved() };
        if !change.rows.is_empty() {
            let _: Option<Vec<Item>> = self.read_for_change(File::Items)?;
            let _: Option<Vec<Grant>> = self.read_for_change(File::Grants)?;
        }
        if !change.activity.is_empty() {
            Activity::new(&self.home).check(&change.activity)?;
        }
        self.finish(change, true)
    }

    /// Whether a change waits to be finished.
    pub(super) fn under_way(&self) -> Result<bool> {
        if !self.signed.in_rows()? {
            return Ok(self.read_transaction()?.is_some());
        }
        match self.signed.rows.pending() {
            Ok(pending) => Ok(pending.is_some()),
            // (Shown as what it is by whoever reads the items.)
            Err(error) if vault_rows::is_damage(&error) => Ok(false),
            Err(error) => Err(unread(error)),
        }
    }

    /// What a stopped change made for the first time, which the Keychain may not know of yet.
    pub(super) fn pending_first(&self) -> Result<BTreeSet<File>> {
        if !self.signed.in_rows()? {
            return Ok(self.read_transaction()?.map(|transaction| transaction.first_generations()).unwrap_or_default());
        }
        let change = match self.signed.rows.pending() {
            Err(error) if vault_rows::is_damage(&error) => None,
            Err(error) => return Err(unread(error)),
            Ok(None) => None,
            Ok(Some(_)) => self.read_under_way()?,
        };
        let Some(change) = change else { return Ok(BTreeSet::new()) };
        Ok(change.rows.iter().filter(|rows| rows.first()).map(|rows| File::of(rows.kind))
            .chain(change.remember.iter().filter(|made| made.first).map(|made| File::of(made.kind)))
            .chain(change.pause.iter().filter(|plan| plan.before == 0).map(|_| File::Paused)).collect())
    }

    /// Once there are items in `vault.db`, the files' places say so.
    fn say_moved(&self) -> Result<()> {
        match self.signed.rows.head(Kind::Items) {
            Ok(Some(_)) => self.signed.mark_moved(),
            Ok(None) => Ok(()),
            Err(error) if vault_rows::is_damage(&error) => Ok(()),
            Err(error) => Err(unread(error)),
        }
    }

    /// Takes the items and permissions an earlier version kept in files into `vault.db`, whole and
    /// with the numbers they have, once there's no way back to it: not while an update is on trial.
    /// Until the files' places say they moved, the files are what counts, so where this stops or
    /// can't be done nothing is lost, and the next change tries again.
    pub(super) fn bring_into_rows(&mut self) {
        if kuvo_store::kuvo_updates::on_trial(&self.home) || self.file_key().is_none() {
            return;
        }
        if let Err(error) = self.try_bring_into_rows() {
            eprintln!("Vault: its items stay in their files for now: {error}{}",
                std::error::Error::source(&error).map(|source| format!(" ({source})")).unwrap_or_default());
        }
    }

    fn try_bring_into_rows(&mut self) -> Result<()> {
        let Some(items) = self.read_for_change::<Vec<Item>>(File::Items)? else { return Ok(()) };
        let items = entries(Kind::Items, &items)?;
        let grants = self.read_for_change::<Vec<Grant>>(File::Grants)?;
        let grants_number = if grants.is_some() { self.signed.newest(File::Grants).unwrap_or_default() } else { 0 };
        let grants = entries(Kind::Grants, &grants.unwrap_or_default())?;
        let all = [(Kind::Items, self.signed.newest(File::Items).unwrap_or_default(), items), (Kind::Grants, grants_number, grants)];
        // (What a try before this one left.)
        self.signed.rows.clear().map_err(unwritten)?;
        let rows = all.iter().map(|(kind, number, all)| Rows { kind: *kind, before: None, after: *number, change: Change::between(&[], all.clone()) }).collect::<Vec<_>>();
        self.commit(&rows, &UnderWay::default())?;
        crate::vault::cut("records kept")?;
        let key = self.require_file_key()?;
        for (rows, (kind, number, _)) in rows.iter().zip(&all) {
            let kept = self.signed.rows.read(*kind).map_err(unread)?;
            if !kept.is_some_and(|kept| kept.rows == rows.change.rows && kept.head.number == *number
                && kept.head.signature == rows_signature(&key, *kind, *number, &kept.head.digest))
            {
                return Err(Error::refused(503, "What was kept isn't what was read."));
            }
        }
        self.signed.mark_moved()
    }
}

#[cfg(test)]
#[path = "store_rows_tests.rs"]
mod tests;
