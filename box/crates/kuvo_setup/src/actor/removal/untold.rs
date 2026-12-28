//! What was removed where the setup's new main hasn't heard of it: the main before it saved that while
//! the others were off, and one of them took over from an older copy. Removals always win, so
//! whoever knows of one asks the new main for it again until its list says so, and lets nobody in
//! meanwhile that was removed.
use std::collections::BTreeMap;

use super::*;
use crate::actor::device_access::{ManagedDeviceGrant, Mutation};
use crate::model::matches_grant;

pub(super) const FIELD: &str = "removalsUntold";
const AGAIN: Duration = Duration::from_secs(5);
const AWAY: Duration = Duration::from_secs(60);
const SELDOM: Duration = Duration::from_secs(60 * 60);

#[derive(Default, Deserialize, Serialize)]
struct Untold {
    setup: String,
    #[serde(default)]
    computers: BTreeMap<String, Removed>,
    #[serde(default)]
    phones: Vec<ManagedDeviceGrant>,
}

/// What was asked of a computer: the same removal, not one more.
#[derive(Deserialize, Serialize)]
struct Removed {
    operation: String,
    wipe: bool,
    /// When. (An erase isn't asked for longer than it would have held.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<u64>,
}

impl Removed {
    /// `other`: the main knows that operation, though its list has the computer: another one, the same
    /// from whoever asks.
    fn request(&self, epoch: u64, other: bool, now: u64) -> Unlink {
        let operation = if other {
            encode(&kuvo_wire::json::digest(&json!([self.operation, epoch]))[..16])
        } else {
            self.operation.clone()
        };
        let wipe = self.wipe && self.at.is_none_or(|at| at.saturating_add(left::HOLDS) > now);
        Unlink { operation: Some(operation), ..Unlink::wiping(wipe) }
    }
}

/// When the main is asked next, and how often it was.
#[derive(Default)]
pub(in crate::actor) struct Asked {
    next: Option<Instant>,
    times: u32,
}

impl Untold {
    /// Those the list here still has.
    fn read(link: &Link) -> Option<Self> {
        let mut untold: Self = serde_json::from_value(link.extra.get(FIELD)?.clone()).ok()?;
        let (setup, roster) = (link.setup().ok()?, link.member_list().ok()?);
        if untold.setup != setup.position.id {
            return None;
        }
        untold.computers.retain(|key, _| roster.boxes.iter().any(|peer| peer.key == *key));
        untold.phones.retain(|phone| roster.devices().any(|row| matches_grant(row, &phone.key, &phone.pairing)));
        (!untold.computers.is_empty() || !untold.phones.is_empty()).then_some(untold)
    }
}

/// Keeps what this computer, `own`, knows was removed and `next`, the list of another main, still has.
/// Never itself: that's for the others to say, and it could lead no more.
pub(in crate::actor) fn note(before: &Link, next: &mut Link, own: &str) -> Result<(), Error> {
    let (Ok(setup), Ok(old), Ok(new)) = (next.setup(), before.member_list(), next.member_list()) else { return Ok(()) };
    if before.setup()?.position.id != setup.position.id {
        return Ok(());
    }
    let setup = setup.position.id.clone();
    let mut untold = Untold::read(next).unwrap_or(Untold { setup, ..Default::default() });
    for key in old.left.iter().filter(|key| **key != own && new.boxes.iter().any(|peer| peer.key == **key)) {
        if untold.computers.contains_key(key) {
            continue;
        }
        let record = removal_for(&old, key);
        // (One that's erased already has nothing more to do.)
        let wipe = record.as_ref().is_some_and(|record| record.asks_erase() && !record.delivered && !left::over(before, record, crate::lease::wall()));
        let at = record.as_ref().and_then(|record| record.extra.get("at")?.as_u64());
        let operation = record.map_or_else(|| Ok::<_, Error>(encode(&random::<16>()?)), |record| Ok(record.operation))?;
        untold.computers.insert(key.clone(), Removed { operation, wipe, at });
    }
    for row in new.devices() {
        let text = |field: &str| row.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
        let phone = ManagedDeviceGrant { key: text("key"), pairing: text("pairing") };
        if old.removed_grant(&phone.key, &phone.pairing) && !untold.phones.iter().any(|known| matches_grant(row, &known.key, &known.pairing)) {
            untold.phones.push(phone);
        }
    }
    if untold.computers.is_empty() && untold.phones.is_empty() {
        next.extra.shift_remove(FIELD);
    } else {
        next.extra.insert(FIELD.into(), json!(untold));
    }
    Ok(())
}

