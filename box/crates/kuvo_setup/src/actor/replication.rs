use std::{collections::HashMap, time::Duration};

use sha2::{Digest, Sha256};

use kuvo_peers::{copy_delta, relay};
use kuvo_wire::{
    documents::{self, Document, Kind},
    keys::{Host, decode_exact, encode},
    mail,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Lapsed, Owner, installer_pending, new_setup, put_back::{HandedBack, apart, forgets}};
use crate::{
    Error, checkpoint, document,
    lease::{self, Action},
    model::{
        Outcomes, Position, Role, Shared, SharedKind, membership, safe_token, validate_shared,
    },
    object,
};

const INVENTORY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(super) enum Tip { Offered, Requested }

pub(super) struct ToldTip {
    signature: String,
    sent: Instant,
    times: u32,
    requested: bool,
}

// Kept on the current position until a new tip replaces it, including across a
// restart between the relay granting the claim and this computer signing its tip.
pub(super) const ERASED: &str = "handoverErased";

impl Lapsed {
    fn observed(seen: &lease::Observation) -> Self {
        Self { setup: seen.setup.clone(), holder: seen.holder.clone(), term: seen.term, expires: seen.expires }
    }
}

// A report only suppresses an identical publication to its sender. It never
// authorizes a document or advances the setup. Expire reports if a member
// stops sending digests, e.g. after rolling back to an older release.
#[derive(Default)]
pub(super) struct HeldDocuments {
    received: Option<Instant>,
    // The exact signed bytes confirmed in the member's last inventory.
    replica: Option<Vec<u8>>,
    // One change from those bytes, small enough for one mail. Sending it
    // doesn't say which copy the member has on disk.
    pending_delta: Option<(Instant, Value)>,
    hashes: HashMap<Kind, [u8; 8]>,
    // An initial publication can race the lease and availability notices.
    // This is never a receipt. The next inventory supersedes it.
    pending: HashMap<(Kind, bool), (String, Instant)>,
    // An authenticated availability report predating Marketplace revisions.
    legacy_marketplace: Option<Instant>,
}

fn inventory_revision(have: &[document::DigestEntry]) -> String {
    encode(&Sha256::digest(serde_json::to_vec(have).expect("document inventory serializes")))
}

impl HeldDocuments {
    fn reported(&mut self, hashes: HashMap<Kind, [u8; 8]>) {
        self.pending.clear();
        self.received = Some(Instant::now());
        self.hashes = hashes;
        let change = self.pending_delta.take();
        let Some(old) = self.replica.take() else { return };
        let Some(hash) = self.hashes.get(&Kind::SetupShared) else { return };
        // A missed change leaves the old base usable. Only advance it if
        // the member actually reported the result. Otherwise repair as usual.
        self.replica = if Sha256::digest(&old)[..8] == hash[..] {
            Some(old)
        } else {
            change.and_then(|(_, delta)| copy_delta::apply(&old, delta))
                .filter(|bytes| Sha256::digest(bytes)[..8] == hash[..])
        };
    }

    fn needs_inline(&self) -> bool {
        self.legacy_marketplace.is_some_and(|at| at.elapsed() < Duration::from_secs(120))
    }

    fn recent(&self) -> bool {
        self.received.is_some_and(|at| at.elapsed() < Duration::from_secs(120))
    }

    fn contains(&self, kind: Kind, envelope: &documents::Envelope) -> bool {
        let Some(hash) = self.hashes.get(&kind) else { return false };
        // The digest in docs.have covers the original signed bytes (Document::digest).
        kuvo_wire::keys::decode(&envelope.d)
            .is_some_and(|bytes| Sha256::digest(bytes)[..8] == hash[..])
    }
}

pub(super) enum AuthoritySendError {
    UnknownPeer,
    Relay(relay::Error),
}

/// Where an entry comes among those of its kind. The Vault's list has a number of its own, which goes
/// on where its entry starts over: with a main that was away as it moved beside the setup.
pub(super) fn place(kind: SharedKind, entry: &crate::model::Entry) -> (Option<(u64, u64)>, u64) {
    let number = (kind == SharedKind::VaultList).then(|| Some((entry.value["at"][0].as_u64()?, entry.value["at"][1].as_u64()?))).flatten();
    (number, entry.sequence)
}

/// What the main's signed values come as.
#[derive(Deserialize)]
pub(super) struct Replica {
    pub id: String,
    pub epoch: u64,
    pub replica: Shared,
    #[serde(default)]
    pub outcomes: Outcomes,
}

/// How many of its last changes a signed copy names, and of each kind at least: many changes to one
/// say nothing about the others.
const OUTCOMES: usize = 256;
const OF_EACH_KIND: usize = 8;

fn last_outcomes(all: &Outcomes) -> Outcomes {
    let mut sorted: Vec<_> = all.iter().collect();
    sorted.sort_by_key(|(_, outcome)| std::cmp::Reverse(outcome.position()));
    let mut of_kind: HashMap<String, usize> = HashMap::new();
    let (first, rest): (Vec<_>, Vec<_>) = sorted.into_iter().partition(|(_, outcome)| {
        let count = of_kind.entry(outcome.kind().to_string()).or_default();
        *count += 1;
        *count <= OF_EACH_KIND
    });
    first.into_iter().chain(rest).take(OUTCOMES).map(|(operation, outcome)| (operation.clone(), outcome.clone())).collect()
}

/// The latest turn known of a main this computer can't place, in `run/link.json`, and how long that counts.
const LATER_MAIN: &str = "laterMain";
const LATER_MAIN_COUNTS: u64 = 30 * 24 * 60 * 60_000;

/// How long a computer that doesn't take the main's tip isn't sent it again, after so many times.
fn tip_again(times: u32) -> Duration {
    match times {
        0..=3 => Duration::ZERO,
        _ => Duration::from_secs(60 << (times - 3).min(9)),
    }
}

fn needs_invite_lease(invite: &crate::installer::Invitation, now: u64, left: &[String]) -> bool {
    invite.live(now)
        && !invite
            .claim
            .as_ref()
            .is_some_and(|claim| left.contains(&claim.key))
        && !["cancelled", "activated", "credentialsCompleted"]
            .iter()
            .any(|flag| invite.extra.get(*flag) == Some(&Value::Bool(true)))
}

impl Owner {
    /// Until when a code to add a computer runs, or the adding it was used for (`lease::wall`): the
    /// computer that has it writes to this one before it's one of the setup. A while longer, and
    /// for a cancelled one too: whoever still tries it is told so.
    pub(super) fn code_until(&self) -> Option<u64> {
        const AFTER: u64 = 5 * 60_000;
        let (now, left) = (lease::wall(), self.roster().map(|roster| roster.left).unwrap_or_default());
        self.link
            .installer_invites
            .values()
            .filter(|invite| {
                !invite.claim.as_ref().is_some_and(|claim| left.contains(&claim.key))
                    && !["activated", "credentialsCompleted"].iter().any(|flag| invite.extra.get(*flag) == Some(&Value::Bool(true)))
            })
            .map(|invite| invite.claim.as_ref().map_or(invite.expires, |claim| claim.until).saturating_add(AFTER))
            .filter(|until| *until > now)
            .max()
    }

    /// Tells the relay connection what it stays for. It knows by itself whom it lets write: the
    /// setup's other computers and older paired ones. What it can't know is here, and is all there
    /// is: whoever else can reach this computer through the relay was given a code by it, or is a
    /// computer that a removal is still to be told to or that may not know yet it's done with, or its
    /// old main that must hear it's done.
    pub(super) fn stay_connected(&self) {
        let Some(network) = &self.network else { return };
        let (told, awaited) = self.awaited();
        let stay = self.code_until().is_some()
            || told
            || self.unheard_until().is_some()
            || installer_pending(&self.link)
            || ["localUnlink", "setupMerge"].iter().any(|field| {
                self.link.extra.get(*field).is_some_and(|value| !value.is_null())
            });
        network.relay.stay(stay, awaited);
    }

    pub(super) fn relay_roster_dirty(&self) -> bool {
        self.roster()
            .is_ok_and(|roster| roster.boxes.len() == 1 && !roster.left.is_empty())
            && !self.lease.roster_current(&self.link)
    }

    pub(super) fn lease_needed(&self) -> bool {
        let (Ok(setup), Ok(own), Ok(roster)) = (self.link.setup(), self.own(), self.roster())
        else {
            return false;
        };
        self.link.relay.is_some()
            && !installer_pending(&self.link)
            && !self.link.disabled(&roster, &own.public)
            && !self.provisional(&own.public)
            && !self.lease.refused_for_good()
            && (setup.role == Role::Member
                || roster.boxes.len() > 1
                || self.relay_roster_dirty()
                || self
                    .link
                    .installer_invites
                    .values()
                    .any(|invite| needs_invite_lease(invite, lease::wall(), &roster.left)))
    }

    pub(super) async fn tick(&mut self) -> Result<(), Error> {
        self.tick_with(None).await
    }

    /// `vouched`: the lease by its main's word (`Client::vouch`), where the relay needn't be asked.
    pub(super) async fn tick_with(&mut self, vouched: Option<lease::Observation>) -> Result<(), Error> {
        if self.subagents_dirty && super::subagents::mirror(&self.files, &self.link).is_ok() {
            self.subagents_dirty = false;
            self.refresh();
        }
        if self.link.setup().is_ok_and(|setup| setup.role == Role::Primary)
            && self.link.value(SharedKind::SetupSubagents).is_none()
            && self.files.path(kuvo_store::subagents::IMPORT).is_file()
            && self.can_write().is_ok()
        {
            self.seed_subagents().await?;
        }
        if self.can_write().is_ok() {
            self.share_kept_marketplace().await?;
        }
        self.offer_subagent_import().await?;
        self.offer_instructions().await?;
        if !self.lease_needed() {
            self.primary_bot_tick().await;
            self.names_tick().await;
            if !self.subagents_dirty { self.next = None; }
            return Ok(());
        }
        // (Before the lease, which can take a while to hear back: a member's report goes as soon
        // as its copy of the reports allows.)
        self.primary_bot_tick().await;
        let observed = self.observe_lease(vouched).await;
        self.names_tick().await;
        observed
    }

