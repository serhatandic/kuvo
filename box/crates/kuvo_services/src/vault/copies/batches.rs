//! Many items in one go: an import, and what a computer that joins or was away still lacks. One
//! change of the list and one write of this computer's own store for all of them, where each by
//! itself writes both whole. Only with the list beside the setup document.
use super::current::Current;
use super::*;

/// The most items in one change, and the most bytes of them in one mail.
pub const ITEMS: usize = 5_000;
pub const BYTES: usize = 3 * 1024 * 1024;
/// How long the main may take over that many, on a small computer.
const DECIDED: Duration = Duration::from_secs(180);
/// How soon the main is asked again for what it didn't take; after a few times, twice as long each time.
const AGAIN: Duration = Duration::from_secs(5);
/// How often each computer is asked for the same copies while nothing changes.
const WANTED: usize = 4;
const SELDOM: Duration = Duration::from_secs(30 * 60);

/// An item's values for a computer that asked for them. What it is, that computer knows from the list.
#[derive(Serialize, Deserialize)]
pub(in crate::vault) struct Copied {
    pub id: String,
    pub revision: String,
    #[serde(serialize_with = "serialize_values")]
    pub values: Values,
}

fn serialize_values<S: serde::Serializer>(values: &Values, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    values.iter().map(|(field, secret)| (field, secret.expose())).collect::<BTreeMap<_, _>>().serialize(serializer)
}

fn kept_for_later(why: Error) -> Error {
    if why.message == offline().message {
        return Error::refused(503, "Your main computer isn’t answering. This computer keeps it and adds it as soon as the main one is back.");
    }
    Error::refused(503, format!("Your main computer can’t take it now. This computer keeps it and adds it as soon as it can. ({})", why.message))
}

/// A batch that couldn't be kept here isn't added later either: that's said as it is.
fn not_kept(why: Error) -> Error {
    Error::refused(409, why.message)
}

/// A batch as it's kept.
#[derive(Serialize, Deserialize)]
pub(in crate::vault) struct Batch {
    /// Whether these are this computer's own: nobody else has them.
    pub mine: bool,
    pub proposals: Vec<Proposal>,
}

/// How often in a row the main was asked for the same in vain, and not to ask before when. That
/// starts over with another main, and as the main or the relay comes back.
#[derive(Default)]
pub(super) struct Vain {
    of: (u64, bool),
    tries: u32,
    until: Option<Instant>,
}

impl Vain {
    fn may(&self, of: (u64, bool)) -> bool {
        self.of != of || self.until.is_none_or(|until| until <= Instant::now())
    }

    fn told(&mut self, of: (u64, bool), took: bool) {
        self.tries = if took || self.of != of { 0 } else { self.tries + 1 };
        self.until = (!took).then(|| Instant::now() + AGAIN * (1 << self.tries.saturating_sub(2).min(6)));
        self.of = of;
    }
}

#[derive(Clone, Copy)]
pub(super) enum Kept {
    Batch,
    Late,
    Change,
}

/// When copies were last asked for, and how often in a row nothing came.
#[derive(Default)]
pub(super) struct Wanted {
    asked: Option<Instant>,
    tries: usize,
    /// The copies asked for, and how often in a row nobody had them.
    of: Vec<(String, String)>,
    vain: usize,
    last: Option<Instant>,
}

impl Fleet {
    /// Whether the main can be asked for this now.
    pub(super) fn may_ask(&self, setup: &Current, what: Kept) -> bool {
        let view = self.peers.view();
        let there = setup.main_here || view.relay_connected && self.main(setup).is_ok_and(|main| !view.standing(main.key, self.peers.now()).away());
        self.vain[what as usize].lock().is_ok_and(|mut vain| {
            if !there {
                *vain = Vain::default();
            }
            there && vain.may((setup.epoch, view.relay_connected))
        })
    }

