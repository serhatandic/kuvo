//! The Vault's list as it is now: beside the setup document, which signs what it comes to (`list`).
//! The rest of the Vault reads and changes it here.
use super::batches::{self, Kept};
use super::list::Around;
use super::rows;
use super::*;
use crate::vault::store::Unavailable;
use kuvo_protocol::settings_pages::damaged::{Others, Rebuild};
use kuvo_setup::{VaultCatalogChanges, VaultSetup};

/// How long the main waits for a large change to be on its way before it signs it.
const AHEAD_WAIT: Duration = Duration::from_secs(2);
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
pub(super) const REMOVED: &str = "This item was removed on another computer.";
pub(super) const TOO_LONG: &str = "This computer was away too long to know whether this item was removed.";
/// Why an item that isn't in the setup's list isn't used.
const KEPT: &str = "It isn’t in your setup’s list: this computer was away too long to know whether you removed it. Remove it, or resume it to add it again.";
const SAME_NAME: &str = "It isn’t in your setup’s list: another item there has its name. Remove it, or resume it to add it under another name.";
const RETURNING: &str = "It’s being added to your setup’s list again.";

/// The setup now, with its list as far as it's here.
pub(super) struct Current {
    setup: VaultSetup,
    here: std::result::Result<Option<Arc<Catalogue>>, ()>,
}

impl std::ops::Deref for Current {
    type Target = VaultSetup;
    fn deref(&self) -> &VaultSetup {
        &self.setup
    }
}

impl Current {
    /// Whether the setup has a list, here or still to come.
    pub fn has_list(&self) -> bool {
        self.setup.list.is_some()
    }

    /// Whether this computer has it, or had one: the last whole list counts until the next is here.
    pub fn is_here(&self) -> bool {
        matches!(self.here, Ok(Some(_)))
    }

    /// The list; an empty one where the setup has none yet.
    pub fn catalogue(&self) -> Result<Arc<Catalogue>> {
        match &self.here {
            Err(()) => Err(Error::refused(409, "This setup's vault list cannot be read.")),
            Ok(Some(list)) => Ok(list.clone()),
            Ok(None) if self.has_list() => Err(on_its_way()),
            Ok(None) => Ok(Arc::default()),
        }
    }
}

fn on_its_way() -> Error {
    Error::refused(503, "This computer is still getting your setup's vault list. Try again in a moment.")
}

/// Told as the setup's vault list changes: what's signed of it, or what's here.
pub(super) struct Changes {
    document: VaultCatalogChanges,
    beside: tokio::sync::watch::Receiver<u64>,
}

impl Changes {
    pub async fn changed(&mut self) -> bool {
        tokio::select! {
            changed = self.document.changed() => changed,
            changed = self.beside.changed() => changed.is_ok(),
        }
    }
}

impl Fleet {
    pub(super) fn changes(&self) -> Changes {
        Changes { document: self.setup.vault_catalog_changes(), beside: self.moved.subscribe() }
    }

    pub(super) fn current(&self) -> Option<Current> {
        let setup = self.setup.vault_setup()?;
        let here = setup.list.as_ref().map_or(Ok(None), |(_, signed)| self.follow(signed));
        Some(Current { setup, here })
    }

    fn follow(&self, signed: &Value) -> std::result::Result<Option<Arc<Catalogue>>, ()> {
        let signed = Signed::read(signed).ok_or(())?;
        self.beside(|list| {
            let changed = !list.follows(&signed) && list.follow(signed)?;
            Ok((list.catalogue()?, changed))
        }).map_err(|_| ())
    }

    /// The setup's signed list as a rebuild needs it: whole, and here.
    fn whole_list(&self) -> Result<(Current, Arc<Catalogue>)> {
        let setup = self.current().filter(Current::has_list)
            .ok_or_else(|| Error::refused(409, "There’s no setup list to rebuild from."))?;
        let catalogue = setup.catalogue()?;
        let signed = setup.list.as_ref().and_then(|(_, value)| Signed::read(value)).ok_or_else(on_its_way)?;
        self.beside(|list| {
            if setup.later.is_some() || !list.follows(&signed) || list.missing_rows() || list.older() || list.at()? != Some(signed.head.at) {
                return Err(on_its_way());
            }
            Ok(((), false))
        })?;
        Ok((setup, catalogue))
    }

