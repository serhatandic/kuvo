//! A removal left with the relay, for a computer that's off and a main that says nothing more: one
//! that's alone keeps neither a lease nor a connection. It's left once, encrypted for that computer,
//! and holds for a year. The relay can only withhold it. Whether it's this setup's, and still so, is in
//! what the main signed (`make`, `read`).
use super::*;
use crate::{lease::{self, Left}, storage::Files};

/// How long a removal is told to its computer.
pub(super) const HOLDS: u64 = 365 * 24 * 60 * 60_000;
/// What this main has left with the relay, by computer, until that one is done with it.
const LEFT: &str = "removalsLeft";
/// How long this computer stays connected for one that answers what was left for it.
const DONE_WITHIN: Duration = Duration::from_secs(300);
/// How often this computer looks for a removal of its own as another says there's one, and for what
/// the computers it removed said as somebody looks at the list.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
const LIST_AGAIN: Duration = Duration::from_secs(60);

#[derive(Deserialize, PartialEq, Serialize)]
struct Kept {
    operation: String,
    wipe: bool,
    epoch: u64,
    until: u64,
}

fn kept(link: &Link, key: &str) -> Option<Kept> {
    serde_json::from_value(link.extra.get(LEFT)?.get(key)?.clone()).ok()
}

/// Whether nobody waits for this removal any more.
pub(super) fn over(link: &Link, record: &Removal, now: u64) -> bool {
    record.extra.get("at").and_then(Value::as_u64).is_some_and(|at| at.saturating_add(HOLDS) <= now)
        || kept(link, &record.peer.key).is_some_and(|kept| kept.until <= now)
}

/// Whether a removal by this main isn't with its computer or the relay yet: only this main can tell it.
pub(crate) fn untold(link: &Link) -> Option<String> {
    let setup = link.setup().ok()?;
    let now = lease::wall();
    let members = link.member_list().ok()?;
    // (One from before computers signed can't be left there.)
    let row = super::waiting_in(link, &members, now).into_iter()
        .find(|record| record.peer.sign.is_some() && !is_left(link, setup.position.epoch, record))?;
    Some(row.peer.name.clone())
}

/// Lets go of what it left with the relay: it stays there for whom it's for, as only the main of that setup
/// may take it back.
pub(crate) fn forget(link: &mut Link) {
    link.extra.shift_remove(LEFT);
}

fn is_left(link: &Link, epoch: u64, record: &Removal) -> bool {
    kept(link, &record.peer.key).is_some_and(|kept| {
        kept.operation == record.operation && kept.wipe == record.asks_erase() && kept.epoch == epoch
    })
}

/// Whether something left with the relay may have been answered there.
pub(crate) fn any(link: &Link) -> bool {
    link.extra.get(LEFT).and_then(Value::as_object).is_some_and(|rows| !rows.is_empty())
}

/// What a removed computer signs once it has done what was asked, or can't.
pub(crate) fn said(own: &Identity, setup: &str, operation: &str, review: Option<Value>) -> Result<documents::Envelope, Error> {
    let mut body = json!({
        "removal": if review.is_some() { "review" } else { "completed" },
        "setup": setup, "operation": operation, "source": own.public,
    });
    if let Some(review) = review {
        body["review"] = review;
    }
    Ok(documents::sign(&own.seed, Kind::SetupShared, 1, object(body))?)
}

fn make(files: &Files, link: &Link, own: &Identity, term: u64, record: &Removal, until: u64) -> Result<String, Error> {
    let setup = &link.setup()?.position;
    let main = link.member_list()?.boxes.into_iter().find(|peer| peer.key == own.public).ok_or(Error::Conflict)?;
    let to = record.host().ok_or(Error::Invalid("removed computer"))?;
    let sequence = link.shared.get(&SharedKind::MembershipAndAccess).map_or(0, |entry| entry.sequence);
    let doc = documents::sign(&own.seed, Kind::SetupShared, setup.epoch, object(json!({
        "removal": "left", "setup": setup.id, "key": record.peer.key, "operation": record.operation, "wipe": record.asks_erase(),
        "until": until, "term": term, "sequence": sequence,
        "primary": {"key": main.key, "address": main.address, "kind": main.kind, "name": main.name, "sign": main.sign},
    })))?;
    let mut lists = &checkpoint::way_here(files, own, link, &record.peer.key)[..];
    loop {
        let sealed = Envelope(object(json!({"left": doc, "introduced": lists}))).seal_removal(&own.key, &to.key).map_err(|_| Error::Invalid("removal mail"))?;
        match lists {
            // (Without the first ones it's still heard by one that knows a later main, or this one.)
            [_, later @ ..] if sealed.len() > lease::NOTE_BYTES => lists = later,
            _ => return Ok(encode(&sealed)),
        }
    }
}