/// Whether this computer was removed, though the list here has it.
pub(in crate::actor) fn computer(link: &Link, key: &str) -> bool {
    link.extra.get(FIELD).is_some_and(|untold| untold["computers"].get(key).is_some())
        && Untold::read(link).is_some_and(|untold| untold.computers.contains_key(key))
}

/// The other computers this one has to do with: not one that was removed, though the list has it.
pub(in crate::actor) fn hosts(link: &Link, roster: &Membership, own: &str) -> Vec<Host> {
    roster.hosts(own).filter(|peer| !computer(link, &encode(&peer.key))).collect()
}

/// The same for a phone or a paired app.
pub(crate) fn phone(link: &Link, setup: &str, key: &str, pairing: &str) -> bool {
    link.extra.get(FIELD).filter(|untold| untold["setup"] == setup).and_then(|untold| untold["phones"].as_array())
        .is_some_and(|phones| phones.iter().any(|phone| matches_grant(phone, key, pairing)))
}

/// This computer's own request to take one out.
fn asking(key: &str, request: &Unlink) -> Result<Value, Error> {
    let at = crate::lease::wall();
    let act = json!({
        "id": format!("wqa_{}", encode(&random::<16>()?)), "at": at, "area": "computers", "method": "DELETE", "item": key, "body": request,
    });
    Ok(json!({"act": act, "at": at}))
}

impl Owner {
    /// When to look whether the main is there: soon while it has its lease, as nothing tells of the
    /// moment it's heard. Otherwise that's looked at as computers come and go. Nothing is sent till then.
    pub(in crate::actor) fn looks_again(&self) -> Instant {
        Instant::now() + if self.lease.holds(&self.link) { AGAIN } else { AWAY }
    }

    /// Asks the main for what it hasn't heard was removed, as this computer's own requests: a main on
    /// an earlier Kuvo takes those too. When to do so again.
    pub(in crate::actor) async fn tell_untold(&mut self) -> Result<Option<Instant>, Error> {
        if !self.link.extra.contains_key(FIELD) {
            return Ok(None);
        }
        let Some(untold) = Untold::read(&self.link) else {
            let mut next = self.link.clone();
            next.extra.shift_remove(FIELD);
            self.untold = Asked::default();
            self.commit(next).await?;
            return Ok(None);
        };
        let position = self.link.setup()?.position.clone();
        let here = self.link.setup()?.role == Role::Primary;
        if if here { self.can_write().is_err() } else { !self.can_report_to_main() } {
            return Ok(Some(self.looks_again()));
        }
        if let Some(next) = self.untold.next.filter(|next| *next > Instant::now()) {
            return Ok(Some(next));
        }
        let next = Instant::now() + (AGAIN * (1 << self.untold.times.min(10))).min(SELDOM);
        let refused = self.untold.times >= 2;
        self.untold = Asked { next: Some(next), times: self.untold.times + 1 };
        let own = self.own()?.public.clone();
        for (key, removed) in untold.computers.into_iter().filter(|(key, _)| *key != own) {
            let known = here && self.link.shared_outcomes.contains_key(&removed.operation);
            let request = removed.request(position.epoch, known || refused, crate::lease::wall()).decided_before();
            if here {
                let answer = self.unlink_computer(key, request, Submitter::Computer).await?;
                if answer.status >= 300 {
                    eprintln!("A computer that was removed before is still in the setup: {}", answer.value["message"]);
                }
            } else if let Some(main) = self.host(&position.primary) {
                self.send(&main, asking(&key, &request)?).await;
            }
        }
        for phones in untold.phones.chunks(100) {
            let mutation = Mutation::revoking(phones.to_vec())?;
            if here {
                self.apply_device_change(&mutation, None).await?;
            } else {
                let request = encode(&random::<16>()?);
                self.send_authority(&position.primary, json!({"kind": "device-save", "request": request, "mutation": mutation})).await;
            }
        }
        Ok(Some(next))
    }
}

#[cfg(test)]
#[path = "untold_tests.rs"]
mod tests;