    /// (Like Chief's, it never holds up the lease: a failure is retried next tick.)
    async fn names_tick(&mut self) {
        if let Err(error) = self.number_doubles().await {
            eprintln!("telling computers of one name apart: {error}");
        }
        if let Err(error) = self.end_unvouched_devices().await {
            eprintln!("ending the access of apps whose computer isn't here: {error}");
        }
    }

    /// (Chief's report and decision never hold up the lease: a failure is retried next tick.)
    pub(super) async fn primary_bot_tick(&mut self) {
        self.primary_bot_dirty = false;
        if let Err(error) = self.primary_bot_work().await {
            eprintln!("checking the setup's Chief: {error}");
        }
    }

    pub(super) async fn tick_for_add(&mut self) -> Result<(), Error> {
        self.observe_lease(None).await
    }

    pub(super) async fn announce_lease(&self) {
        let Some(seen) = &self.lease.seen else { return };
        let Ok(own) = self.own() else { return };
        let Ok(roster) = self.roster() else { return };
        let usage = super::analytics::place(&self.link);
        let library = self.link.marketplace_sequence();
        for peer in super::removal::untold::hosts(&self.link, &roster, &own.public) {
            // (One that's away asks the relay itself once it's back.)
            if self.handle.heard.get().is_some_and(|peers| peers.view().away(&peer.key)) {
                continue;
            }
            // Never a grant: it only shows a member that the main is still there.
            self.send_authority(
                &encode(&peer.key),
                json!({"kind":"lease-changed", "term":seen.term, "expires":seen.expires, "marketplaceSequence":library, "usage":usage}),
            )
            .await;
        }
    }

    async fn observe_lease(&mut self, vouched: Option<lease::Observation>) -> Result<(), Error> {
        let observed = self.read_lease(vouched).await;
        if observed.is_err() {
            // (No word now on who is main.)
            *self.handle.lease_holder.lock().unwrap() = None;
            *self.handle.main_lapsed_elsewhere.lock().unwrap() = None;
        }
        observed
    }

    pub(super) async fn rental_erased(&mut self, lease: Lapsed) -> Result<(), Error> {
        let setup = self.link.setup()?;
        if self.handle.main_lapsed_elsewhere().as_ref() != Some(&lease)
            || setup.position.id != lease.setup || setup.role != Role::Primary
            || setup.extra.get(ERASED) == Some(&json!(lease))
        {
            return Ok(());
        }
        let mut next = self.link.clone();
        next.setup.as_mut().ok_or(Error::Conflict)?.extra.insert(ERASED.into(), json!(lease));
        self.commit(next).await?;
        self.next = Some(Instant::now());
        Ok(())
    }