/// A removal of this computer that its setup asked for.
pub(super) struct Accepted {
    pub position: Position,
    pub sign: String,
    pub operation: String,
    pub wipe: bool,
    pub primary: Peer,
    pub left: bool,
}

fn open(removal: &str, own: &Identity) -> Option<([u8; 32], Envelope)> {
    let sealed = kuvo_wire::keys::decode(removal)?;
    Envelope::open_removal(kuvo_wire::frames::read_frame(&sealed)?.2, &own.key)
}

/// What was left for this computer, where it's the setup's own word and the latest known here: from
/// the computer that leads it now or led it last, which this one's own lists vouch for.
/// `followed`: whose turn the main followed here has, as the relay counts them.
fn read(link: &Link, own: &Identity, followed: u64, left: &Left, now: u64) -> Option<Accepted> {
    let (sender, mail) = open(&left.removal, own)?;
    let doc = documents::verify(serde_json::from_value(mail.0.get("left")?.clone()).ok()?).ok()?;
    let lists: Vec<documents::Envelope> = serde_json::from_value(mail.0.get("introduced")?.clone()).ok()?;
    let body = &doc.body;
    let text = |field: &str| body.get(field).and_then(Value::as_str);
    let number = |field: &str| body.get(field).and_then(Value::as_u64);
    let primary: Peer = serde_json::from_value(body.get("primary")?.clone()).ok()?;
    let setup = link.setup().ok()?;
    let position = Position { id: setup.position.id.clone(), epoch: doc.n, primary: primary.key.clone() };
    let sign = encode(&doc.origin);
    let from_main = encode(&sender) == left.holder && primary.key == left.holder && sign == left.sign
        && primary.sign.as_deref() == Some(&sign) && primary.key != own.public
        && Host::from_text(&primary.key, &primary.address).is_some()
        && checkpoint::vouched(link, &primary.key, &sign, &lists).ok()?;
    let ours = doc.kind == Kind::SetupShared && text("removal") == Some("left")
        && text("setup") == Some(&position.id) && text("key") == Some(&own.public);
    // (Heard since from that very main: that this computer is in the setup.)
    let newer = setup.position == position
        && link.member_list().ok()?.boxes.iter().any(|peer| peer.key == own.public)
        && link.shared.get(&SharedKind::MembershipAndAccess).is_some_and(|entry| Some(entry.sequence) >= number("sequence"));
    let holds = number("until")? > now && (followed..=left.term).contains(&number("term")?) && !newer;
    (from_main && ours && holds).then_some(Accepted {
        position, sign, primary, left: true,
        operation: text("operation").filter(|op| safe_token(op, 22, 43))?.to_owned(),
        wipe: body.get("wipe")?.as_bool()?,
    })
}

/// Whether the setup's own record here says that `key` led it with this number: a member that never did
/// can say so of itself.
fn led(link: &Link, key: &str, sign: &str, epoch: u64) -> bool {
    let tip = |epoch: u64| {
        let doc = documents::verify(link.leadership.get(&epoch)?.clone()).ok()?;
        Some((encode(&doc.origin), checkpoint::certificate(&doc).ok()?))
    };
    tip(epoch).is_some_and(|(by, cert)| cert.setup.primary == key && by == sign)
        || tip(epoch + 1).is_some_and(|(_, cert)| cert.previous.as_deref() == Some(key))
}