    /// Another computer came, went or updated: what was refused or missing is asked for at once.
    pub(super) fn ask_anew(&self) {
        if let Ok(mut vain) = self.vain[Kept::Change as usize].lock() {
            *vain = Vain::default();
        }
        if let Ok(mut wanted) = self.wanted.lock() {
            wanted.vain = 0;
        }
    }

    /// Whether to ask for these copies once more. Where none of the computers that are there gave
    /// them after a few times, only once something changes, or now and then (one may be locked).
    pub(super) fn may_want(&self, wanted: &[(String, String)], hosts: usize) -> bool {
        self.wanted.lock().is_ok_and(|mut state| {
            if state.of != wanted {
                (state.of, state.vain) = (wanted.to_vec(), 0);
            }
            hosts > 0 && (state.vain < WANTED * hosts || state.last.is_none_or(|last| last.elapsed() >= SELDOM))
        })
    }

    pub(super) fn wanted_in_vain(&self) {
        if let Ok(mut state) = self.wanted.lock() {
            state.vain += 1;
            state.last = Some(Instant::now());
        }
    }

    pub(super) fn asked(&self, setup: &Current, what: Kept, took: bool) {
        if let Ok(mut vain) = self.vain[what as usize].lock() {
            vain.told((setup.epoch, self.peers.view().relay_connected), took);
        }
    }

    /// Whether this computer adds many items at once now.
    pub fn batches(&self) -> bool {
        self.current().is_some_and(|setup| self.beside_now(&setup))
    }

    /// Adds these items, each with who may use it: the reason for each that wasn't, by its place.
    /// Nothing is added where this fails.
    pub async fn add_many(&self, resident: &Arc<Resident>, by: String, given: Vec<(Map<String, Value>, Option<Vec<Choice>>)>) -> Result<Vec<Result<Item>>> {
        let _serial = self.serial.lock().await;
        let setup = self.current().ok_or_else(offline)?;
        let setup = self.prepare_catalogue(resident, &setup).await?;
        let (id, here, at) = (setup.id.clone(), self.here()?, self.standing(&setup)?);
        // (Names are checked as the main takes them.)
        let made: Vec<Result<Proposal>> = blocking(resident, move |vault| {
            let list = Catalogue::default();
            Ok(given.into_iter().map(|(given, chosen)| {
                let mut proposal = vault.prepare_fleet_edit(&id, &here, &list, by.clone(), Edit::Add(given, chosen))?;
                proposal.at = at;
                Ok(proposal)
            }).collect())
        }).await?;
        let mut results: Vec<Option<Result<String>>> = Vec::with_capacity(made.len());
        let (mut proposals, mut places) = (Vec::new(), Vec::new());
        for made in made {
            match made {
                Ok(proposal) => {
                    places.push(results.len());
                    results.push(Some(Ok(proposal.id.clone())));
                    proposals.push(proposal);
                }
                Err(error) => results.push(Some(Err(error))),
            }
        }
        for (n, why) in self.put_forward_many(resident, &setup, proposals).await? {
            if let Some(place) = places.get(n) {
                results[*place] = Some(Err(Error::refused(409, why)));
            }
        }
        resident.vault_changed();
        let catalogue = self.current().ok_or_else(offline)?.catalogue()?;
        let known = catalogue.by_id();
        Ok(results.into_iter().flatten().map(|result| {
            result.and_then(|id| known.get(id.as_str()).map(|item| (*item).clone()).ok_or_else(accepted_pending))
        }).collect())
    }