    async fn read_lease(&mut self, vouched: Option<lease::Observation>) -> Result<(), Error> {
        let Ok(setup) = self.link.setup().cloned() else {
            return Ok(());
        };
        let Some(own) = self.identity.as_ref() else {
            return Ok(());
        };
        if self.link.relay.is_none()
            || installer_pending(&self.link)
            || self.link.disabled(&self.roster()?, &own.public)
            || self.provisional(&own.public)
        {
            return Ok(());
        }
        let prior = self
            .lease
            .seen
            .as_ref()
            .map(|seen| (seen.term, seen.expires));
        let seen = self.lease.seen.as_ref();
        let renew =
            setup.role == Role::Primary && seen.is_some_and(|lease| lease.holder == own.public);
        let (action, term) = if renew {
            (Action::Renew, seen.unwrap().term)
        } else {
            (Action::Read, 0)
        };
        let by_word = vouched.is_some();
        let mut offer = None;
        let mut observation = match vouched {
            Some(lease) => Some((lease, 0)),
            None => {
                let retry = renew && self.lease.retry_floor(term);
                let tips = self.pending_tips.iter().filter_map(|doc| {
                    let cert = checkpoint::certificate(doc).ok()?;
                    (cert.setup.id == setup.position.id
                        && (cert.setup.epoch > setup.position.epoch || retry && cert.setup.epoch == setup.position.epoch)
                        && cert.setup.primary != own.public && self.vouched_tip(doc, &cert).ok()?)
                        .then(|| (cert.setup.primary, encode(&doc.origin), cert.relay_term))
                });
                let recovery = if retry {
                    // Recheck membership before carrying a still-needed floor
                    // on the first renewal after switching relays.
                    tips.map(|(_, _, turn)| turn).filter(|turn| *turn >= term && *turn < documents::MAX_SEQUENCE - 1)
                        .max().map_or(lease::Recovery::None, |turn| lease::Recovery::Raise(turn + 1))
                } else {
                    lease::Recovery::Follow(tips.collect())
                };
                let read = self.lease.ask_lease(&self.files, &self.link, own, action, term, None, recovery);
                match read.await {
                    Ok(lease::Check::Observed(value)) => value,
                    Ok(lease::Check::OfferSavedTurn(term)) => {
                        offer = Some(term);
                        None
                    }
                    Err(Error::Conflict) => {
                        if let Some(wait) = self.lease.retry_after_conflict() {
                            self.next = Some(Instant::now() + wait);
                        }
                        return Err(Error::Conflict);
                    }
                    Err(error) if lease::refused(&error) => {
                        // (It may have been removed while it was off.)
                        self.next = self.lease.after_refusal().map(|wait| Instant::now() + wait);
                        self.take_left_removal().await?;
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        if setup.role == Role::Primary {
            match observation.as_ref() {
                None if self.lease.seen.is_none() => {
                    observation = self
                        .lease
                        .request(&self.files, &self.link, own, Action::Claim, 0, None)
                        .await?
                }
                Some((l, _)) if l.holder == own.public && !renew && !lease::Client::expired(l) => {
                    observation = self
                        .lease
                        .request(&self.files, &self.link, own, Action::Renew, l.term, None)
                        .await?;
                }
                _ => {}
            }
        }
        let erased = setup.extra.get(ERASED).and_then(|value| Lapsed::deserialize(value).ok())
            .filter(|left| setup.role == Role::Primary && left.setup == setup.position.id);
        let recovering = |seen: &lease::Observation| {
            erased.as_ref().is_some_and(|left| *left == Lapsed::observed(seen))
                && checkpoint::vouched(&self.link, &seen.holder, &seen.sign, &[]).unwrap_or(false)
                && !self.went_on_without_us()
        };
        let takeover = match observation.as_ref() {
            Some((seen, 0)) if lease::Client::expired(seen)
                && (setup.role == Role::Member || seen.holder == own.public || self.led_by_removed().is_some() || !by_word && recovering(seen))
                => Some((Action::Claim, seen.term)),
            // A signed renewal above the restored term is a claim. Apply
            // the same takeover rules before making either request.
            _ => offer.map(|term| (Action::Renew, term)),
        };
        if let Some((action, term)) = takeover
            && self.link.value(SharedKind::SetupDeparture).is_none()
            && !self.link.extra.contains_key("setupMerge")
            && !(setup.role == Role::Member && self.went_on_without_us())
        {
            // Prefer a member with the complete library, but the missing
            // files may be on the very computer whose lease just expired.
            // (One that followed the removed computer has what was saved since: it goes first.)
            let after_others = self.led_by_removed().is_some() && self.roster()?.boxes.len() > 1;
            let grace = if setup.role == Role::Member || after_others {
                self.lease.skill_grace(term)
            } else {
                Duration::ZERO
            };
            if grace.is_zero()
                || !after_others && tokio::time::timeout(grace, self.marketplace_can_lead()).await.unwrap_or(true)
            {
                let claim = self.lease.request(&self.files, &self.link, own, action, term, None).await;
                // A lost answer may hide a live grant. Keep the short
                // retry unless the relay actually gave us a lower turn.
                if matches!(claim, Err(Error::Conflict)) && let Some(wait) = self.lease.retry_after_conflict() {
                    self.next = Some(Instant::now() + wait);
                }
                observation = claim?;
            }
        }
        if offer.is_some() && observation.is_none() {
            self.next = Some(Instant::now() + self.lease.retry_blocked_offer());
            return Err(Error::Conflict);
        }
        // A claim may have succeeded just before a restart. Finish it only
        // on a fresh grant here, with the same single step as any takeover.
        if (setup.role == Role::Member || !by_word && erased.is_some())
            && self.lease.can_promote(own)
            && self.link.value(SharedKind::SetupDeparture).is_none()
            && !self.link.extra.contains_key("setupMerge")
            && !self.provisional(&own.public)
        {
            self.promote().await?;
        }

        self.try_pending_tips().await;
        let setup = self.link.setup()?;
        // Ask a stopped main to hand over what it wrote while this one was away.
        let own_key = self.identity.as_ref().map(|own| own.public.as_str());
        // (Told on only for a computer the setup itself names.)
        let named = observation.as_ref()
            .filter(|(seen, _)| checkpoint::vouched(&self.link, &seen.holder, &seen.sign, &[]).unwrap_or(false));
        let lapsed = named
            .filter(|(seen, _)| {
                setup.role == Role::Primary
                    && Some(seen.holder.as_str()) != own_key
                    && lease::Client::expired(seen)
                    && setup.extra.get(ERASED) != Some(&json!(Lapsed::observed(seen)))
            })
            .map(|(seen, _)| Lapsed::observed(seen));
        *self.handle.main_lapsed_elsewhere.lock().unwrap() = lapsed;
        *self.handle.lease_holder.lock().unwrap() =
            named.map(|(seen, _)| self.lease.reading(seen));
        let in_charge = setup.role == Role::Primary && self.lease.holds(&self.link);
        let changed = self
            .lease
            .seen
            .as_ref()
            .map(|seen| (seen.term, seen.expires))
            != prior;
        let takeover_in = observation.as_ref().map_or(2000, |(_, wait)| *wait);
        self.next = if self.lease_needed() {
            let wait = if self.relay_roster_dirty() && (in_charge || self.led_by_removed().is_none()) {
                Duration::from_secs(2)
            } else {
                self.lease.next_observation(in_charge, takeover_in)
            };
            let left = self.roster()?.left;
            let invite_end = self
                .link
                .installer_invites
                .values()
                .filter(|invite| needs_invite_lease(invite, lease::wall(), &left))
                .map(|invite| {
                    invite
                        .claim
                        .as_ref()
                        .map_or(invite.expires, |claim| claim.until)
                })
                .min();
            Some(
                Instant::now()
                    + invite_end.map_or(wait, |at| {
                        wait.min(Duration::from_millis(
                            at.saturating_sub(lease::wall()).max(1),
                        ))
                    }),
            )
        } else {
            None
        };
        if changed && in_charge {
            self.announce_lease().await;
        }

        if setup.role == Role::Primary && self.lease.holds(&self.link) {
            self.publish(false).await?;
        } else {
            let primary = setup.position.primary.clone();
            let wants_tip = !self.link.leadership.contains_key(&setup.position.epoch);
            if self.next_digest <= Instant::now() {
                self.next_digest = Instant::now() + INVENTORY_INTERVAL;
                self.publish(true).await?;
            }
            if !by_word || wants_tip {
                self.say_available(wants_tip).await;
            }
            if let Some(lease) = self
                .lease
                .seen
                .as_ref()
                .filter(|lease| lease.holder != primary)
            {
                self.send_authority(
                    &lease.holder,
                    // (Its tip, asked for: it may lead by the very number the one here has, and
                    // takes this computer to have it then.)
                    json!({"kind": "relay-leadership", "term": lease.term, "wantsTip": true}),
                )
                .await;
            }
        }
        self.unlink_previous_main().await
    }

    /// Asks the main for what this member lacks.
    pub(super) async fn say_available(&self, wants_tip: bool) {
        let Ok(setup) = self.link.setup() else { return };
        self.send_authority(
            &setup.position.primary,
            json!({
                "kind": "available", "wantsTip": wants_tip,
                "marketplaceSequence": self.link.marketplace_reported(), "largeSkills": true, "skillFiles": true,
            }),
        )
        .await;
    }

    pub(super) fn provisional(&self, key: &str) -> bool {
        provisional_in(&self.link, key)
    }

    async fn promote(&mut self) -> Result<(), Error> {
        let next = self.link.setup()?.position.epoch + 1;
        self.lead_as(next).await
    }

    /// A setup number counts signed checkpoints. A lease term counts relay
    /// grants and can start over. Neither bounds the other. Only the holder
    /// can pass a competing checkpoint, including one received before the grant.
    async fn follow_or_pass(&mut self, doc: &Document, cert: &checkpoint::Certificate) -> Result<(), Error> {
        let position = &self.link.setup()?.position;
        if cert.setup.id != position.id || cert.setup.epoch < position.epoch {
            return Ok(());
        }
        if cert.setup.epoch == position.epoch && self.link.leadership.contains_key(&position.epoch)
            && (cert.setup.primary == position.primary || cert.relay_term < self.followed_term())
        {
            return Ok(());
        }
        if cert.setup.primary != position.primary && self.can_write().is_ok()
            && let Some(own) = self.identity.as_ref()
            && self.lease.can_promote(own)
            && self.vouched_tip(doc, cert)?
        {
            if cert.setup.epoch >= documents::MAX_SEQUENCE - 1 { return Err(Error::Conflict); }
            self.lease.renew_past(&self.files, &self.link, own, cert.relay_term).await?;
            return self.lead_as(cert.setup.epoch + 1).await;
        }
        self.take_tip(doc.clone()).await
    }

    async fn lead_as(&mut self, epoch: u64) -> Result<(), Error> {
        // A granted lease already excludes other candidates. Even after
        // a restart or transfer we must honour it and continue renewal.
        let old = &self.link.setup()?.position;
        let own = self.own()?;
        let term = self.lease.seen.as_ref().ok_or(Error::Conflict)?.term;
        let position = Position {
            id: old.id.clone(),
            epoch,
            primary: own.public.clone(),
        };
        let doc = checkpoint::build(
            &self.files,
            own,
            position,
            Some(old.primary.clone()),
            term,
            &self.link,
        )?;
        self.take_tip(doc).await?;
        self.publish(true).await
    }

    /// Whether the setup itself vouches for the main this certificate names (`checkpoint::vouched`),
    /// by the list here or by what its checkpoint carries on.
    pub(super) fn vouched_tip(&self, doc: &Document, cert: &checkpoint::Certificate) -> Result<bool, Error> {
        // (Another main's list can have one that was removed: that one doesn't lead here for it.)
        if super::removal::untold::computer(&self.link, &cert.setup.primary) {
            return Ok(false);
        }
        let sign = encode(&doc.origin);
        if checkpoint::vouched(&self.link, &cert.setup.primary, &sign, &[])? {
            return Ok(true);
        }
        let manifest = match self.manifests.iter().find(|(hash, _)| hash == &cert.checkpoint) {
            Some((_, manifest)) => checkpoint::manifest(manifest)?,
            None => checkpoint::manifest(&checkpoint::read(&self.files, &cert.checkpoint)?)?,
        };
        checkpoint::vouched(&self.link, &cert.setup.primary, &sign, &manifest.introduced)
    }

    /// Whether a computer of this setup told of a later main that the lists here don't lead to. What's
    /// here is older then, so this one doesn't take over: the others would take its older values for
    /// the newest. (Not for good: they may never come back.)
    fn went_on_without_us(&self) -> bool {
        let Some(later) = self.link.extra.get(LATER_MAIN) else { return false };
        self.link.setup().is_ok_and(|setup| later["setup"] == setup.position.id.as_str())
            && later["term"].as_u64().is_some_and(|term| term > self.followed_term())
            && later["at"].as_u64().is_some_and(|at| lease::wall().saturating_sub(at) < LATER_MAIN_COUNTS)
    }

    /// Whose turn the main followed here has, as the relay counts them.
    pub(super) fn followed_term(&self) -> u64 {
        self.link.setup().ok().and_then(|setup| self.link.leadership.get(&setup.position.epoch))
            .and_then(|tip| checkpoint::certificate(&documents::verify(tip.clone()).ok()?).ok())
            .map_or(0, |cert| cert.relay_term)
    }

    /// Keeps that there's a later main this one can't place, over a restart too.
    async fn note_later_main(&mut self, from: &str, doc: &Document, cert: &checkpoint::Certificate) -> Result<(), Error> {
        if cert.relay_term <= self.followed_term()
            || !self.roster()?.boxes.iter().any(|peer| peer.key == from)
            || super::removal::untold::computer(&self.link, &cert.setup.primary)
            || matches!(self.vouched_tip(doc, cert), Ok(true))
            || self.went_on_without_us() && self.link.extra[LATER_MAIN]["term"].as_u64() >= Some(cert.relay_term)
        {
            return Ok(());
        }
        let mut next = self.link.clone();
        next.extra.insert(LATER_MAIN.into(), json!({"setup": cert.setup.id, "term": cert.relay_term, "at": lease::wall()}));
        self.commit(next).await
    }

    fn authorized_tip(
        &self,
        doc: &Document,
        cert: &checkpoint::Certificate,
    ) -> Result<bool, Error> {
        let setup = self.link.setup()?;
        if cert.setup.id != setup.position.id {
            return Ok(false);
        }
        if cert.setup == setup.position && !self.link.leadership.contains_key(&cert.setup.epoch) {
            return Ok(setup.sign == encode(&doc.origin)
                && setup.extra.get("leadershipHash").and_then(Value::as_str)
                    == Some(doc.digest().as_str()));
        }
        // (Its main leads by a later number, or by the same in a later turn. It still holds the
        // lease, under a later term once it had to claim it again after its own lapsed, as a
        // sandbox does that was stopped as main and woken: a computer that missed its tip takes it
        // then too. One that no longer holds the lease is refused. The relay says who holds it, and
        // no more: that it's a computer of this setup is for the setup's own lists to say.)
        Ok((cert.setup.epoch > setup.position.epoch || self.later_turn(cert)?)
            && self.lease.seen.as_ref().is_some_and(|lease| {
                lease.term >= cert.relay_term
                    && lease.holder == cert.setup.primary
                    && lease.sign == encode(&doc.origin)
            })
            && self.vouched_tip(doc, cert)?)
    }

    /// Whether this is another main with the number of the one here, whose turn came later: it took
    /// over without having heard of the one here. The relay counts each turn, so its number tells.
    fn later_turn(&self, cert: &checkpoint::Certificate) -> Result<bool, Error> {
        let position = &self.link.setup()?.position;
        if cert.setup.epoch != position.epoch || cert.setup.primary == position.primary {
            return Ok(false);
        }
        let Some(ours) = self.link.leadership.get(&position.epoch) else { return Ok(false) };
        let ours = checkpoint::certificate(&documents::verify(ours.clone())?)?;
        Ok(ours.setup == *position && cert.relay_term > ours.relay_term)
    }

    async fn take_tip(&mut self, doc: Document) -> Result<(), Error> {
        let cert = checkpoint::certificate(&doc)?;
        if !self.authorized_tip(&doc, &cert)? {
            return Err(Error::Conflict);
        }
        if let Some((_, manifest)) = self
            .manifests
            .iter()
            .find(|(hash, _)| hash == &cert.checkpoint)
        {
            if manifest.origin != doc.origin
                || manifest.n != doc.n
                || manifest.body.get("id")
                    != doc.body.get("setup").and_then(|setup| setup.get("id"))
            {
                return Err(Error::Invalid("checkpoint position"));
            }
            checkpoint::preserve(&self.files, manifest)?;
        }
        let (mut shared, outcomes) = checkpoint::resolve(&self.files, &doc, &cert)?;
        let own = self.own()?;
        let sign = encode(&doc.origin);
        let mut next = self.link.clone();
        if next.setup()?.position != cert.setup {
            let roster = membership(&shared, &cert.setup, &sign)?;
            let current = roster
                .boxes
                .iter()
                .any(|peer| peer.key == own.public && peer.sign.as_deref() == Some(&own.sign));
            if !current && !super::removal::retired_member(&roster, own) {
                return Err(Error::Conflict);
            }
            let role = if cert.setup.primary == own.public {
                Role::Primary
            } else {
                Role::Member
            };
            // A planned unlink may have been staged before a later save.
            // Taking over with an older copy must never wipe its source.
            if role == Role::Primary && next.extra.contains_key(super::handover::UNLINK_AFTER)
                && !self.marketplace_can_lead().await
            {
                next.extra.shift_remove(super::handover::UNLINK_AFTER);
            }
            next.setup = Some(new_setup(cert.setup.clone(), sign, role));
            if let Some(entry) = shared.get(&SharedKind::MarketplaceInstallations) {
                crate::marketplace_data::parse_installations(Some(&entry.value))
                    .map_err(|_| Error::Invalid("Marketplace checkpoint"))?;
            }
            let kept = self.link.take_marketplace(&mut shared, true);
            if !shared.contains_key(&SharedKind::MarketplaceInstallations)
                && let Some(ours) = self.link.shared.get(&SharedKind::MarketplaceInstallations)
            {
                shared.insert(SharedKind::MarketplaceInstallations, ours.clone());
            }
            // (One that was away as the Vault's list moved beside the setup leads without it.)
            if !shared.contains_key(&SharedKind::VaultList)
                && let Some(ours) = self.link.shared.get(&SharedKind::VaultList)
            {
                shared.insert(SharedKind::VaultList, ours.clone());
            }
            next.shared = shared;
            if let Some(kept) = kept {
                next.note_kept_skills(kept);
            }
            if role == Role::Primary
                && let Some(claim) = next
                    .extra
                    .get_mut("installerClaim")
                    .and_then(Value::as_object_mut)
                && claim.get("setup").and_then(Value::as_str) == Some(&cert.setup.id)
            {
                claim.insert("adopted".into(), json!(true));
            }
            for field in ["leadershipPending", "peerNames", "pairing", "appPairing", "marketplaceHead", super::vault_catalog::LATER] {
                next.extra.shift_remove(field);
            }
        } else {
            // On enrollment the signed roster can arrive before the tip. A replica
            // may already have advanced a value past this epoch's starting point.
            next.shared.merge_unknown(shared.unknown);
        }
        // (The main is followed also where these can't be read.)
        if let Err(error) = super::changed_alone::note(&self.files, &self.link, &mut next, &outcomes) {
            eprintln!("keeping what was changed here without the new main computer: {error}");
        }
        next.shared_outcomes.extend(outcomes);
        if next.extra.get(LATER_MAIN).is_some_and(|later| later["term"].as_u64() <= Some(cert.relay_term)) {
            next.extra.shift_remove(LATER_MAIN);
        }
        next.leadership.insert(doc.n, doc.envelope);
        super::removal::untold::note(&self.link, &mut next, &own.public)?;
        self.commit(next).await?;
        // (Asked of another main than before: at once.)
        self.untold = Default::default();
        self.changed_alone = Default::default();
        Ok(())
    }

    async fn try_pending_tips(&mut self) {
        let mut candidates = std::mem::take(&mut self.pending_tips);
        while let Some(doc) = candidates.pop_front() {
            if let Ok(cert) = checkpoint::certificate(&doc)
                && self.follow_or_pass(&doc, &cert).await.is_err()
            {
                self.pending_tips.push_back(doc);
            }
        }
    }

    pub(super) async fn receive(&mut self, event: &relay::RelayEvent) -> Result<(), Error> {
        // Any authenticated mail can be the first word from the main, even
        // if the message itself belongs to another part of Kuvo.
        if let relay::RelayEvent::Mail { key, .. } = event
            && self.edit_retry.waiting()
            && self.link.setup().is_ok_and(|setup| setup.position.primary == encode(key))
        {
            self.main_heard();
        }
        match event {
            relay::RelayEvent::Installer { from, key, payload } => {
                self.receive_installer(*from, *key, payload).await?;
            }
            relay::RelayEvent::Removal {
                from,
                hinted_key,
                envelope,
            } => {
                self.receive_unlink(*hinted_key, *from, envelope).await?;
            }
            // (Also at a wake: the relay connects anew then.)
            relay::RelayEvent::Disconnected(_) => self.unhear_usage(),
            // (A computer that was removed and hasn't heard, or not finished with it.)
            relay::RelayEvent::Back(_) => {
                self.tell_unlinks_back().await;
            }
            relay::RelayEvent::Connected(_) => {
                self.unhear_usage();
                self.tips_told.clear();
                for held in self.member_documents.values_mut() { held.pending.clear(); }
                if let Some(peers) = self.handle.heard.get() {
                    peers.confirm_documents(None);
                }
                self.next = Some(Instant::now());
                self.wake_edits();
                self.lease.ask_anew();
                if self.pending_unlinks() || self.link.extra.contains_key("localUnlink") {
                    self.tell_unlinks_now();
                    self.tell_unlinks().await;
                }
                // A socket opening tells us nothing about the remote disk.
                // Ask for inventories before sending checkpoints or replicas.
                if self.link.setup().is_ok_and(|setup| setup.role == Role::Primary) && self.identity.is_some() {
                    self.refresh_exports().await?;
                    for peer in super::removal::untold::hosts(&self.link, &self.roster()?, &self.own()?.public) {
                        self.send(&peer, json!({"docs":{"ask":true},"at":lease::wall()})).await;
                    }
                } else {
                    self.publish(true).await?;
                }
            }
            relay::RelayEvent::Mail { key, envelope, received, .. }
                if [
                    "docs",
                    "setupAuthority",
                    "scopedOfflineEdit",
                    "offlineEditReceipt",
                    "phoneSync",
                    "act",
                    "acted",
                    "scopedAct",
                    "usageAt",
                ]
                .iter()
                .any(|field| envelope.0.contains_key(*field)) =>
            {
                let from = encode(key);
                if !self.roster()?.boxes.iter().any(|peer| peer.key == from) || super::removal::untold::computer(&self.link, &from) {
                    return Ok(());
                }
                if let Some(docs) = envelope.0.get("docs") {
                    self.receive_docs(*key, &from, docs).await?;
                }
                if let Some(given) = envelope.0.get("phoneSync") {
                    self.phone_sync(&from, given).await?;
                }
                if let Some(given) = envelope.0.get("setupAuthority") {
                    self.receive_authority(&from, given, *received).await?;
                }
                if let Some(edit) = envelope
                    .0
                    .get("scopedOfflineEdit")
                    .filter(|_| !envelope.0.contains_key("offlineEdit"))
                {
                    self.receive_edit(&from, edit).await?;
                }
                if let Some(receipt) = envelope.0.get("offlineEditReceipt") {
                    self.receive_edit_receipt(&from, receipt)?;
                }
                if let Some(act) = envelope
                    .0
                    .get("act")
                    .filter(|act| act["area"] == "addComputer")
                {
                    self.receive_add_request(&from, act).await?;
                }
                let act = envelope.0.get("act");
                let scoped = envelope.0.get("scopedAct");
                // (A computer's own change: to the computers, or to the setup's values.)
                let own = |act: &&Value| matches!(act["area"].as_str(), Some("computers" | "analytics" | "instructions" | super::instructions::IMPORT | "queueUse" | "subagents"));
                if scoped.is_some() || act.is_some_and(|act| own(&act)) {
                    self.receive_forwarded_change(&from, act, scoped).await?;
                }
                if let Some(answer) = envelope.0.get("acted") {
                    self.receive_computer_answer(&from, answer).await;
                }
                if let Some(at) = envelope.0.get("usageAt") {
                    self.told_usage(&from, at[0].as_u64(), at[1].as_u64());
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn phone_sync(&mut self, from: &str, given: &Value) -> Result<(), Error> {
        let Some(id) = given
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| safe_token(id, 22, 43))
        else {
            return Ok(());
        };
        let setup = self.link.setup()?;
        if given.get("ack").and_then(Value::as_bool) == Some(true)
            || given.get("origin").and_then(Value::as_str) != Some(&setup.sign)
        {
            return Ok(());
        }
        let Some(peer) = self.host(from) else {
            return Ok(());
        };
        if setup.role == Role::Primary {
            self.refresh_exports().await?;
        }
        let find = |kind| {
            self.exports
                .iter()
                .find(|(entry, _)| *entry == kind)
                .and_then(|(_, envelope)| documents::verify(envelope.clone()).ok())
                .or_else(|| document::cached(&self.link, kind))
        };
        let (Some(phones), Some(peers)) = (find(Kind::Phones), find(Kind::Peers)) else {
            return Ok(());
        };
        let list = format!("{}:{}", phones.n, phones.digest());
        let roster = format!("{}:{}", peers.n, peers.digest());
        self.send_doc(&peer, peers.envelope).await;
        self.send_doc(&peer, phones.envelope).await;
        self.send(
            &peer,
            json!({"phoneSync":{"id":id,"list":list,"peers":roster,"ack":true},"at":lease::wall()}),
        )
        .await;
        Ok(())
    }

    async fn receive_docs(
        &mut self,
        key: [u8; 32],
        from: &str,
        value: &Value,
    ) -> Result<(), Error> {
        #[derive(Deserialize)]
        struct Given {
            #[serde(default)]
            give: Vec<documents::Envelope>,
            part: Option<documents::Part>,
            have: Option<Vec<document::DigestEntry>>,
            #[serde(rename = "replicaDelta")]
            replica_delta: Option<Value>,
            same: Option<String>,
            #[serde(default)]
            ask: bool,
            #[serde(default)]
            reply: bool,
        }
        let given: Given = serde_json::from_value(value.clone())
            .map_err(|_| Error::Invalid("setup documents mail"))?;
        if let Some(part) = given.part
            && let Some(doc) = self.parts.receive(key, part)?
        {
            self.take_doc(from, doc).await?;
        }
        for envelope in given.give.into_iter().take(64) {
            if let Ok(doc) = documents::verify(envelope)
                && let Err(error) = self.take_doc(from, doc).await
                && !matches!(
                    error,
                    Error::Conflict | Error::Version(_) | Error::Invalid(_)
                )
            {
                eprintln!("receiving setup document: {error}");
            }
        }
        if let Some(delta) = given.replica_delta
            && self.link.setup()?.position.primary == from
        {
            // Rebuild the original signed document. Neither a digest nor a
            // delta authorizes a change. The normal signature and replica
            // checks still apply before anything can be saved or forwarded.
            let doc = document::cached(&self.link, Kind::SetupShared)
                .and_then(|base| kuvo_wire::keys::decode(&base.envelope.d))
                .and_then(|bytes| copy_delta::apply(&bytes, delta["delta"].clone()))
                .and_then(|bytes| documents::verify(documents::Envelope {
                    d: encode(&bytes), s: delta["s"].as_str()?.to_owned(),
                }).ok())
                .filter(|doc| doc.kind == Kind::SetupShared);
            if let Some(doc) = doc {
                self.told_usage_in(from, &doc);
                self.take_replica(from, doc).await?;
            } else if let Some(peer) = self.host(from) {
                let have = document::header(&self.link, &self.exports);
                self.send(&peer, json!({"docs":{"have":have},"at":lease::wall()})).await;
            }
        }
        // (The main started again, or connected again: it may be put back, or newer, only now.)
        if (given.ask || given.have.is_some() && !given.reply) && self.link.setup()?.position.primary == from {
            self.handed_back = None;
        }
        if let Some(mut have) = given.have {
            have.truncate(512);
            // (It started again, connected again or has something else now, where it says so only then.)
            if !given.reply && self.knows_feature(&key, "line.activity-revisions")
                && self.tips_told.get(&key).is_some_and(|tip| tip.sent.elapsed() >= INVENTORY_INTERVAL)
            {
                self.tips_told.remove(&key);
            }
            self.receive_digest(from, &have, given.reply).await?;
            if !given.reply {
                let members = self.roster()?;
                self.inventories.retain(|key, _| {
                    let origin = encode(key);
                    members.boxes.iter().any(|peer| peer.key == origin)
                });
                self.inventories.insert(key, (inventory_revision(&have), have));
            }
        } else if let Some(revision) = given.same {
            if let Some((_, have)) = self.inventories.get(&key).filter(|(known, _)| known == &revision) {
                // Recompare even when the remote inventory is unchanged:
                // we may have learned a newer tip or missed a transfer.
                let have = have.clone();
                self.receive_digest(from, &have, false).await?;
            } else if let Some(peer) = self.host(from) {
                self.send(&peer, json!({"docs":{"ask":true},"at":lease::wall()})).await;
            }
        } else if given.ask && let Some(peer) = self.host(from) {
            let have = document::header(&self.link, &self.exports);
            self.send(&peer, json!({"docs":{"have":have},"at":lease::wall()})).await;
        }
        Ok(())
    }

    pub(super) async fn refresh_exports(&mut self) -> Result<(), Error> {
        if self.can_write().is_err() {
            self.exports.clear();
            return Ok(());
        }
        let mut next = self.link.clone();
        let (exports, changed) = document::published(&mut next, self.own()?)?;
        if changed {
            self.commit(next).await?;
        }
        self.exports = exports;
        Ok(())
    }

    pub(super) fn note_marketplace_reader(&mut self, key: [u8; 32], message: &Value) {
        if message["kind"] == "available" {
            let held = self.member_documents.entry(key).or_default();
            held.legacy_marketplace = message.get("marketplaceSequence").is_none().then(Instant::now);
        }
    }

    async fn receive_digest(
        &mut self,
        from: &str,
        given: &[document::DigestEntry],
        reply: bool,
    ) -> Result<(), Error> {
        let Some(peer) = self.host(from) else {
            return Ok(());
        };
        if self.can_write().is_ok() {
            let mut next = self.link.clone();
            if document::recover_count(&mut next, self.own()?, given)? {
                self.commit(next).await?;
                self.refresh_exports().await?;
            }
        }
        let setup = self.link.setup()?.clone();
        let remote = given.iter().find(|entry| entry.1 == Kind::Leadership);
        // A restored relay can be behind the grant saved here. Even if
        // that keeps us from accepting its reading, the current holder
        // needs our signed turn to pass it. The inventory grants nothing.
        let competing = setup.role == Role::Primary
            && remote.is_some_and(|entry| entry.2 == setup.position.epoch && entry.0 != setup.sign);
        let behind = remote.is_none_or(|entry| entry.2 < setup.position.epoch)
            || (!self.link.leadership.contains_key(&setup.position.epoch)
                && remote.is_some_and(|entry| entry.2 == setup.position.epoch));
        if competing && self.link.leadership.contains_key(&setup.position.epoch) {
            // Only the signer can pass our turn. Its members report the
            // same certificate but can't do anything with ours.
            let envelope = &self.link.leadership[&setup.position.epoch];
            if self.can_write().is_err()
                && !self.tips_told.get(&peer.key).is_some_and(|tip|
                    tip.signature == envelope.s && tip.sent.elapsed() < INVENTORY_INTERVAL)
                && self.roster()?.boxes.iter().any(|row| row.key == from
                    && row.sign.as_ref() == remote.map(|entry| &entry.0))
            {
                self.publish_document(&peer, Kind::Leadership, false, envelope.clone()).await;
            }
        } else if behind && self.link.leadership.contains_key(&setup.position.epoch) {
            if !self.send_tip(&peer, Tip::Offered).await? { return Ok(()); }
        } else if setup.role == Role::Primary {
            self.member_documents.retain(|_, held| {
                held.recent() || held.needs_inline()
                    || held.pending.values().any(|(_, sent)| sent.elapsed() < INVENTORY_INTERVAL)
            });
            let hashes = given.iter()
                .filter(|entry| entry.0 == setup.sign)
                .filter_map(|entry| Some((entry.1, decode_exact(&entry.3)?)))
                .collect();
            self.member_documents.entry(peer.key).or_default().reported(hashes);
            self.publish_to(peer.clone(), None, None).await?;
        }
        if setup.role == Role::Member {
            // A member cannot filter a signed body. Withhold a copy the main
            // would filter for this peer, or the two hashes keep alternating.
            // The main never accepts its own replica back. While it's
            // available, let it supply the recipient-specific signed copy
            // instead of racing it with every other member's older copy.
            let forward = from != setup.position.primary && !self.main_available();
            let cached = forward.then(|| document::cached(&self.link, Kind::SetupShared)).flatten().filter(|doc| {
                doc.body.get("replica").and_then(Value::as_object).is_some_and(|entries| {
                    entries.keys().all(|name| {
                        SharedKind::deserialize(Value::String(name.clone()))
                            .map_or(true, |kind| self.sends_kind_to(&peer, kind))
                    })
                })
            });
            for doc in document::stored(&self.link)
                .chain(cached)
                .filter(|doc| document::missing(given, doc))
            {
                self.send_doc(&peer, doc.envelope).await;
            }
        }
        let has_later_tip = remote.is_some_and(|entry| entry.2 > setup.position.epoch) && !self.went_on_without_us();
        let ours = document::header(&self.link, &self.exports);
        let has_newer_export = given.iter().any(|entry| {
            entry.0 == setup.sign
                && matches!(entry.1, Kind::Peers | Kind::Phones)
                && ours
                    .iter()
                    .find(|known| known.0 == entry.0 && known.1 == entry.1)
                    .is_none_or(|known| {
                        known.2 < entry.2 || (known.2 == entry.2 && known.3 > entry.3)
                    })
        });
        if !reply && (behind || has_later_tip || has_newer_export || (competing && self.can_write().is_ok())) {
            self.send(
                &peer,
                json!({
                    "docs": {"have": ours, "reply": true}, "at": lease::wall(),
                }),
            )
            .await;
        }
        Ok(())
    }

    pub(super) async fn take_doc(&mut self, from: &str, doc: Document) -> Result<(), Error> {
        match doc.kind {
            Kind::SetupShared => {
                self.told_usage_in(from, &doc);
                self.take_replica(from, doc).await
            }
            Kind::SetupCheckpoint => {
                let setup = self.link.setup()?;
                if doc.body.get("id").and_then(Value::as_str) != Some(&setup.position.id) {
                    return Ok(());
                }
                let hash = checkpoint::reference(&doc);
                if doc.body.get("archive").and_then(Value::as_bool) == Some(true) {
                    if let Some(epoch) = self.manifests.iter().find_map(|(_, manifest)| {
                        let manifest_info = checkpoint::manifest(manifest).ok()?;
                        manifest_info.archives.contains(&hash).then_some(manifest.n)
                    }) {
                        checkpoint::outcomes(&doc, &setup.position.id, epoch)?;
                        checkpoint::preserve(&self.files, &doc)?;
                    }
                } else if self.lease.seen.as_ref().is_some_and(|lease| {
                    // (As many as the one here: `later_turn` tells once its tip is here.)
                    lease.sign == encode(&doc.origin)
                        && (doc.n > setup.position.epoch || doc.n == setup.position.epoch && lease.sign != setup.sign)
                }) || (doc.n == setup.position.epoch
                    && setup.extra.contains_key("leadershipHash")
                    && encode(&doc.origin) == setup.sign)
                {
                    let manifest = checkpoint::manifest(&doc)?;
                    // (Nothing is kept for a main that nobody here vouches for.)
                    if encode(&doc.origin) != setup.sign
                        && let Some(lease) = &self.lease.seen
                        && !checkpoint::vouched(&self.link, &lease.holder, &lease.sign, &manifest.introduced)?
                    {
                        return Ok(());
                    }
                    if !self.manifests.iter().any(|(ref_hash, _)| ref_hash == &hash) {
                        if self.manifests.len() == 8 {
                            self.manifests.pop_front();
                        }
                        self.manifests.push_back((hash, doc));
                    }
                }
                self.try_pending_tips().await;
                Ok(())
            }
            Kind::Leadership => {
                let cert = checkpoint::certificate(&doc)?;
                // Check before retaining, following or passing a foreign
                // tip. Don't change what can be opened from local storage.
                if !lease::plausible_turn(cert.setup.epoch) || !lease::plausible_turn(cert.relay_term) {
                    return Err(Error::Invalid("leadership epoch or relay term"));
                }
                if self.follow_or_pass(&doc, &cert).await.is_ok() {
                    return Ok(());
                }
                self.note_later_main(from, &doc, &cert).await?;
                if !self.pending_tips.iter().any(|old| old.hash == doc.hash) {
                    if self.pending_tips.len() == 8 {
                        self.pending_tips.pop_front();
                    }
                    self.pending_tips.push_back(doc);
                    self.next = Some(Instant::now());
                }
                Ok(())
            }
            Kind::Peers | Kind::Phones => {
                if let Some(next) = document::take(&self.link, &doc)? {
                    let from_other = next.setup()?.role == Role::Member;
                    self.commit(next).await?;
                    if from_other {
                        let own = &self.own()?.public;
                        let signer = encode(&doc.origin);
                        for peer in self.roster()?.boxes.into_iter().filter(|peer| {
                            peer.key != *own
                                && peer.key != from
                                && !super::removal::untold::computer(&self.link, &peer.key)
                                && peer.sign.as_ref().is_some_and(|sign| *sign != signer)
                        }) {
                            if let Some(host) = Host::from_text(&peer.key, &peer.address) {
                                self.send_doc(&host, doc.envelope.clone()).await;
                            }
                        }
                    }
                }
                Ok(())
            }
            Kind::Personalities => Ok(()),
        }
    }

    async fn take_replica(&mut self, from: &str, doc: Document) -> Result<(), Error> {
        let setup = self.link.setup()?;
        if setup.sign != encode(&doc.origin) || setup.position.epoch != doc.n {
            return Ok(());
        }
        if setup.role != Role::Member {
            return self.take_back(doc).await;
        }
        let head = doc.body.get("marketplaceHead").and_then(Value::as_u64);
        let large_skills = document::carries_large_skills(&doc);
        let mut replica: Replica = serde_json::from_value(Value::Object(doc.body))
            .map_err(|_| Error::Invalid("setup replica"))?;
        if replica.id != setup.position.id || replica.epoch != setup.position.epoch {
            return Ok(());
        }
        validate_shared(&replica.replica)?;
        if let Some(entry) = replica.replica.get(&SharedKind::MarketplaceInstallations) {
            crate::marketplace_data::parse_installations(Some(&entry.value))
                .map_err(|_| Error::Invalid("Marketplace replica"))?;
        }
        membership(&replica.replica, &setup.position, &setup.sign)?;
        // A signed head means the inline copy is for forwarding to older
        // computers. Fetch and verify the whole library before switching here.
        if head.is_some() {
            replica.replica.remove(&SharedKind::MarketplaceInstallations);
        }
        // Settled apart: an older main's list can be behind or disagree for as long as it leads.
        let kept = self.link.take_marketplace(&mut replica.replica, false);
        if replica.replica.known.keys().any(|kind| !kind.published()) {
            return Ok(());
        }
        let known = || replica.replica.known.iter().filter(|(kind, _)| **kind != SharedKind::MarketplaceInstallations)
            .filter_map(|(kind, entry)| Some((*kind, self.link.shared.get(kind)?, entry)));
        if known().any(|(kind, old, entry)| {
            place(kind, old) > place(kind, entry) || (place(kind, old) == place(kind, entry) && old.value != entry.value)
                || kind == SharedKind::MembershipAndAccess && forgets(&old.value, &entry.value) && !self.handed_back.as_ref().is_some_and(HandedBack::in_vain)
        }) {
            return self.hand_back(from).await;
        }
        // (It went on from before the last change here, and further since. A main that doesn't take
        // that back is on an older version, and followed as before.)
        if document::cached(&self.link, Kind::SetupShared).is_some()
            && known().any(|(kind, old, entry)| old.sequence < entry.sequence && apart(&self.link.shared_outcomes, &replica.outcomes, kind, doc.n, old.sequence))
            && !self.handed_back.as_ref().is_some_and(HandedBack::in_vain)
        {
            return self.hand_back(from).await;
        }
        self.handed_back = None;
        let mut next = self.link.clone();
        let mut changed = false;
        if let Some(n) = head.filter(|n| *n > self.link.marketplace_reported().max(self.link.marketplace_head())) {
            let wanted = json!({"setup":setup.position.id,"epoch":setup.position.epoch,"n":n});
            next.extra.insert("marketplaceHead".into(), wanted);
            changed = true;
        }
        for (operation, outcome) in replica.outcomes.into_iter().take(256) {
            if safe_token(&operation, 22, 43)
                && outcome.valid_through(setup.position.epoch)
                && !next.shared_outcomes.contains_key(&operation)
            {
                next.shared_outcomes.insert(operation, outcome);
                changed = true;
            }
        }
        changed |= next.shared.merge_unknown(replica.replica.unknown);
        if kept.is_some()
            || replica.replica.known.iter().any(|(kind, entry)| {
                self.link
                    .shared
                    .get(kind)
                    .is_none_or(|old| place(*kind, old) < place(*kind, entry))
            })
        {
            next.shared.known.extend(replica.replica.known);
            changed = true;
        }
        if let Some(kept) = kept {
            next.note_kept_skills(kept);
        }
        // Kept to pass on while the main is away, so never one that only some can read. The
        // main sends the ordinary copy right after it (`publish_to`).
        let envelope = json!(doc.envelope);
        if !large_skills && next.extra.get("setupReplica") != Some(&envelope) {
            next.extra.insert("setupReplica".into(), envelope);
            changed = true;
        }
        if changed {
            self.commit(next).await?;
            if !large_skills { self.offer_inventory(false).await?; }
        }
        // (What was changed here without it can be told now, or is there.)
        if self.link.extra.contains_key(super::changed_alone::FIELD) {
            self.next_reports = Some(Instant::now());
        }
        Ok(())
    }

    /// Inventories can arrive before the announcement that tells us which
    /// signed values a peer understands, or before the relay reports the
    /// main away. Revisit the comparison when either fact changes.
    pub(super) async fn peers_changed(&mut self) -> Result<(), Error> {
        if self.link.setup().is_ok_and(|setup| setup.role == Role::Primary) {
            self.finish_started_rentals().await?;
        }
        // The main may have changed app access on its first lease, before
        // it could tell which signed settings each member understands.
        // Resume that publication once, through the usual inventory checks.
        if !self.awaiting_directory.is_empty() && let Some(peers) = self.handle.heard.get() {
            let view = peers.view();
            for (key, sequence) in std::mem::take(&mut self.awaiting_directory) {
                if !view.away(&key) && let Some(peer) = self.host(&encode(&key)) {
                    self.publish_to(peer, None, sequence).await?;
                }
            }
        }
        if !self.link.setup().is_ok_and(|setup| setup.role == Role::Member) {
            return Ok(());
        }
        // (What it brought as it joined waits to hear that the main takes it.)
        self.offer_subagent_import().await?;
        self.offer_instructions().await?;
        self.offer_inventory(true).await?;
        if !self.main_available() {
            for (key, (_, have)) in self.inventories.clone() {
                self.receive_digest(&encode(&key), &have, true).await?;
            }
        }
        Ok(())
    }

    pub(super) fn main_available(&self) -> bool {
        self.lease.holds(&self.link) && self.link.setup().ok()
            .and_then(|setup| self.host(&setup.position.primary))
            .is_some_and(|main| self.handle.heard.get().is_some_and(|peers| {
                let view = peers.view();
                !view.away(&main.key) && view.confirmed_announcement(&encode(&main.key)).is_some()
            }))
    }

    /// Report a changed inventory promptly to the main, which otherwise
    /// resends signed bodies on every lease. Keep comparisons between members
    /// periodic. Two valid replicas of the same settings can differ on the
    /// wire, and swapping them must never trigger another immediate exchange.
    pub(super) async fn offer_inventory(&self, periodic: bool) -> Result<(), Error> {
        if self.network.is_none() { return Ok(()); }
        let setup = self.link.setup()?;
        if setup.role != Role::Member {
            return Ok(());
        }
        let view = self.handle.heard.get().map(|peers| peers.view());
        let supports = |key: &[u8; 32]| view.as_ref().is_some_and(|view| view.supports_activity_revisions(key));
        let roster = self.roster()?;
        let own = &self.own()?.public;
        let hosts = super::removal::untold::hosts(&self.link, &roster, own);
        let negotiated = hosts.iter().any(|peer| supports(&peer.key));
        if !periodic && !negotiated { return Ok(()); }
        let have = document::header(&self.link, &self.exports);
        let changed = self.handle.heard.get().is_some_and(|peers| {
            let revision = (negotiated && !have.is_empty()).then(|| inventory_revision(&have));
            peers.confirm_documents(revision.clone()) != revision
        });
        for peer in hosts {
            if !periodic && encode(&peer.key) != setup.position.primary { continue; }
            let due = if supports(&peer.key) { changed } else { periodic };
            if due {
                self.send(&peer, json!({"docs":{"have":have},"at":lease::wall()})).await;
            }
        }
        Ok(())
    }

    pub(super) async fn publish(&mut self, tip: bool) -> Result<(), Error> {
        if self.network.is_none() || self.link.setup().is_err() || self.identity.is_none() {
            return Ok(());
        }
        self.refresh_exports().await?;
        let setup = self.link.setup()?;
        if setup.role == Role::Member {
            if tip { self.offer_inventory(true).await?; }
            return Ok(());
        }
        // We still have the old position. Only the current holder needs
        // our checkpoint, and only it can sign above the missed turn.
        if tip && let Some(grant) = self.lease.current()
            && let Some(holder) = grant.holder().filter(|key| *key != setup.position.primary)
            && let Some(peer) = self.host(holder)
        {
            self.send_tip(&peer, Tip::Offered).await?;
            return Ok(());
        }
        if let Some(peers) = self.handle.heard.get() {
            peers.confirm_documents(None);
        }
        let have = document::header(&self.link, &self.exports);
        let epoch = setup.position.epoch;
        let roster = self.roster()?;
        let own = self.own()?.public.clone();
        for peer in super::removal::untold::hosts(&self.link, &roster, &own) {
            if self.handle.heard.get().is_some_and(|peers| peers.view().away(&peer.key)) {
                continue;
            }
            if tip {
                self.send(&peer, json!({"docs": {"have": have}, "at": lease::wall()}))
                    .await;
            }
            let known_tip = self.member_documents.get(&peer.key).is_some_and(|held| {
                held.recent() && self.link.leadership.get(&epoch)
                    .is_some_and(|doc| held.contains(Kind::Leadership, doc))
            });
            self.publish_to(peer, (tip && !known_tip).then_some(Tip::Offered), None).await?;
        }
        Ok(())
    }

    // A new turn, the peer's inventory and its request can all trigger the
    // same packet. It may have discarded an offer before seeing the lease.
    // Honour its first explicit request even then. A send isn't a receipt.
    async fn send_tip(&mut self, peer: &Host, how: Tip) -> Result<bool, Error> {
        let epoch = self.link.setup()?.position.epoch;
        let Some(envelope) = self.link.leadership.get(&epoch) else { return Ok(false) };
        let requested = matches!(how, Tip::Requested);
        let last = self.tips_told.get(&peer.key).filter(|tip| tip.signature == envelope.s);
        if let Some(last) = last {
            let wait = if requested { INVENTORY_INTERVAL } else { INVENTORY_INTERVAL.max(tip_again(last.times)) };
            if (!requested || last.requested) && last.sent.elapsed() < wait { return Ok(false); }
        }
        let times = last.map_or(1, |last| last.times.saturating_add(1));
        for doc in checkpoint::packet(&self.files, envelope)? {
            if !self.send_doc(peer, doc).await { return Ok(false); }
        }
        let members = self.roster()?;
        self.tips_told.retain(|key, told| told.signature == envelope.s && members.boxes.iter().any(|each| each.key == encode(key)));
        self.tips_told.insert(peer.key, ToldTip { signature: envelope.s.clone(), sent: Instant::now(), times, requested });
        Ok(true)
    }

    pub(super) async fn publish_to(
        &mut self,
        peer: Host,
        tip: Option<Tip>,
        marketplace_sequence: Option<u64>,
    ) -> Result<(), Error> {
        if let Some(how) = tip { self.send_tip(&peer, how).await?; }
        let tip = tip.is_some();
        self.link.setup()?;
        if self.can_write().is_ok() {
            let held = self.member_documents.get(&peer.key).filter(|held| !tip && held.recent());
            // After a long absence or a restart, lease renewal and
            // availability can precede the first fresh inventory.
            if !tip && held.is_none() && self.knows_feature(&peer.key, "line.activity-revisions") {
                self.send(&peer, json!({"docs":{"ask":true},"at":lease::wall()})).await;
                return Ok(());
            }
            let exports: Vec<_> = self.exports.iter()
                .filter(|(kind, doc)| !held.is_some_and(|held| held.contains(*kind, doc)))
                .map(|(kind, doc)| (*kind, doc.clone())).collect();
            for (kind, export) in exports {
                self.publish_document(&peer, kind, false, export).await;
            }
            // The set of signed values depends on the reader's features.
            // Signing before the resident attaches its directory creates a
            // different (legacy) replica, even on a completely idle setup.
            // PeersHeard schedules publication as soon as the view is ready.
            if self.directory_expected && self.handle.heard.get().is_none() {
                let pending = self.awaiting_directory.entry(peer.key).or_default();
                *pending = marketplace_sequence.or(*pending);
                return Ok(());
            }
            // (Its Vault list is to be signed above one the others have: until then they'd take the list
            // here for what came after theirs, and nothing of theirs would be told again.)
            if super::vault_catalog::later(&self.link).is_some() {
                return Ok(());
            }
            let large = self.link.marketplace_copy_is_large(marketplace_sequence);
            let deltas = !large && self.knows_feature(&peer.key, copy_delta::FEATURE);
            let held = self.member_documents.get(&peer.key).filter(|held| !tip && held.recent());
            // Two edits against the same base can't both apply. The member's
            // report calls publish_to again with the latest saved settings.
            // Keep explicit library requests and older readers independent.
            if deltas && marketplace_sequence.is_none_or(|n| n >= self.link.marketplace_sequence())
                && let Some((sent, _)) = held.and_then(|held| held.pending_delta.as_ref())
                && self.knows_feature(&peer.key, "line.activity-revisions")
            {
                if sent.elapsed() >= INVENTORY_INTERVAL {
                    self.send(&peer, json!({"docs":{"ask":true},"at":lease::wall()})).await;
                }
                return Ok(());
            }
            let doc = self.signed_replica(&peer, marketplace_sequence)?;
            let mut confirmed = None;
            if !held.is_some_and(|held| held.contains(Kind::SetupShared, &doc)) {
                let patch = held.filter(|_| deltas).and_then(|held| held.replica.as_deref())
                    .and_then(|old| copy_delta::between(old, &kuvo_wire::keys::decode(&doc.d)?));
                if let Some(delta) = patch {
                    let mail = json!({"docs":{"replicaDelta":{"delta":delta,"s":doc.s}},"at":lease::wall()});
                    if self.send(&peer, mail).await && let Some(held) = self.member_documents.get_mut(&peer.key) {
                        held.pending_delta = Some((Instant::now(), delta));
                    }
                } else {
                    self.publish_document(&peer, Kind::SetupShared, large, doc).await;
                }
            } else if deltas && held.is_some_and(|held| held.replica.is_none()) {
                confirmed = kuvo_wire::keys::decode(&doc.d);
            }
            if large {
                // This one it can pass on to any computer while the main is away.
                let ordinary = self.signed_replica(&peer, None)?;
                if !self.member_documents.get(&peer.key).is_some_and(|held| !tip && held.recent() && held.contains(Kind::SetupShared, &ordinary)) {
                    self.publish_document(&peer, Kind::SetupShared, false, ordinary).await;
                }
            }
            if let Some(bytes) = confirmed && let Some(held) = self.member_documents.get_mut(&peer.key) {
                held.replica = Some(bytes);
            }
        }
        Ok(())
    }

    /// A successful send can stand in for another identical publication
    /// until the member's next report (at most one inventory interval).
    /// Keep both forms of a large Marketplace copy distinct.
    async fn publish_document(&mut self, peer: &Host, kind: Kind, large: bool, doc: documents::Envelope) {
        let slot = (kind, large);
        if self.member_documents.get(&peer.key).and_then(|held| held.pending.get(&slot))
            .is_some_and(|(signature, sent)| signature == &doc.s && sent.elapsed() < INVENTORY_INTERVAL)
        {
            return;
        }
        let signature = doc.s.clone();
        if self.send_doc(peer, doc).await {
            self.member_documents.entry(peer.key).or_default()
                .pending.insert(slot, (signature, Instant::now()));
        }
    }

    /// A released reader doesn't know how to fetch files. Only answer a
    /// positive revision report, never broadcast inline bytes on a lease.
    pub(super) async fn publish_inline(&self, peer: &Host, message: &Value) -> Result<(), Error> {
        let Some(n) = message["marketplaceSequence"].as_u64() else { return Ok(()) };
        let Some(entry) = self.link.shared.get(&SharedKind::MarketplaceInstallations) else { return Ok(()) };
        if n >= entry.sequence || !crate::marketplace_data::blobs::separate(&entry.value) || super::vault_catalog::later(&self.link).is_some() { return Ok(()); }
        let mut copy = entry.clone();
        copy.value = crate::marketplace_data::blobs::inline(self.files.root(), &entry.value, message["largeSkills"] == true)
            .map_err(|_| Error::Invalid("Marketplace files"))?;
        let doc = self.replica_with(peer, Some(copy))?;
        self.send_doc(peer, doc).await;
        Ok(())
    }

    fn signed_replica(
        &self,
        peer: &Host,
        marketplace_sequence: Option<u64>,
    ) -> Result<documents::Envelope, Error> {
        let mut copy = self.link.marketplace_copy(marketplace_sequence);
        // Readers before marketplaceSequence never request a snapshot on
        // check-in. While one is present, every member needs a small signed
        // copy it can pass on if the main goes away, as for inline libraries.
        if copy.is_none()
            && self.member_documents.values().any(HeldDocuments::needs_inline)
            && let Some(entry) = self.link.shared.get(&SharedKind::MarketplaceInstallations)
            && crate::marketplace_data::blobs::separate(&entry.value)
            && let Ok(value) = crate::marketplace_data::blobs::inline(self.files.root(), &entry.value, false)
        {
            let legacy = crate::model::Entry { value, ..entry.clone() };
            if super::marketplace::fits_legacy(&legacy) {
                copy = Some(legacy);
            }
        }
        self.replica_with(peer, copy)
    }

    fn sends_kind_to(&self, peer: &Host, kind: SharedKind) -> bool {
        use kuvo_peers::setup_lists::{SETUP_CHOICES, SETUP_PRIMARY_BOT, SETUP_USAGE_NOTICES};
        let feature = match kind {
            SharedKind::VaultList => crate::VAULT_LIST_FEATURE,
            SharedKind::SetupAnalytics => crate::ANALYTICS_FEATURE,
            SharedKind::SetupInstructions => super::instructions::FEATURE,
            SharedKind::SetupQueueUse => super::queue_use::FEATURE,
            SharedKind::SetupUsageNotices => SETUP_USAGE_NOTICES,
            SharedKind::SetupChoices => SETUP_CHOICES,
            SharedKind::SetupSubagents => super::subagents::FEATURE,
            SharedKind::SetupPrimaryBot | SharedKind::SetupPrimaryBotReports => SETUP_PRIMARY_BOT,
            _ => return kind.published(),
        };
        self.knows_feature(&peer.key, feature)
    }

    fn replica_with(&self, peer: &Host, copy: Option<crate::model::Entry>) -> Result<documents::Envelope, Error> {
        let setup = self.link.setup()?;
        // Don't resend megabytes on each lease renewal. An updated member reports its revision
        // in "available" until it has the signed copy. Any other gets the list it can read, so
        // an older one that takes over starts from the current integrations and skills.
        let library = copy
            .map(|entry| (SharedKind::MarketplaceInstallations, entry));
        let known = self
            .link
            .shared
            .known
            .iter()
            .filter(|(kind, _)| **kind != SharedKind::MarketplaceInstallations && self.sends_kind_to(peer, **kind))
            .map(|(kind, value)| (*kind, value.clone()))
            .chain(library)
            .collect();
        let replica = Shared { known, unknown: self.link.shared.unknown.clone() };
        let outcomes = last_outcomes(&self.link.shared_outcomes);
        let mut body = json!({
            "id": setup.position.id, "epoch": setup.position.epoch,
            "relayTerm": self.lease.seen.as_ref().map(|lease| lease.term), "replica": replica, "outcomes": outcomes,
        });
        if let Some(entry) = self.link.shared.get(&SharedKind::MarketplaceInstallations)
            && crate::marketplace_data::blobs::separate(&entry.value) {
            body["marketplaceHead"] = json!(entry.sequence);
        }
        documents::sign_up_to(
            &self.own()?.seed,
            Kind::SetupShared,
            setup.position.epoch,
            object(body),
            self.link.room(),
        ).map_err(Into::into)
    }

    /// Answers whether all of it went out.
    pub(super) async fn send_doc(&self, peer: &Host, doc: documents::Envelope) -> bool {
        if doc.d.len() + doc.s.len() + 16 > 48_000 {
            let Ok(parts) = documents::split(&doc) else { return false };
            let mut sent = true;
            for part in parts {
                sent &= self.send(peer, json!({"docs": {"part": part}, "at": lease::wall()})).await;
            }
            sent
        } else {
            self.send(peer, json!({"docs": {"give": [doc]}, "at": lease::wall()})).await
        }
    }

    pub(super) async fn send(&self, peer: &Host, value: Value) -> bool {
        let Some(relay) = &self.network else {
            return false;
        };
        relay
            .sender
            .mail(peer.clone(), mail::Envelope(object(value)))
            .await
            .is_ok()
    }

    /// Whether a computer runs a release that reads the analytics switch: a released one drops
    /// a whole replica holding a kind it doesn't know, so it's sent one without it.
    pub(super) fn knows_analytics(&self, key: &[u8; 32]) -> bool {
        self.knows_feature(key, crate::ANALYTICS_FEATURE)
    }

    /// Whether a computer runs a release that answers `feature` (one that reads a newer shared
    /// kind: a released one drops a whole replica holding a kind it doesn't know).
    pub(super) fn knows_feature(&self, key: &[u8; 32], feature: &str) -> bool {
        self.handle
            .heard
            .get()
            .is_some_and(|peers| peers.view().advertises(key, feature))
    }

    /// Whether a computer was heard running a release that doesn't answer `feature` (one not
    /// heard from yet isn't counted as older).
    pub(super) fn lacks_feature(&self, key: &[u8; 32], feature: &str) -> bool {
        self.handle
            .heard
            .get()
            .is_some_and(|peers| peers.view().lacks(key, feature))
    }

    pub(super) fn host(&self, key: &str) -> Option<Host> {
        let peer = self
            .roster()
            .ok()?
            .boxes
            .into_iter()
            .find(|peer| peer.key == key && !super::removal::untold::computer(&self.link, key))?;
        Host::from_text(&peer.key, &peer.address)
    }

    pub(super) async fn send_authority(&self, to: &str, fields: Value) -> bool {
        self.deliver_authority(to, fields).await.is_ok()
    }

    pub(super) async fn deliver_authority(
        &self, to: &str, mut fields: Value,
    ) -> Result<(), AuthoritySendError> {
        let setup = self.link.setup().map_err(|_| AuthoritySendError::UnknownPeer)?;
        let peer = self.host(to).ok_or(AuthoritySendError::UnknownPeer)?;
        fields["id"] = json!(setup.position.id);
        fields["epoch"] = json!(setup.position.epoch);
        let network = self.network.as_ref()
            .ok_or(AuthoritySendError::Relay(relay::Error::Offline))?;
        network.sender.mail(
            peer, mail::Envelope(object(json!({"setupAuthority": fields, "at": lease::wall()}))),
        ).await.map_err(AuthoritySendError::Relay)
    }
}

/// A computer enrolled by an installer code whose recovery is still open.
pub(super) fn provisional_in(link: &crate::model::Link, key: &str) -> bool {
    [
        SharedKind::OwnershipAssignments,
        SharedKind::OwnershipRecovery,
    ]
    .iter()
    .any(|kind| {
        link.value(*kind)
            .and_then(|value| value.get("installer recovery"))
            .and_then(|rows| rows.get(key))
            .is_some()
    }) || link.member_list().is_ok_and(|members| {
        members
            .extra
            .get("installerRecoveries")
            .and_then(|rows| rows.get(key))
            .is_some()
    })
}

#[test]
fn a_computer_that_doesnt_take_the_mains_tip_is_told_of_it_less_and_less() {
    // It says every minute what it has.
    let (mut sent, mut last) = (0, 0);
    for minute in 0..24 * 60 {
        if sent == 0 || Duration::from_secs(60 * (minute - last)) >= tip_again(sent) {
            (sent, last) = (sent + 1, minute);
        }
    }
    assert_eq!(sent, 13);
}

#[cfg(test)]
impl Owner {
    async fn take_from_main(&mut self, doc: Document) -> Result<(), Error> {
        let main = self.link.setup()?.position.primary.clone();
        self.take_replica(&main, doc).await
    }
}

#[test]
fn only_the_copy_a_member_reports_can_be_the_base_for_its_next_change() {
    let copy = |n| serde_json::to_vec(&json!({"list": "unchanged".repeat(200), "choice": n})).unwrap();
    let (old, next, other) = (copy(1), copy(2), copy(3));
    for (reported, expected) in [(Some(&old), Some(&old)), (Some(&next), Some(&next)), (Some(&other), None), (None, None)] {
        let delta = copy_delta::between(&old, &next).unwrap();
        let mut held = HeldDocuments {
            replica: Some(old.clone()),
            pending_delta: Some((Instant::now(), delta)),
            ..Default::default()
        };
        let hashes = reported.map(|bytes| (Kind::SetupShared, Sha256::digest(bytes)[..8].try_into().unwrap()));
        held.reported(hashes.into_iter().collect());
        assert_eq!(held.replica.as_ref(), expected);
        assert!(held.pending_delta.is_none());
    }
}

#[test]
fn a_signed_copy_names_the_last_changes_of_every_kind() {
    let outcome = |kind: &str, sequence: u64| {
        let made = json!({"kind": kind, "epoch": 1, "sequence": sequence, "baseRevision": sequence - 1, "proposal": "p", "status": "committed", "offlineEdit": null});
        (format!("{kind:-<24}{sequence:04}"), serde_json::from_value(made).unwrap())
    };
    let all: Outcomes = (1..=600).map(|n| outcome("vaultList", n)).chain((1..=12).map(|n| outcome("setupInstructions", n))).collect();
    let named = last_outcomes(&all);
    let of = |kind: &str| named.keys().filter(|operation| operation.starts_with(kind)).count();
    assert_eq!((named.len(), of("setupInstructions"), of("vaultList")), (256, 8, 248));
    assert!(named.keys().any(|operation| operation.ends_with("0600")) && named.keys().any(|operation| operation.starts_with("setupInstructions") && operation.ends_with("0012")));
}

#[cfg(test)]
#[path = "marketplace_replication_tests.rs"]
pub(super) mod marketplace_replication_tests;

#[cfg(test)]
#[path = "lease_word_tests.rs"]
mod lease_word_tests;
#[cfg(test)]
#[path = "lease_connection_tests.rs"]
mod lease_connection_tests;

#[cfg(test)]
#[path = "older_computer_tests.rs"]
mod older_computer_tests;

#[cfg(test)]
#[path = "newer_computer_tests.rs"]
mod newer_computer_tests;