impl Owner {
    /// Says a removal to the relay with this computer's renewal, which is due with it anyway, and
    /// whether the relay has it. (Where it hasn't, that goes again by itself.)
    pub(super) async fn relay_hears(&mut self, record: &Removal) -> bool {
        const WITHIN: Duration = Duration::from_secs(10);
        if self.link.relay.is_none() || record.delivered || self.is_left(record) || self.lease.roster_current(&self.link) {
            return true;
        }
        if let (Some(own), Some(term)) = (self.identity.as_ref(), self.lease.seen.as_ref().filter(|_| self.can_write().is_ok()).map(|seen| seen.term)) {
            let asked = self.lease.request(&self.files, &self.link, own, lease::Action::Renew, term, None);
            if let Ok(Err(error)) = tokio::time::timeout(WITHIN, asked).await {
                eprintln!("telling the relay of a removal: {error}");
            }
        }
        let heard = self.lease.roster_current(&self.link);
        let next = if heard {
            // (The others count from this renewal too, and none goes right after it.)
            self.announce_lease().await;
            self.lease.next_observation(true, 0)
        } else {
            Duration::from_secs(2)
        };
        self.next = Some(Instant::now() + next);
        heard
    }

    /// What's answered to a removal: never that it's done while the computer could still lead.
    pub(super) fn heard_reply(&self, record: &Removal, saved: Option<crate::Receipt>, heard: bool) -> Response {
        let mut reply = removal_reply(record, saved);
        if !heard {
            let names = crate::names::chosen(&self.link);
            let main = self.roster().ok().and_then(|roster| roster.boxes.into_iter().find(|peer| self.own().is_ok_and(|own| own.public == peer.key)))
                .map(|peer| crate::names::of(&names, &peer)).filter(|name| !name.is_empty());
            let gone = Some(record.peer.name.as_str()).filter(|name| !name.is_empty()).unwrap_or("that computer");
            reply.status = 202;
            reply.value["removal"]["state"] = json!("saving");
            reply.value["message"] = json!(format!(
                "Kuvo couldn’t confirm this online yet, so {gone} could still come back as the main computer. Keep {} on and connected: Kuvo tries again by itself.",
                main.as_deref().unwrap_or("your main computer"),
            ));
        }
        reply
    }

    /// The computer that leads now, where this main removed it: it was off then, and took over before the
    /// relay knew.
    pub(in crate::actor) fn led_by_removed(&self) -> Option<String> {
        let setup = self.link.setup().ok().filter(|setup| setup.role == Role::Primary)?;
        let seen = self.lease.seen.as_ref().filter(|seen| seen.setup == setup.position.id)?;
        removal_for(&self.roster().ok()?, &seen.holder).map(|record| record.peer.key)
    }

    /// Tells that one itself what the relay takes only from who leads. Less and less often: an earlier
    /// Kuvo doesn't take it.
    pub(super) async fn tell_removed_main(&self) -> Result<(), Error> {
        if self.unlink_tries > 0 && !self.unlink_tries.is_power_of_two() {
            return Ok(());
        }
        // (Also one given up as lost: it isn't erased then, and only lets go.)
        let Some(record) = self.led_by_removed().and_then(|leads| removal_for(&self.roster().ok()?, &leads)) else { return Ok(()) };
        let Some(host) = record.host().filter(|_| !record.delivered) else { return Ok(()) };
        let until = record.extra.get("at").and_then(Value::as_u64).unwrap_or_else(lease::wall) + HOLDS;
        let note = make(&self.files, &self.link, self.own()?, self.followed_term(), &record, until)?;
        self.send_removal(&host, json!({"note": note})).await;
        Ok(())
    }

    /// The main before this one removed this computer before it led. A removal always wins, whoever led
    /// since: one that's added again has other keys.
    pub(super) async fn take_removal_as_main(&mut self, sender: [u8; 32], note: &str) -> Result<(), Error> {
        let busy = ["localUnlink", "localWipe", "setupMerge"].iter().any(|field| self.link.extra.contains_key(*field));
        let holder = encode(&sender);
        let sign = self.roster()?.boxes.into_iter().find(|peer| peer.key == holder).and_then(|peer| peer.sign);
        let (false, Some(sign), Role::Primary) = (busy, sign, self.link.setup()?.role) else { return Ok(()) };
        let left = Left { holder, sign, term: u64::MAX, removal: note.to_owned() };
        let Some(removal) = read(&self.link, self.own()?, 0, &left, lease::wall()) else { return Ok(()) };
        if !led(&self.link, &removal.position.primary, &removal.sign, removal.position.epoch) {
            return Ok(());
        }
        // (That one waits for the answer itself: the relay has nothing of it.)
        if self.accept_removal(Accepted { left: false, ..removal }).await?.is_some() {
            // (It leads no more, and says why as that one offers it again.)
            eprintln!("This computer was removed, and can't be erased yet.");
        }
        Ok(())
    }