    /// Has the list take this computer's items from before it had it, many at once. One whose ID the
    /// list has already goes by itself, as one that can't be read here does.
    pub(super) async fn bring_over(&self, resident: &Arc<Resident>, setup: &Current, kept: &[Item]) -> Result<bool> {
        let catalogue = setup.catalogue()?;
        let known = catalogue.by_id();
        let legacy: Vec<Item> = kept.iter().filter(|item| needs_import(item, &setup.id) && !known.contains_key(item.id.as_str())).take(ITEMS).cloned().collect();
        if legacy.len() < 2 {
            return Ok(false);
        }
        // (One the person removed from the setup has another ID there: by itself, too.)
        let legacy = match setup.list {
            Some(_) => self.on_list(move |list| Ok((legacy.into_iter().map(|item| Ok((!list.removed(&item.id)?).then_some(item))).filter_map(Result::transpose).collect::<Result<Vec<_>>>()?, false))).await?,
            None => legacy,
        };
        let (id, here, at) = (setup.id.clone(), self.here()?, self.standing(setup)?);
        let proposals = blocking(resident, move |vault| {
            Ok(vault.prepare_fleet_migrations(&id, &here, legacy, BYTES)?.into_iter().map(|proposal| Proposal { at, ..proposal }).collect::<Vec<_>>())
        }).await?;
        let count = proposals.len();
        let refused = self.put_forward_many(resident, setup, proposals).await?;
        match refused.first() {
            // (What was taken is brought over; the rest is asked for again, by itself.)
            Some((_, why)) if refused.len() == count => Err(Error::refused(409, why.clone())),
            _ => Ok(count > 0),
        }
    }

    /// Has the main take new items of this computer's, and keeps those it took. Their only copy is
    /// kept until then, whatever stops this.
    async fn put_forward_many(&self, resident: &Arc<Resident>, setup: &Current, proposals: Vec<Proposal>) -> Result<Vec<(usize, String)>> {
        if proposals.is_empty() {
            return Ok(Vec::new());
        }
        let here = self.here()?;
        if setup.main_here {
            return self.decide_many(resident, &here, &setup.id, proposals, true).await;
        }
        let name = token()?;
        let name_ = name.clone();
        let (Batch { proposals, .. }, ()) = lend(resident, Batch { mine: true, proposals }, move |vault, batch| vault.keep_batch(&name_, batch)).await.map_err(not_kept)?;
        let refused = match self.ask_many(setup, &proposals).await {
            Err(error) if error.status != 503 => {
                blocking(resident, move |vault| vault.drop_batch(&name)).await?;
                return Err(error);
            }
            // (It's kept, and goes to the main again by itself.)
            asked => asked.map_err(kept_for_later)?,
        };
        let no: BTreeSet<usize> = refused.iter().map(|(n, _)| *n).collect();
        let taken: Vec<_> = proposals.into_iter().enumerate().filter(|(n, _)| !no.contains(n)).map(|(_, proposal)| proposal).collect();
        if let Some(last) = taken.last() {
            self.await_accept(last).await?;
        }
        self.settle_many(resident, name, taken, true).await?;
        Ok(refused)
    }

    async fn ask_many(&self, setup: &Current, proposals: &[Proposal]) -> Result<Vec<(usize, String)>> {
        let revision = token()?;
        let proposals = proposals.iter().map(Proposal::for_peer).collect::<Result<Vec<_>>>()?;
        let message = json!({ "kind": "proposeMany", "setup": setup.id, "revision": revision, "proposals": proposals });
        let main = self.main(setup)?;
        let (key, mut peers) = (main.key, self.peers.clone());
        let gone = async {
            loop {
                let view = peers.view();
                if !view.relay_connected || view.standing(key, self.peers.now()).away() || peers.changed().await.is_err() {
                    return;
                }
            }
        };
        let words = tokio::select! {
            words = self.answered(main, &revision, &message, DECIDED) => words?,
            () = gone => return Err(offline()),
        };
        serde_json::from_str(&words).map_err(|_| invalid())
    }

    /// Has the main take items whose values are kept here as they are: a batch, or the Vault's own.
    pub(super) async fn put_kept(&self, resident: &Arc<Resident>, setup: &Current, proposals: Vec<Proposal>) -> Result<Vec<(usize, String)>> {
        if setup.main_here {
            return self.decide_many(resident, &self.here()?, &setup.id, proposals, false).await;
        }
        self.ask_many(setup, &proposals).await
    }