    /// What can be done here about the Vault's damaged records. None: they aren't damaged.
    pub(in crate::vault) async fn rebuilding(&self, resident: &Arc<Resident>) -> Option<Rebuild> {
        match blocking(resident, |vault| Ok(vault.records_damaged())).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(_) => return Some(Rebuild::Unchecked),
        }
        if kuvo_store::kuvo_updates::on_trial(&self.home) {
            return Some(Rebuild::Updating);
        }
        let others = || {
            let (view, now) = (self.peers.view(), self.peers.now());
            let members = &view.roster.members;
            Others {
                names: members.iter().map(|peer| peer.name.clone()).collect(),
                on: view.relay_connected && members.iter().any(|peer| !view.standing(peer.key, now).away()),
            }
        };
        if !self.current().is_some_and(|setup| setup.has_list()) {
            return Some(Rebuild::Never);
        }
        if let Err(error) = self.whole_list() {
            let others = others();
            return Some(match error.status {
                503 if others.names.is_empty() => Rebuild::Never,
                503 => Rebuild::Waits(others),
                _ => Rebuild::Unchecked,
            });
        }
        Some(match self.rebuild(resident, false).await {
            Ok(unavailable) => Rebuild::Here { gone: unavailable.all - unavailable.shared, back: unavailable.shared, others: others() },
            Err(error) => {
                eprintln!("Kuvo could not check whether the Vault can be rebuilt: {error}");
                Rebuild::Unchecked
            }
        })
    }

    pub(in crate::vault) async fn rebuild(&self, resident: &Arc<Resident>, confirm: bool) -> Result<Unavailable> {
        let _serial = self.serial.lock().await;
        let (setup, catalogue) = self.whole_list()?;
        let here = self.here()?;
        let alone = setup.main_here && self.peers.view().roster.members.is_empty();
        let unavailable = blocking(resident, move |vault| {
            let unavailable = vault.rebuild_rows(&catalogue, &setup.id, &here, alone, confirm)?;
            if confirm {
                vault.reconcile_fleet_pauses(&catalogue)?;
            }
            Ok(unavailable)
        }).await?;
        if confirm {
            resident.vault_changed();
        }
        Ok(unavailable)
    }

    /// Takes what was in the Vault of the setups this computer led alone as its own, before their lists
    /// go. Whether that's done: not while the Vault can't be read.
    pub(super) async fn bring_led(&self, resident: &Arc<Resident>, setup: &Current) -> Result<bool> {
        if setup.led.is_empty() || self.kept_list.lock().is_ok_and(|kept| kept.as_ref() == Some(&Some(setup.id.clone()))) {
            return Ok(true);
        }
        let (led, home, now) = (setup.led.clone(), self.home.clone(), setup.id.clone());
        let (done, changed) = blocking(resident, move |vault| {
            let Some(held) = vault.setups_held()? else { return Ok((false, false)) };
            let mut changed = false;
            for (id, key) in led.iter().filter(|(id, _)| *id != now && held.contains(id)) {
                let list = List::open(&home, id)?.catalogue()?;
                changed |= vault.keep_led(id, key, list.as_deref())?;
            }
            Ok((true, changed))
        }).await?;
        if changed {
            resident.vault_changed();
        }
        Ok(done)
    }

    /// Setups this computer isn't in any more leave nothing here of their lists.
    pub(super) async fn forget_left(&self, setup: Option<String>) -> Result<()> {
        if self.kept_list.lock().is_ok_and(|kept| *kept == Some(setup.clone())) {
            return Ok(());
        }
        let (list, home, of) = (self.list.clone(), self.home.clone(), setup.clone());
        tokio::task::spawn_blocking(move || {
            let mut list = list.lock().map_err(|_| offline())?;
            if list.as_ref().is_some_and(|(open, _)| Some(open) != of.as_ref()) {
                *list = None;
            }
            kuvo_store::vault_list::VaultList::forget_others(&home, of.as_deref()).map_err(|error| Error::disk("Couldn't remove the list of a setup this computer left.", error))
        }).await.map_err(|_| offline())??;
        *self.kept_list.lock().map_err(|_| offline())? = Some(setup);
        Ok(())
    }

    /// Something done with the list beside the setup, and whether that changed it.
    fn beside<T>(&self, work: impl FnOnce(&mut List) -> Result<(T, bool)>) -> Result<T> {
        let setup = self.setup.vault_setup().ok_or_else(offline)?.id;
        beside(&self.list, &setup, &self.home, &self.moved, work)
    }

    /// The same off the async workers: a large list takes a while.
    pub(super) async fn on_list<T: Send + 'static>(&self, work: impl FnOnce(&mut List) -> Result<(T, bool)> + Send + 'static) -> Result<T> {
        let setup = self.setup.vault_setup().ok_or_else(offline)?.id;
        let (list, home, moved) = (self.list.clone(), self.home.clone(), self.moved.clone());
        tokio::task::spawn_blocking(move || beside(&list, &setup, &home, &moved, work)).await.map_err(|_| offline())?
    }

    pub(super) fn around(&self, setup: &Current) -> Around {
        let view = self.peers.view();
        let members = &view.roster.members;
        Around {
            main: (!setup.main_here).then(|| decode_exact::<32>(&setup.primary)).flatten(),
            reachable: members.iter()
                .filter(|peer| view.relay_connected && !view.standing(peer.key, self.peers.now()).away() && view.advertises(&peer.key, LIST_FEATURE))
                .map(|peer| peer.key).collect(),
            all: members.iter().map(|peer| peer.key).collect(),
        }
    }

    /// The logins that ask first for now, where what changed about them can't be had.
    pub(super) fn closed(&self, setup: &Current) -> Result<Option<Closed>> {
        if setup.list.is_none() {
            return Ok(None);
        }
        let around = self.around(setup);
        self.beside(|list| Ok((list.closed(&around, Instant::now())?, false)))
    }

    /// The main's change of these items (and paused things), signed. It's here once this answers.
    pub(super) async fn save(&self, setup: &Current, source: &str, catalogue: &Catalogue, touched: BTreeSet<String>) -> Result<()> {
        if !setup.main_here {
            return Err(offline());
        }
        let (epoch, by, next, later) = (setup.term, setup.primary.clone(), catalogue.clone(), setup.later.is_some());
        let made = self.on_list(move |list| {
            if later || list.missing_rows() {
                return Err(on_its_way());
            }
            Ok((list.change(epoch, &by, today(), &next, &touched)?, false))
        }).await?;
        match made {
            Some(made) => self.sign(setup, source, made).await,
            None => Ok(()),
        }
    }

    /// Signs a change that's staged, its rows sent ahead where they don't fit beside the signature.
    pub(super) async fn sign(&self, setup: &Current, source: &str, made: super::list::Made) -> Result<()> {
        if let Some(ahead) = made.ahead {
            let ahead = Arc::new(ahead);
            let mut sends = tokio::task::JoinSet::new();
            for host in self.around(setup).reachable.iter().filter_map(|key| self.host(key)) {
                let (sender, peers, ahead) = (self.relay.sender.clone(), self.peers.clone(), ahead.clone());
                sends.spawn(async move { send(&sender, &peers, host, &ahead).await });
            }
            let _ = tokio::time::timeout(AHEAD_WAIT, async { while sends.join_next().await.is_some() {} }).await;
            // (What's still being sent goes on.)
            sends.detach_all();
        }
        let signed = Signed::read(&made.value).ok_or_else(invalid)?;
        if let Err(error) = self.setup.save_vault_list(setup, source, made.value).await.map_err(unsaved) {
            // (Where it can't be told, the document says at the next look.)
            if error.status == 409 {
                self.on_list(|list| list.unmade().map(|()| ((), false))).await?;
            }
            return Err(error);
        }
        self.on_list(move |list| list.follow(signed).map(|changed| ((), changed))).await
    }

    /// An add is of an item that wasn't removed since whoever adds it last had the list.
    /// (`changed`: when an old main changed it, which counts where that's later than the removal.)
    pub(super) fn takes_add(&self, setup: &Current, id: &str, at: Option<At>, changed: Option<(At, u64)>) -> Result<()> {
        if setup.list.is_none() {
            return Ok(());
        }
        self.beside(|list| {
            let later = changed.map_or(Ok(false), |(at, time)| list.removed_before(id, at, time))?;
            Ok(((later || list.takes_add(id, at.unwrap_or_default())?, !later && list.removed(id)?), false))
        }).and_then(|told| match told {
            (_, true) => Err(Error::refused(410, REMOVED)),
            (false, _) => Err(Error::refused(422, TOO_LONG)),
            _ => Ok(()),
        })
    }

    /// Where the list here stands, for an add that may have to wait. None: the setup has no list yet.
    pub(super) fn standing(&self, setup: &Current) -> Result<Option<At>> {
        match setup.list {
            Some(_) => self.beside(|list| Ok((list.at()?, false))),
            None => Ok(None),
        }
    }

    /// Whether the person removed this item, as the signed list says. That alone lets go of a
    /// password; an item that's merely not in a list says nothing.
    pub(super) fn removed(&self, id: &str) -> Result<bool> {
        self.beside(|list| Ok((list.removed(id)?, false)))
    }

    /// The setup's items this computer keeps though the list no longer has them, and why each isn't
    /// used: never by an agent, until it's in the list again.
    pub fn unlisted(&self, kept: Vec<Item>) -> Result<Vec<(Item, &'static str)>> {
        let Some(setup) = self.current().filter(|setup| setup.list.is_some() && setup.is_here()) else { return Ok(Vec::new()) };
        let catalogue = setup.catalogue()?;
        let known = catalogue.by_id();
        let kept: Vec<_> = kept.into_iter().filter(|item| item.fleet_setup.as_deref() == Some(&setup.id) && !known.contains_key(item.id.as_str())).collect();
        if kept.is_empty() {
            return Ok(Vec::new());
        }
        let names = Names::of(&catalogue);
        self.beside(|list| {
            let lost: std::collections::HashSet<String> = list.missing()?.into_iter().filter(|missing| missing.why == Why::Lost).map(|missing| missing.row.id).collect();
            let mut unlisted = Vec::new();
            for item in kept {
                if !list.removed(&item.id)? {
                    let why = if lost.contains(&item.id) { RETURNING } else if names.taken(&item.name, &item.id) { SAME_NAME } else { KEPT };
                    unlisted.push((item, why));
                }
            }
            Ok((unlisted, false))
        })
    }

    /// What the list beside the setup needs now: its missing rows asked for, or gone on without;
    /// and what the main never got from this computer. Whether to look again soon.
    pub(super) async fn keep_list(&self, resident: &Arc<Resident>, setup: &Current) -> Result<bool> {
        if setup.list.is_none() {
            return Ok(false);
        }
        let around = self.around(setup);
        let (asks, back) = self.on_list(move |list| {
            let now = Instant::now();
            Ok(((list.asks(&around, now)?, list.goes_back(&around, now)), false))
        }).await?;
        for (key, ask) in asks {
            if let Some(host) = self.host(&key) {
                let _ = self.send(host, &ask).await;
            }
        }
        if back && setup.main_here {
            let (epoch, by) = (setup.term, setup.primary.clone());
            let (made, from) = self.on_list(move |list| {
                let from = list.signed_by();
                Ok(((list.go_back(epoch, &by, today())?, from), false))
            }).await?;
            self.sign(setup, &setup.primary, made).await?;
            self.went_back(resident, from);
            return Ok(true);
        }
        let (missing, older) = self.on_list(|list| Ok(((list.missing_rows(), list.older()), false))).await?;
        if older {
            // (The main took over without the last list: what's here goes on from the one it signs.)
            if setup.main_here {
                self.sign_again(setup, None).await?;
            } else {
                let at = self.beside(|list| Ok((list.last(), false)))?;
                let _ = self.send(self.main(setup)?, &json!({ "kind": "listOlder", "setup": setup.id, "at": at })).await;
            }
        }
        if missing || older {
            return Ok(true);
        }
        self.tell_late(resident, setup).await
    }

    /// The main signs its list above a later one that it signed and doesn't know of any more. No key of
    /// the Vault is needed for that. Whether it did: it may lack rows first.
    pub(super) async fn sign_above(&self, setup: &Current) -> Result<bool> {
        let (true, true, Some(later)) = (setup.main_here, setup.list.is_some(), setup.later) else { return Ok(false) };
        let (epoch, by) = (setup.term, setup.primary.clone());
        let made = self.on_list(move |list| Ok((list.sign_apart(epoch, &by, today(), At(later.0, later.1))?, false))).await?;
        let Some(made) = made else { return Ok(false) };
        self.sign(setup, &setup.primary, made).await?;
        Ok(true)
    }

    /// The main signs its list again, where another computer has a later one.
    pub(super) async fn sign_again(&self, setup: &Current, asked: Option<At>) -> Result<()> {
        if !setup.main_here || setup.list.is_none() {
            return Ok(());
        }
        let (epoch, by) = (setup.term, setup.primary.clone());
        match self.on_list(move |list| Ok((list.sign_again(epoch, &by, today(), asked)?, false))).await? {
            Some(made) => self.sign(setup, &setup.primary, made).await,
            None => Ok(()),
        }
    }

    fn went_back(&self, resident: &Arc<Resident>, from: Option<String>) {
        let name = from.and_then(|key| decode_exact::<32>(&key)).and_then(|key| self.peers.view().roster.member(&key).map(|peer| peer.name.clone())).filter(|name| !name.is_empty());
        let name = name.unwrap_or_else(|| "The computer that was the main one".into());
        eprintln!("Vault: {name}'s last changes to the list never came. Went on from the last whole one.");
        if let Some(tell) = resident.tell.get() {
            tell("Check your Vault", format!("{name}’s last changes to it never reached your other computers. An item you removed there may be back, and those that changed ask first now. If {name} comes back, Kuvo brings its changes over."));
        }
        resident.vault_changed();
    }

    /// Items and changes the main never got from this computer go to it again. For who may use
    /// an item only what's stricter does; a wider permission is given again by the person.
    async fn tell_late(&self, resident: &Arc<Resident>, setup: &Current) -> Result<bool> {
        let missing = self.on_list(|list| Ok((list.missing()?, false))).await?;
        if missing.iter().all(|missing| missing.why == Why::Unknown && !rows::is_pause(&missing.row.id)) {
            return Ok(false);
        }
        if !self.may_ask(setup, Kept::Late) {
            return Ok(true);
        }
        let told = self.tell(resident, setup, missing).await;
        self.asked(setup, Kept::Late, told.is_ok());
        told
    }

    async fn tell(&self, resident: &Arc<Resident>, setup: &Current, missing: Vec<Missing>) -> Result<bool> {
        let catalogue = setup.catalogue()?;
        let known = catalogue.by_id();
        let (mut settled, mut late, mut lost, mut kept) = (Vec::new(), Vec::new(), Vec::new(), BTreeSet::new());
        // (One the main can't take now is kept for later, and holds up no other.)
        let mut later = None;
        for missing in missing {
            let id = missing.row.id.clone();
            match missing.why {
                Why::Lost | Why::Unknown if rows::is_pause(&id) || removal(&missing.row.json).is_some() => match rows::late(&missing.row, None) {
                    Some(told) => late.push(told),
                    None => settled.push(id),
                },
                Why::Unknown => {}
                Why::Lost => match rows::lost(&missing.row.json, missing.last) {
                    Some(item) => lost.push(item),
                    None => settled.push(id),
                },
                Why::Since(since) => {
                    let (id_, own) = (id.clone(), rows::login(&missing.row.json));
                    let (at, time) = own.as_ref().map_or_else(Default::default, |(item, _, at)| (*at, item.changed));
                    let (row, before) = self.on_list(move |list| Ok(((list.row(&id_)?, list.removed_before(&id_, at, time)?), false))).await?;
                    if before {
                        // (Removed before it changed here, which that computer hadn't heard.)
                        lost.extend(rows::lost(&missing.row.json, missing.last));
                        continue;
                    }
                    // The item itself, where it hasn't changed later: with its password from here.
                    if let (Some((item, _, at)), Some(now)) = (own, known.get(id.as_str()))
                        && item.revision != now.revision
                        && self.older_than(&id, at, time).await?
                    {
                        let again = match self.again_from_here(resident, setup, item, now).await {
                            Ok(Some(proposal)) => taken(self.put_forward(resident, setup, Proposal { changed: Some(at), ..proposal }).await),
                            Ok(None) => Ok(false),
                            // (Its password can't be read now, which holds up no other.)
                            Err(error) => {
                                later = Some(error);
                                kept.insert(id.clone());
                                Ok(false)
                            }
                        };
                        match again {
                            Ok(true) => return Ok(true),
                            Ok(false) => {}
                            // (No answer: not to be waited for once more for each.)
                            Err(error) if error.status == 503 => return Err(error),
                            // (What's stricter of it counts all the same.)
                            Err(error) => {
                                later = Some(error);
                                kept.insert(id.clone());
                            }
                        }
                    }
                    let now = Row { id: id.clone(), json: row.unwrap_or_default() };
                    match rows::late(&missing.row, Some(since)).filter(|late| late.adds(&now, &catalogue)) {
                        Some(told) => late.push(told),
                        None if !kept.contains(&id) => settled.push(id),
                        None => {}
                    }
                }
            }
        }
        if !late.is_empty() {
            let ids: Vec<_> = late.iter().map(|late| late.id.clone()).collect();
            if setup.main_here {
                self.decide_late(setup, &setup.primary, late).await?;
            } else {
                let revision = token()?;
                self.request(setup, &revision, json!({ "kind": "listLate", "setup": setup.id, "revision": revision, "late": late })).await?;
            }
            settled.extend(ids.into_iter().filter(|id| !kept.contains(id)));
        }
        let more = !lost.is_empty();
        if more {
            match self.returns(resident, setup, lost).await {
                Ok(decided) => settled.extend(decided),
                // (What was told besides isn't told once more for it.)
                Err(error) => later = Some(error),
            }
        }
        if !settled.is_empty() {
            self.on_list(move |list| list.told(&settled).map(|()| ((), false))).await?;
        }
        later.map_or(Ok(more), Err)
    }

    /// Adds items whose rows were lost again, as they are here. Answers those that are decided: the
    /// main won't take them, and they're kept for the person to say (`unlisted`); or their password
    /// isn't here, and another computer that has it brings it back.
    async fn returns(&self, resident: &Arc<Resident>, setup: &Current, mut lost: Vec<rows::Returned>) -> Result<Vec<String>> {
        lost.truncate(batches::ITEMS);
        let (id, here, at) = (setup.id.clone(), self.here()?, self.standing(setup)?);
        let (proposals, mut decided) = blocking(resident, move |vault| vault.prepare_fleet_returns(&id, &here, lost, at, None, batches::BYTES)).await?;
        if proposals.is_empty() {
            return Ok(decided);
        }
        let ids: Vec<String> = proposals.iter().map(|proposal| proposal.id.clone()).collect();
        let refused = self.put_kept(resident, setup, proposals).await?;
        // (One another computer brought back first is in the list by now: which is later is seen then.)
        let conflict = conflict().to_string();
        decided.extend(refused.into_iter().filter(|(_, why)| *why != conflict).filter_map(|(n, _)| ids.get(n).cloned()));
        Ok(decided)
    }

    /// The items changed here that the main hasn't heard of yet.
    pub(super) async fn unheard(&self, setup: &Current) -> Result<BTreeSet<String>> {
        if setup.list.is_none() {
            return Ok(BTreeSet::new());
        }
        self.on_list(|list| Ok((list.missing()?.into_iter().map(|missing| missing.row.id).collect(), false))).await
    }

    /// Whether the main's list lacks this item, which goes to it again from here first: what waits for
    /// the item is for then. That it isn't there now says nothing about whether that was done.
    pub(super) async fn returns_first(&self, setup: &Current, catalogue: &Catalogue, id: &str) -> Result<bool> {
        if setup.list.is_none() || catalogue.item(id).is_some() {
            return Ok(false);
        }
        let id = id.to_owned();
        self.on_list(move |list| Ok((list.missing()?.iter().any(|missing| missing.row.id == id && missing.why == Why::Lost && removal(&missing.row.json).is_none()), false))).await
    }

    /// The number and time of the item's own change that made it this revision, where the main hasn't
    /// heard of that yet and may.
    pub(super) async fn unheard_as(&self, setup: &Current, id: &str, revision: &str) -> Result<Option<(At, u64)>> {
        if setup.list.is_none() {
            return Ok(None);
        }
        let (id, revision) = (id.to_owned(), revision.to_owned());
        self.on_list(move |list| {
            let row = list.missing()?.into_iter().find(|missing| missing.row.id == id && missing.why != Why::Unknown);
            Ok((row.and_then(|missing| rows::login(&missing.row.json)).filter(|(item, ..)| item.revision.as_deref() == Some(&revision)).map(|(item, _, at)| (at, item.changed)), false))
        }).await
    }

    /// Whether the main's row of this item is from before `at`, which was at this time.
    pub(super) async fn older_than(&self, id: &str, at: At, time: u64) -> Result<bool> {
        let id = id.to_owned();
        self.on_list(move |list| Ok((list.older_than(&id, at, Some(time))?, false))).await
    }

    /// The item as it is here, over the one in the list. None: this computer hasn't that one's password.
    async fn again_from_here(&self, resident: &Arc<Resident>, setup: &Current, mut item: Item, now: &Item) -> Result<Option<Proposal>> {
        // (Whose it was first is as the list says: another computer may have brought it back.)
        item.origin.clone_from(&now.origin);
        let (id, here, before) = (setup.id.clone(), self.here()?, now.revision.clone());
        blocking(resident, move |vault| vault.prepare_fleet_return(&id, &here, item, None, before)).await
    }

    /// The person removes an item that only this computer still keeps (`unlisted`).
    pub(super) async fn remove_unlisted(&self, resident: &Arc<Resident>, id: &str, by: String) -> Result<bool> {
        let kept = blocking(resident, |vault| vault.fleet_items()).await?;
        if !self.unlisted(kept)?.iter().any(|(item, _)| item.id == id) {
            return Ok(false);
        }
        let ids = [id.to_owned()];
        let id = id.to_owned();
        blocking(resident, move |vault| vault.remove_logged(&id, Some(by), super::super::helper::millis()).map(drop)).await?;
        self.on_list(move |list| list.told(&ids).map(|()| ((), false))).await?;
        resident.vault_changed();
        Ok(true)
    }

    /// The person adds an item again that this computer kept unused (`unlisted`).
    pub(super) async fn relist(&self, resident: &Arc<Resident>, setup: &Current, id: &str) -> Result<bool> {
        let kept = blocking(resident, |vault| vault.fleet_items()).await?;
        let Some((item, _)) = self.unlisted(kept)?.into_iter().find(|(item, _)| item.id == id) else { return Ok(false) };
        let (setup_id, here, at) = (setup.id.clone(), self.here()?, self.standing(setup)?);
        let Some(proposal) = blocking(resident, move |vault| vault.prepare_fleet_return(&setup_id, &here, item, at, None)).await? else { return Ok(false) };
        self.put_forward(resident, setup, proposal).await.map(|()| true)
    }

    async fn put_forward(&self, resident: &Arc<Resident>, setup: &Current, proposal: Proposal) -> Result<()> {
        if setup.main_here {
            let here = self.here()?;
            return self.decide(resident, &here, proposal).await;
        }
        let (proposal, ()) = lend(resident, proposal, |vault, proposal| vault.keep_fleet_pending(proposal)).await?;
        let asked = self.ask(setup, &proposal).await;
        if let Err(error) = &asked
            && error.status != 503
        {
            self.refused(resident, proposal, error.status).await?;
        }
        asked
    }

    /// The main won't take a kept change for good. What was typed for a new item stays on this
    /// computer unless the person removed the item: its kept change may be the only place that has it.
    /// (One of an item that's in the list never takes the place of the copy here, and one of this
    /// computer's own from before is still here as it was.)
    pub(super) async fn refused(&self, resident: &Arc<Resident>, proposal: Proposal, status: u16) -> Result<()> {
        let here = self.here()?;
        blocking(resident, move |vault| {
            if proposal.before.is_none() && proposal.migrated_from.is_none() && refused_for_good(status) && status != 410 {
                vault.keep_unlisted(&proposal, &here)?;
            }
            vault.drop_fleet_pending(&proposal.id)
        }).await
    }

    /// The main takes what another computer said while it was the main, where that's stricter.
    pub(super) async fn decide_late(&self, setup: &Current, from: &str, late: Vec<Late>) -> Result<()> {
        if !setup.main_here || setup.list.is_none() {
            return Err(offline());
        }
        let late = self.on_list(move |list| {
            let mut fits = Vec::new();
            for late in late {
                // (An item that changed later than it was removed there stays: its password may be new.)
                if late.removed.map_or(Ok(true), |at| list.older_than(&late.id, at, late.time))? {
                    fits.push(late);
                }
            }
            Ok((fits, false))
        }).await?;
        let mut catalogue = (*setup.catalogue()?).clone();
        let touched: BTreeSet<String> = late.iter().filter(|late| late.apply(&mut catalogue)).map(|late| late.id.clone()).collect();
        if touched.is_empty() {
            return Ok(());
        }
        self.save(setup, from, &catalogue, touched).await
    }

    /// A message about the list beside the setup. (`receive` has seen it's from one of the setup's.)
    pub(super) async fn receive_list(&self, resident: &Arc<Resident>, host: Host, key: ComputerKey, message: Message) {
        let before = *self.moved.borrow();
        let done = match message {
            Message::ListAhead { change } => {
                if self.current().is_none_or(|setup| setup.primary != encode(&key)) {
                    return;
                }
                self.on_list(move |list| list.ahead(change).map(|changed| ((), changed))).await
            }
            Message::ListRows { page } => self.on_list(move |list| list.given(key, page).map(|changed| ((), changed))).await,
            Message::ListWithout { at } => {
                let done = self.on_list(move |list| { list.without(key, at); Ok(((), false)) }).await;
                resident.vault_changed();
                done
            }
            Message::ListAsk { ask } => {
                // (It may have been signed just now: this follows what the document says first.)
                drop(self.current());
                let answers = self.on_list(move |list| Ok((list.answers(&ask)?, false))).await;
                match answers {
                    Ok(answers) => {
                        for answer in answers {
                            if self.send(host.clone(), &answer).await.is_err() {
                                break;
                            }
                        }
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            _ => Ok(()),
        };
        if let Err(error) = done {
            if error.status == 413 {
                if let Some(tell) = resident.tell.get() { tell("The Vault couldn’t sync", error.to_string()); }
                resident.vault_changed();
            }
            eprintln!("Vault: another computer's list couldn't be used: {error}");
        }
        if *self.moved.borrow() != before {
            resident.vault_changed();
        }
    }
}

/// Off the async workers wherever it's called from: a large list takes a while, and so may whoever has it.
fn beside<T>(list: &Mutex<Option<(String, List)>>, setup: &str, home: &std::path::Path, moved: &tokio::sync::watch::Sender<u64>, work: impl FnOnce(&mut List) -> Result<(T, bool)>) -> Result<T> {
    let (made, changed) = in_place(|| {
        let mut list = list.lock().map_err(|_| offline())?;
        if list.as_ref().is_none_or(|(of, _)| of != setup) {
            *list = Some((setup.into(), List::open(home, setup)?));
        }
        let done = work(&mut list.as_mut().expect("opened above").1);
        if done.as_ref().is_err_and(super::list::is_broken) {
            // (Opened again, that finds what's wrong with it.)
            *list = None;
        }
        done
    })?;
    if changed {
        moved.send_modify(|n| *n += 1);
    }
    Ok(made)
}

/// Whether the main won't ever take a change, whatever it's asked later.
pub(super) fn refused_for_good(status: u16) -> bool {
    matches!(status, 400 | 404 | 410 | 422)
}

/// Whether a change that waited goes on waiting after this answer.
pub(super) fn waits_on(asked: &Result<()>) -> bool {
    asked.as_ref().is_err_and(|error| !refused_for_good(error.status))
}

/// Whether the main took it. Only what it won't ever take is let go of; any other answer is one
/// for now, also a 409 (it has no lease yet, a computer needs an update, or the item changed
/// meanwhile, which the next look tells): the password stays here.
fn taken(asked: Result<()>) -> Result<bool> {
    match asked {
        Err(error) if !matches!(error.status, 410 | 422) => Err(error),
        asked => Ok(asked.is_ok()),
    }
}

fn unsaved(error: kuvo_setup::Error) -> Error {
    use kuvo_setup::Error::{Capacity, Conflict, Fenced, Invalid};
    let status = if matches!(error, Conflict | Capacity | Fenced | Invalid(_)) { 409 } else { 503 };
    Error::refused(status, error.to_string())
}

fn today() -> u64 {
    super::super::helper::millis() / DAY_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_thats_busy_holds_up_nothing_else() {
        let runtime = kuvo_os::threads::runtime().unwrap();
        runtime.block_on(async {
            let home = Arc::new(tempfile::tempdir().unwrap());
            let (list, moved) = (Arc::new(Mutex::new(None)), tokio::sync::watch::channel(0).0);
            let busy = list.lock().unwrap();
            // As many as the box has async workers.
            let asks: Vec<_> = (0..2).map(|_| {
                let (list, home, moved) = (list.clone(), home.clone(), moved.clone());
                tokio::spawn(async move { beside(&list, "set_1", home.path(), &moved, |list| Ok((list.at()?, false))) })
            }).collect();
            // (Both are at it by then: nothing else is there to do.)
            std::thread::sleep(Duration::from_millis(100));
            let (told, other) = std::sync::mpsc::channel();
            drop(tokio::spawn(async move { told.send(()) }));
            let went_on = other.recv_timeout(Duration::from_secs(10));
            drop(busy);
            went_on.expect("another task never had its turn");
            for ask in asks {
                assert_eq!(ask.await.unwrap().unwrap(), None);
            }
        });
    }

    #[test]
    fn only_an_answer_for_good_lets_go_of_what_the_main_never_got() {
        for now in [offline(), invalid(), conflict(), Error::refused(409, "Kuvo's relay can't be reached."), Error::refused(423, "Locked."), unsaved(kuvo_setup::Error::Fenced)] {
            assert!(taken(Err(now)).is_err());
        }
        for good in [Error::refused(410, REMOVED), Error::refused(422, TOO_LONG)] {
            assert!(!taken(Err(good)).unwrap());
        }
        assert!(taken(Ok(())).unwrap());
    }
}