    /// Whether this removal is with the relay as it stands now.
    pub(super) fn is_left(&self, record: &Removal) -> bool {
        self.link.setup().is_ok_and(|setup| is_left(&self.link, setup.position.epoch, record))
    }

    /// What's left with the relay and nobody waits for any more.
    pub(super) fn left_over(&self, waiting: &[Removal]) -> Vec<String> {
        if !self.link.setup().is_ok_and(|setup| setup.role == Role::Primary) {
            return Vec::new();
        }
        self.link.extra.get(LEFT).and_then(Value::as_object).into_iter().flatten()
            .map(|(key, _)| key).filter(|key| !waiting.iter().any(|record| record.peer.key == **key)).cloned().collect()
    }

    async fn note_left(&mut self, key: &str, now: Option<Kept>) -> Result<(), Error> {
        let mut next = self.link.clone();
        let rows = next.extra.entry(LEFT).or_insert_with(|| json!({}));
        let rows = rows.as_object_mut().ok_or(Error::Invalid("removals left"))?;
        match now {
            Some(kept) => { rows.insert(key.into(), json!(kept)); }
            None => { rows.shift_remove(key); }
        }
        if rows.is_empty() {
            next.extra.shift_remove(LEFT);
        }
        self.commit(next).await
    }

    /// Leaves what's to be told with the relay, once it knows who is in the setup now, and takes back
    /// what's told. An earlier relay keeps none: the removed computers are told from here then.
    pub(super) async fn leave_removals(&mut self) -> Result<(), Error> {
        if self.can_write().is_err() || !self.lease.keeps_removals {
            return Ok(());
        }
        let waiting = self.waiting();
        if !self.lease.roster_current(&self.link) {
            // (Its next renewal says it, which can be a while off: this one may lead only since now.)
            if !self.lease.refused_last() && waiting.iter().any(|record| !self.is_left(record)) {
                self.next = Some(Instant::now());
            }
            return Ok(());
        }
        for record in &waiting {
            if !self.lease.keeps_removals {
                return Ok(());
            }
            match self.leave_removal(record).await {
                // (It doesn't answer: nor would it about the others.)
                Err(Error::Relay(error)) if error.status().is_none() => return Err(Error::Relay(error)),
                Err(error) => eprintln!("leaving a removal with the relay: {error}"),
                Ok(()) => {}
            }
        }
        for key in self.left_over(&waiting) {
            self.take_left_back(&key).await?;
        }
        // (One is done with what another main left for it, that went before it heard.)
        if self.lease.removals_done { self.look_at_removals().await } else { Ok(()) }
    }

    async fn leave_removal(&mut self, record: &Removal) -> Result<(), Error> {
        let Some(sign) = record.peer.sign.as_deref().filter(|_| !self.is_left(record)) else { return Ok(()) };
        let (epoch, term) = (self.link.setup()?.position.epoch, self.lease.seen.as_ref().map_or(0, |lease| lease.term));
        let until = record.extra.get("at").and_then(Value::as_u64).unwrap_or_else(lease::wall) + HOLDS;
        let own = self.identity.as_ref().ok_or(Error::Conflict)?;
        let note = make(&self.files, &self.link, own, term, record, until)?;
        if self.lease.leave_removal(&self.link, own, &record.peer.key, Some((sign, &record.operation, &note))).await? != Some(true) {
            return Ok(());
        }
        let kept = Kept { operation: record.operation.clone(), wipe: record.asks_erase(), epoch, until };
        self.note_left(&record.peer.key, Some(kept)).await?;
        self.offer_unlink(record).await
    }

    async fn take_left_back(&mut self, key: &str) -> Result<(), Error> {
        let own = self.identity.as_ref().ok_or(Error::Conflict)?;
        // (Refused: there's none, or another computer leads and it's that one's.)
        if self.lease.leave_removal(&self.link, own, key, None).await? != Some(false) {
            self.note_left(key, None).await?;
        }
        Ok(())
    }