    /// The main takes new items, all in one change: the reason for each it doesn't. `keep`: this
    /// computer hasn't their values yet.
    pub(super) async fn decide_many(&self, resident: &Arc<Resident>, from: &str, setup: &str, mut proposals: Vec<Proposal>, keep: bool) -> Result<Vec<(usize, String)>> {
        let setup = self.current().filter(|current| current.main_here && current.id == setup && self.beside_now(current)).ok_or_else(offline)?;
        self.capable_setup(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        blocking(resident, |vault| vault.check_fleet_health()).await?;
        let here = self.here()?;
        let known = setup.catalogue()?;
        let (catalogue, refused, touched) = in_place(|| {
            let mut draft = Draft::of((*known).clone());
            let (mut refused, mut touched) = (Vec::new(), BTreeSet::new());
            for (n, proposal) in proposals.iter_mut().enumerate() {
                // (Only new ones, each once: a change of an item goes by itself.)
                let listed = draft.item(&proposal.id);
                if !touched.contains(&proposal.id) && proposal.item.is_some() && listed.is_some_and(|item| item.revision.as_deref() == Some(&proposal.revision)) {
                    continue;
                }
                let fresh = proposal.sender == from && proposal.item.is_some() && proposal.before.is_none() && listed.is_none();
                let taken = if fresh { self.admit(&setup, &mut draft, from, &here, proposal) } else { Err(conflict()) };
                match taken {
                    Ok(()) => drop(touched.insert(proposal.id.clone())),
                    Err(error) => refused.push((n, error.to_string())),
                }
            }
            (draft.catalogue, refused, touched)
        });
        if touched.is_empty() {
            return Ok(refused);
        }
        if !keep {
            self.save(&setup, from, &catalogue, touched).await?;
            resident.vault_changed();
            return Ok(refused);
        }
        let proposals: Vec<Proposal> = proposals.into_iter()
            .filter(|proposal| touched.contains(&proposal.id) && (from == here || proposal.item.as_ref().is_some_and(|item| item.only_on_computer.is_none())))
            .map(Proposal::for_publication).collect();
        let name = token()?;
        let name_ = name.clone();
        let mine = from == here;
        let batch = Batch { mine, proposals };
        let (Batch { proposals: kept, .. }, ()) = lend(resident, batch, move |vault, batch| vault.keep_batch(&name_, batch)).await.map_err(not_kept)?;
        if let Err(mut error) = self.save(&setup, from, &catalogue, touched).await {
            // (The main is changing, or has no relay: the batch goes to the next one by itself.)
            if error.message == kuvo_setup::Error::Fenced.to_string() {
                error = Error::refused(503, error.message.clone());
            }
            if error.status != 503 {
                blocking(resident, move |vault| vault.drop_batch(&name)).await?;
            }
            return Err(error);
        }
        self.settle_many(resident, name, kept, mine).await.map_err(|_| accepted_pending())?;
        resident.vault_changed();
        Ok(refused)
    }

    /// Keeps those of a batch that the list took, all in one write, and lets go of the batch. One of
    /// this computer's own (`mine`) that isn't there any more, as the list went back, is kept here.
    async fn settle_many(&self, resident: &Arc<Resident>, name: String, batch: Vec<Proposal>, mine: bool) -> Result<()> {
        let catalogue = self.current().ok_or_else(offline)?.catalogue()?;
        let here = self.here()?;
        blocking(resident, move |vault| {
            let known = catalogue.by_id();
            let left: BTreeSet<String> = batch.iter().filter(|proposal| mine && !known.contains_key(proposal.id.as_str())).map(|proposal| proposal.id.clone()).collect();
            if !left.is_empty() {
                vault.keep_rest(&name, &left)?;
            }
            vault.settle_batch(&name, batch, &catalogue, &here)
        }).await
    }

    /// Batches for a setup this computer isn't in any more, or from before it came back to this one
    /// as another: their items are this computer's own again, and go to the setup it's in now as any
    /// of those do. (Another computer's are its own to keep.)
    pub(super) async fn keep_left(&self, resident: &Arc<Resident>, setup: &str) -> Result<()> {
        for name in blocking(resident, |vault| vault.batches()).await? {
            let (setup, here) = (setup.to_owned(), self.here()?);
            let left = blocking(resident, move |vault| {
                let Batch { mine, proposals } = match vault.batch(&name) {
                    Ok(batch) => batch,
                    Err(error) => {
                        eprintln!("Vault: kept changes can't be read, and stay where they are ({name}): {error}");
                        return Ok(false);
                    }
                };
                if !proposals.iter().any(|proposal| proposal.setup != setup || mine && proposal.sender != here) {
                    return Ok(false);
                }
                if mine {
                    vault.keep_rest(&name, &proposals.iter().map(|proposal| proposal.id.clone()).collect())?;
                }
                vault.drop_batch(&name).map(|()| true)
            }).await?;
            if left {
                resident.vault_changed();
            }
        }
        Ok(())
    }

    /// Batches that were stopped halfway: what the list has is kept, and the rest goes to the main
    /// again. A batch goes once each of its own items is in the list, was removed, or is kept here.
    pub(super) async fn recover_batches(&self, resident: &Arc<Resident>, setup: &Current) -> Result<bool> {
        let catalogue = setup.catalogue()?;
        let known = catalogue.by_id();
        let mut waits = false;
        for name in blocking(resident, |vault| vault.batches()).await? {
            let name_ = name.clone();
            // (`keep_left` said what's wrong with one that can't be read.)
            let Some(Batch { mine, proposals }) = blocking(resident, move |vault| Ok(vault.batch(&name_).ok())).await? else { continue };
            let gone = match setup.list.is_some() {
                true => {
                    let ids: Vec<String> = proposals.iter().map(|proposal| proposal.id.clone()).collect();
                    self.on_list(move |list| {
                        let mut gone = BTreeSet::new();
                        for id in ids {
                            if list.removed(&id)? {
                                gone.insert(id);
                            }
                        }
                        Ok((gone, false))
                    }).await?
                }
                false => BTreeSet::new(),
            };
            let (mut kept, mut left) = (Vec::new(), Vec::new());
            for proposal in proposals {
                match known.get(proposal.id.as_str()) {
                    Some(item) if item.revision.as_deref() == Some(&proposal.revision) => kept.push(proposal),
                    // (Another computer's: it has it, and asks again itself.)
                    None if mine && !gone.contains(&proposal.id) => left.push(proposal),
                    _ => {}
                }
            }
            if left.is_empty() {
                self.settle_many(resident, name, kept, mine).await?;
                resident.vault_changed();
                continue;
            }
            let ids: BTreeSet<String> = left.iter().map(|proposal| proposal.id.clone()).collect();
            if !self.may_ask(setup, Kept::Batch) {
                waits = true;
                continue;
            }
            let refused = self.put_kept(resident, setup, left).await;
            self.asked(setup, Kept::Batch, refused.is_ok());
            if refused?.len() < ids.len() {
                // (The list with the others is here, or on its way: they're settled the next time.)
                return Ok(true);
            }
            let name_ = name.clone();
            blocking(resident, move |vault| vault.keep_rest(&name_, &ids)).await?;
            self.settle_many(resident, name, kept, mine).await?;
            resident.vault_changed();
        }
        Ok(waits)
    }

    /// Asks one computer for these copies. The next one has its turn where nothing comes.
    pub(super) async fn want_many(&self, setup: &Current, mut wanted: Vec<(String, String)>) -> bool {
        let hosts = self.copy_hosts(setup);
        if !self.may_want(&wanted, hosts.len()) {
            return !hosts.is_empty();
        }
        let host = {
            let Ok(mut state) = self.wanted.lock() else { return false };
            if state.asked.is_some_and(|asked| asked.elapsed() < WAIT) {
                return true;
            }
            state.asked = Some(Instant::now());
            state.tries += 1;
            state.vain += 1;
            state.last = Some(Instant::now());
            hosts[(state.tries - 1) % hosts.len()].clone()
        };
        wanted.truncate(ITEMS);
        let _ = self.send(host, &json!({ "kind": "wantMany", "setup": setup.id, "items": wanted })).await;
        true
    }

    /// Gives a computer of the setup the copies it asked for that the list says it may have.
    pub(super) async fn give_many(&self, resident: &Arc<Resident>, host: Host, setup: &str, wanted: Vec<(String, String)>) {
        let Some(catalogue) = self.current().filter(|current| current.id == setup).and_then(|current| current.catalogue().ok()) else { return };
        let known = catalogue.by_id();
        let items: Vec<Item> = wanted.into_iter().take(ITEMS)
            .filter_map(|(id, revision)| known.get(id.as_str()).filter(|item| item.revision.as_ref() == Some(&revision) && item.only_on_computer.is_none()).map(|item| (*item).clone()))
            .collect();
        let mut items = std::collections::VecDeque::from(items);
        loop {
            let read = blocking(resident, move |vault| {
                let copies = vault.copies_of(&mut items, BYTES)?;
                Ok((copies, items))
            }).await;
            let Ok((copies, left)) = read else { return };
            let last = left.is_empty();
            let sent = self.send(host.clone(), &json!({ "kind": "copyMany", "setup": setup, "copies": copies, "last": last })).await;
            if last || sent.is_err() {
                return;
            }
            items = left;
        }
    }

    /// Keeps copies this computer asked for, as the list describes them.
    pub(super) async fn take_many(&self, resident: &Arc<Resident>, setup: &str, copies: Vec<Copied>, last: bool) {
        let Some(catalogue) = self.current().filter(|current| current.id == setup).and_then(|current| current.catalogue().ok()) else { return };
        let Ok(here) = self.here() else { return };
        let some = !copies.is_empty();
        let kept = blocking(resident, move |vault| {
            let known = catalogue.by_id();
            let copies = copies.into_iter().filter_map(|copy| {
                let item = known.get(copy.id.as_str()).filter(|item| item.revision.as_ref() == Some(&copy.revision) && item.only_on_computer.is_none())?;
                Some(((*item).clone(), copy.values))
            }).collect();
            vault.install_many(copies, &catalogue, Vec::new(), &BTreeSet::new(), &here)
        }).await;
        if let Ok(mut state) = self.wanted.lock() {
            // (More of it is coming; or it's the end of what this one had.)
            state.asked = (!last).then(Instant::now);
            if some && kept.is_ok() {
                state.tries = 0;
            } else if last {
                state.asked = Some(Instant::now());
            }
        }
        if let Err(error) = &kept {
            eprintln!("Vault: copies from another computer couldn't be kept: {error}");
        }
        if some {
            resident.vault_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_main_that_wont_have_it_is_asked_less_and_less_and_another_at_once() {
        let mut vain = Vain::default();
        assert!(vain.may((1, true)));
        for tries in 0..11u32 {
            vain.told((1, true), false);
            let left = vain.until.unwrap() - Instant::now();
            let wait = AGAIN * (1 << tries.saturating_sub(2).min(6));
            assert!(left <= wait && left > wait / 2, "{tries}: {left:?}");
            assert!(!vain.may((1, true)));
        }
        assert!(vain.may((2, true)) && vain.may((1, false)));
        vain.told((1, true), true);
        assert!(vain.may((1, true)));
    }
}