    /// One it's told to answers: it's given the time to go through with it.
    pub(super) fn unlink_answered(&mut self) {
        self.unlink_answers = Some(Instant::now() + DONE_WITHIN);
    }

    /// Somebody looks at the computers: what the removed ones said to the relay belongs there.
    /// So it does as the relay says that there's something (`removals_done`).
    pub(in crate::actor) async fn look_at_removals(&mut self) -> Result<(), Error> {
        if !any(&self.link) {
            self.lease.removals_done = false;
        }
        if !any(&self.link) || self.looked_at_removals.is_some_and(|at| at.elapsed() < LIST_AGAIN) {
            return Ok(());
        }
        self.lease.removals_done = false;
        self.looked_at_removals = Some(Instant::now());
        self.hear_removals().await
    }

    /// Takes what the removed computers said to the relay.
    async fn hear_removals(&mut self) -> Result<(), Error> {
        if self.link.relay.is_none() || self.can_write().is_err() {
            return Ok(());
        }
        for (key, said) in self.lease.removals_said(&self.link, self.own()?).await? {
            if let Err(error) = self.take_said(&key, said).await {
                eprintln!("taking what a removed computer said: {error}");
                continue;
            }
            // (One that can't erase itself yet still finds it there, once it can.)
            if !self.waiting().iter().any(|record| record.peer.key == key) {
                self.take_left_back(&key).await?;
            }
        }
        Ok(())
    }

    async fn take_said(&mut self, key: &str, said: documents::Envelope) -> Result<(), Error> {
        let setup = self.link.setup()?.position.id.clone();
        let Some(record) = self.waiting().into_iter().find(|record| record.peer.key == key) else { return Ok(()) };
        let Ok(doc) = documents::verify(said) else { return Ok(()) };
        let text = |field: &str| doc.body.get(field).and_then(Value::as_str);
        if doc.kind != Kind::SetupShared || Some(encode(&doc.origin)) != record.peer.sign
            || text("setup") != Some(&setup) || text("source") != Some(key) || text("operation") != Some(&record.operation)
        {
            return Ok(());
        }
        match text("removal") {
            Some("completed") => self.removal_done(record, None).await,
            Some("review") => match WipeReview::read(doc.body.get("review")) {
                Some(review) => self.removal_review(record, review).await,
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Another computer says that a removal of this one is with the relay. Never often, whoever says so.
    pub(super) async fn look_for_removal(&mut self) -> Result<(), Error> {
        if self.looked_for_removal.is_some_and(|at| at.elapsed() < LOOK_AGAIN) {
            return Ok(());
        }
        self.looked_for_removal = Some(Instant::now());
        self.take_left_removal().await
    }

    /// Asks the relay what was left for this computer, and does it.
    pub(in crate::actor) async fn take_left_removal(&mut self) -> Result<(), Error> {
        if ["localUnlink", "localWipe", "setupMerge"].iter().any(|field| self.link.extra.contains_key(*field)) {
            return Ok(());
        }
        let own = self.own()?;
        let Some(left) = self.lease.removal_left(&self.link, own).await? else { return Ok(()) };
        let Some(removal) = read(&self.link, own, self.followed_term(), &left, lease::wall()) else {
            eprintln!("A removal of this computer waits at the relay that its setup doesn't vouch for.");
            return Ok(());
        };
        let (setup, operation) = (removal.position.id.clone(), removal.operation.clone());
        if let Some(review) = self.accept_removal(removal).await? {
            let said = said(self.own()?, &setup, &operation, Some(json!(review)))?;
            if let Some(relay) = &self.link.relay {
                lease::say_removed(relay, &said).await?;
            }
        }
        Ok(())
    }

    /// Tells the relay that this computer let go of the setup. True once that's done with: it's kept
    /// for the main, or what was left there is gone.
    pub(super) async fn say_unlinked(&self, pending: &LocalUnlink) -> bool {
        let (Ok(own), Some(relay)) = (self.own(), &self.link.relay) else { return false };
        let Ok(said) = said(own, &pending.setup, &pending.operation, None) else { return false };
        lease::say_removed(relay, &said).await.is_ok_and(|kept| kept.unwrap_or(pending.left))
    }
}

#[cfg(test)]
#[path = "left_tests.rs"]
mod tests;
