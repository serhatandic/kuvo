//! Signed plain unlink, as the main computer's writer. A removed peer uses
//! removal mail for the final handshake after ordinary peer trust is revoked.

use crate::cleanup;

use std::time::Duration;

use tokio::time::Instant;

use kuvo_protocol::routes::types::{
    GetKuvoComputersStatus200WipePendingItem as PendingWipe,
    GetKuvoComputersStatus200WipePendingItemNextAction as NextWipeAction,
};
use kuvo_wire::{
    documents::{self, Kind},
    keys::{Address, Host, decode_exact, encode},
    mail::Envelope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Owner, Response, with_receipt};
use crate::{
    Error, checkpoint,
    edits::Submitter,
    installer,
    model::{
        ComputerKind, Identity, Link, Membership, Peer, Position, Role, Setup, SharedKind, receipt,
        safe_token,
    },
    object, random, wipe,
};
pub(crate) mod files_first;
pub(super) mod left;
mod records;
pub(super) mod untold;
pub(crate) use left::{any as any_left, said};
use left::Accepted;
pub(crate) use records::*;

const LAYOUT_REVIEW: &str = "This computer’s data layout cannot be wiped from here. Cancel the wipe to leave its data in place.";
/// How often a removal that nobody answered is told again without a sign of its computer.
const UNLINK_AGAIN: Duration = Duration::from_secs(300);
/// How long a computer that let go of its setup tells its old main so. It can't join another meanwhile.
const TELLS_FOR: u64 = 24 * 60 * 60_000;
/// The removed computers that may not know yet that this one heard they're done, and until when
/// that's reckoned with: a removed one says so for a day, on an earlier Kuvo as long as it takes, a
/// wiped one for minutes.
const UNHEARD: &str = "removalsUnheard";
const HEARS_WITHIN: u64 = 30 * 24 * 60 * 60_000;
const WIPED_HEARS_WITHIN: u64 = 10 * 60_000;
const EXPORT_REQUIRED: &str = "Relay backups require setup access. Choose a separate disk or SSH export to finish wiping this computer.";

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum WipeReview {
    UnsupportedLayout,
    ChooseExport,
}

impl WipeReview {
    fn read(value: Option<&Value>) -> Option<Self> {
        serde_json::from_value(value?.clone()).ok()
    }

    fn record(self, extra: &mut Map<String, Value>) -> bool {
        match self {
            Self::UnsupportedLayout if !extra.contains_key("error") => {
                extra.insert("error".into(), json!(LAYOUT_REVIEW));
            }
            Self::ChooseExport if extra.get("needsExport") != Some(&Value::Bool(true)) => {
                extra.insert("needsExport".into(), json!(true));
                extra.insert("error".into(), json!(EXPORT_REQUIRED));
            }
            _ => return false,
        }
        true
    }

    fn for_source(home: &std::path::Path, prior: Option<Self>) -> Result<Option<Self>, Error> {
        if prior == Some(Self::ChooseExport) {
            return Ok(prior);
        }
        let supported =
            wipe::supports_member(home).map_err(|error| Error::Installer(error.to_string()))?;
        if !supported {
            return Ok(Some(Self::UnsupportedLayout));
        }
        Ok(prior)
    }
}

#[derive(Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Unlink {
    #[serde(
        default,
        deserialize_with = "kuvo_protocol::json::present",
        skip_serializing_if = "Option::is_none"
    )]
    operation: Option<String>,
    #[serde(
        default,
        deserialize_with = "kuvo_protocol::json::present",
        skip_serializing_if = "Option::is_none"
    )]
    wipe: Option<bool>,
    #[serde(
        default,
        deserialize_with = "kuvo_protocol::json::present",
        skip_serializing_if = "Option::is_none"
    )]
    resolve: Option<ResolveWipe>,
    /// It was asked for before, and waited for files (`files_first`): no person hears the answer.
    #[serde(skip)]
    waited: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum ResolveWipe {
    Cancel,
    Lost,
}

impl ResolveWipe {
    fn state(self) -> &'static str {
        match self {
            Self::Cancel => "cancelled",
            Self::Lost => "lost",
        }
    }
}

impl Unlink {
    pub(crate) const LOCAL_APP_ONLY: &str = "Prepare the wipe from Kuvo.";

    pub(super) fn operation(&self) -> Option<&str> {
        self.operation.as_deref()
    }

    /// A plain unlink, wiping the computer when `wipe`.
    pub(crate) fn wiping(wipe: bool) -> Self {
        Self {
            wipe: Some(wipe),
            ..Self::default()
        }
    }

    pub(crate) fn wipe(&self) -> bool {
        self.wipe == Some(true)
    }

    pub(crate) fn on_route(&mut self, wipe: Option<bool>) {
        if wipe.is_some() {
            self.wipe = wipe;
        }
    }

    pub(crate) fn valid(&self) -> bool {
        self.operation
            .as_deref()
            .is_none_or(|op| safe_token(op, 22, 43))
            && !self.extra.contains_key("save")
            && self
                .extra
                .get("retryPreparation")
                .is_none_or(Value::is_boolean)
            && (!self.prepares_wipe() || self.operation.is_some())
            && (self.resolve.is_none() || self.operation.is_some() && !self.prepares_wipe())
    }

    pub(crate) fn requires_local_app(&self) -> bool {
        self.resolve.is_some() || self.prepares_wipe()
    }

    fn prepares_wipe(&self) -> bool {
        self.extra.contains_key("prepare")
            || self.extra.contains_key("supersedes")
            || self.extra.get("retryPreparation") == Some(&Value::Bool(true))
    }

    pub(super) fn bind_operation(&mut self) -> Result<String, Error> {
        match &self.operation {
            Some(operation) => Ok(operation.clone()),
            None => {
                let operation = encode(&random::<16>()?);
                self.operation = Some(operation.clone());
                Ok(operation)
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Removal {
    peer: Peer,
    operation: String,
    wipe: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    delivered: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Removal {
    fn plain(&self) -> bool {
        !self.wipe
            && ![
                "local",
                "resolution",
                "plan",
                "generation",
                "requiresPreparation",
            ]
            .iter()
            .any(|field| self.extra.contains_key(*field))
    }

    fn host(&self) -> Option<Host> {
        Host::from_text(&self.peer.key, &self.peer.address)
    }

    fn exchanges_mail(&self) -> bool {
        self.plain()
            || self.wipe
                && self.resolution() != Some("lost")
                && self.extra.get("local").is_none()
                && self.extra.get("generation").is_none()
                && self.extra.get("plan").is_none()
                && self.extra.get("requiresPreparation").is_none()
    }

    fn asks_erase(&self) -> bool {
        self.wipe && self.resolution().is_none()
    }

    fn resolution(&self) -> Option<&str> {
        self.extra
            .get("resolution")
            .and_then(Value::as_str)
            .filter(|resolution| matches!(*resolution, "cancelled" | "lost"))
    }

    fn plan(&self) -> Option<&Value> {
        self.extra.get("plan").filter(|plan| {
            plan["choiceHash"]
                .as_str()
                .is_some_and(|hash| safe_token(hash, 43, 43))
                && plan
                    .get("moveTo")
                    .is_none_or(|key| key.as_str().is_some_and(|key| safe_token(key, 43, 43)))
        })
    }

    fn wipe_row(&self) -> PendingWipe {
        const EXPORT_DISK: &str =
            "Choose an export on a separate disk or another computer over SSH.";

        let error = self
            .extra
            .get("error")
            .and_then(Value::as_str)
            .filter(|error| !error.is_empty())
            .map(|error| error.chars().take(500).collect::<String>());
        let has_plan = self.plan().is_some();
        let needs_export = self.extra.get("needsExport").and_then(Value::as_bool) == Some(true);
        let next_action = if !has_plan && needs_export {
            Some(NextWipeAction::ChooseExport)
        } else {
            match error.as_deref() {
                Some(LAYOUT_REVIEW) => Some(NextWipeAction::CancelWipe),
                Some(EXPORT_REQUIRED | EXPORT_DISK) if has_plan => {
                    Some(NextWipeAction::ReviseExport)
                }
                _ => None,
            }
        };
        let unresolved: Vec<_> = self
            .extra
            .get("unresolved")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(100)
            .map(str::to_owned)
            .collect();
        PendingWipe {
            key: self.peer.key.clone(),
            name: self.peer.name.clone(),
            operation: self.operation.clone(),
            error,
            next_action,
            unresolved: (!unresolved.is_empty()).then_some(unresolved),
        }
    }
}

pub(super) struct Challenge {
    position: Position,
    operation: String,
    nonce: String,
    expires: Instant,
}

#[derive(Clone, Deserialize, Serialize)]
struct LocalUnlink {
    setup: String,
    operation: String,
    primary: Peer,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    completed: bool,
    /// It came through the relay, which is told first that it's done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    left: bool,
    /// Until when its old main is told that it's done, which may never be back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until: Option<u64>,
}

fn waiting_in(link: &Link, roster: &Membership, now: u64) -> Vec<Removal> {
    roster.extra.get("removals").and_then(Value::as_object).into_iter().flatten()
        .filter_map(|(key, value)| read_removal(key, value))
        .filter(|record| record.exchanges_mail() && !record.delivered && !left::over(link, record, now))
        .collect()
}

impl Owner {
    pub(super) async fn unlink_computer(
        &mut self,
        key: String,
        mut request: Unlink,
        by: Submitter,
    ) -> Result<Response, Error> {
        if !request.valid() {
            return Ok(answer(400, "Send a valid removal request."));
        }
        if decode_exact::<32>(&key).is_none() {
            return Ok(answer(404, "That isn’t one of your computers."));
        }
        if !by.current(&self.link) {
            return Ok(answer(403, "The submitting device no longer has access."));
        }
        if request.requires_local_app() && !matches!(by, Submitter::Computer) {
            return Ok(answer(403, Unlink::LOCAL_APP_ONLY));
        }
        let setup = self.link.setup()?.clone();
        if setup.role != Role::Primary {
            return Ok(answer(409, "Only the main computer can remove a computer."));
        }
        if request.of_another(&setup.position.id) {
            return Ok(answer(404, "That isn’t one of your computers."));
        }
        if request.prepares_wipe() {
            return Ok(answer(409, "Wipe preparation is unavailable."));
        }

        let mut roster = self.roster()?;
        if key == setup.position.primary {
            if roster.boxes.len() == 1 {
                if request.resolve.is_some() {
                    let (status, message) = if removal_for(&roster, &key).is_some() {
                        (409, "The removal has already advanced past this change.")
                    } else {
                        (404, "That removal operation is unknown.")
                    };
                    return Ok(answer(status, message));
                }
                return self.wipe_last(setup, roster, request).await;
            }
            return Ok(answer(409, "Change the main computer before unlinking it."));
        }
        if let Some(record) = removal_for(&roster, &key) {
            if (!record.plain() && !record.wipe)
                || request.wipe.is_some_and(|wipe| wipe != record.wipe)
                || request
                    .operation
                    .as_ref()
                    .is_some_and(|op| *op != record.operation)
            {
                return Ok(answer(
                    409,
                    "This computer has already been removed with a different request.",
                ));
            }
            let saved = self
                .link
                .shared_outcomes
                .get(&record.operation)
                .and_then(|o| o.known())
                .filter(|outcome| {
                    outcome.epoch == setup.position.epoch
                        && outcome.kind == SharedKind::MembershipAndAccess
                })
                .map(|outcome| {
                    receipt(
                        self.own()?,
                        &setup.position,
                        record.operation.clone(),
                        outcome,
                    )
                })
                .transpose()?;
            if let Some(resolution) = request.resolve {
                return self.resolve_wipe(roster, record, resolution, saved).await;
            }
            if let Err(error) = self.clean_saved_ssh_address(&key).await {
                eprintln!("Removal machines-list cleanup failed: {error}");
            }
            let heard = self.relay_hears(&record).await;
            return Ok(self.heard_reply(&record, saved, heard));
        }
        if request.resolve.is_some() {
            return Ok(answer(404, "That removal operation is unknown."));
        }
        let Some(at) = roster.boxes.iter().position(|peer| peer.key == key) else {
            return Ok(answer(404, "That isn't one of your computers."));
        };
        self.can_write()?;
        if let Some(answer) = self.files_first(&key, &request).await? {
            return Ok(answer);
        }
        if roster
            .extra
            .get("wipePreparations")
            .is_some_and(|records| records.get(&key).is_some())
        {
            return Ok(answer(
                409,
                "The wipe preparation changed. Refresh the removal and try again.",
            ));
        }
        let operation = request.bind_operation()?;
        if self.link.shared_outcomes.contains_key(&operation) {
            return Ok(answer(
                409,
                "This setup already has a decision for this removal.",
            ));
        }
        let mut next = self.link.clone();
        if let Some(destination) = crate::saved_over_ssh::saved_machines(&self.files)
            .and_then(|saved| {
                crate::saved_over_ssh::saved_ssh_destination(
                    &self.files,
                    &saved,
                    &self.link,
                    &roster.boxes[at],
                )
            })
            .ok()
            .flatten()
        {
            next.pending_machine_cleanup
                .insert(key.clone(), destination);
        }
        // It may have asked for one of these, or said whom it lets in.
        // (Ended, not dropped: who tries one is told.)
        for invite in next.installer_invites.values_mut().filter(|invite| invite.claim.is_none()) {
            invite.expires = 0;
        }
        let mut recoveries = installer::recoveries(&next, &roster);
        if recoveries.shift_remove(&key).is_some() {
            installer::keep_recoveries(&mut next, &mut roster, recoveries)?;
        }
        let mut peer = roster.boxes.remove(at);
        peer.extra.shift_remove("id");
        if let Some(name) = next
            .value(SharedKind::SetupNames)
            .and_then(|names| names[&key].as_str())
        {
            peer.name = name.to_owned();
        }
        retire_computer(
            &mut roster,
            &setup.position.id,
            &peer,
            &setup.position.primary,
        )?;
        roster.end_unvouched();
        let record = Removal {
            peer,
            operation: operation.clone(),
            wipe: request.wipe == Some(true),
            delivered: false,
            extra: object(json!({"at": crate::lease::wall()})),
        };
        insert_removal(&mut roster, &record)?;
        let proof = next.put(
            self.own()?,
            SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("membership serializes"),
            None,
            Some(operation.clone()),
        )?;
        self.commit(next).await?;
        self.tell_unlinks_now();
        // (The relay is to know that it's out before anything is left there for it, and before it's
        // called done: until then that computer could still lead.)
        let heard = self.relay_hears(&record).await;
        if let Err(error) = self.offer_unlinks().await {
            eprintln!("publishing removal offer: {error}");
        }
        if let Err(error) = self.publish(false).await {
            eprintln!("publishing accepted removal: {error}");
        }
        let mut reply = self.heard_reply(&record, Some(proof), heard);
        if let Err(error) = self.clean_saved_ssh_address(&key).await {
            eprintln!("Removal machines-list cleanup failed: {error}");
            reply.status = 503;
            reply.value["message"] = json!(
                "The computer’s access was removed, but the saved machines list couldn’t be updated."
            );
        }
        Ok(reply)
    }

    async fn clean_saved_ssh_address(&mut self, key: &str) -> Result<(), Error> {
        let Some(destination) = self.link.pending_machine_cleanup.get(key) else {
            return Ok(());
        };
        crate::saved_over_ssh::forget_ssh_destination(&self.files, &self.link, destination)?;
        let mut next = self.link.clone();
        next.pending_machine_cleanup.remove(key);
        self.commit(next).await
    }

    async fn resolve_wipe(
        &mut self,
        mut roster: Membership,
        mut record: Removal,
        resolution: ResolveWipe,
        saved: Option<crate::Receipt>,
    ) -> Result<Response, Error> {
        if record.resolution() == Some(resolution.state()) {
            return Ok(removal_reply(&record, saved));
        }
        let held = record.plan().is_some()
            || record.extra.get("needsExport") == Some(&Value::Bool(true))
            || record.extra.get("error").and_then(Value::as_str) == Some(LAYOUT_REVIEW);
        let can_cancel = held
            && record.extra.get("generation").is_none()
            && record.extra.get("withdrawnGeneration").is_none();
        if !record.asks_erase()
            || record.delivered
            || (resolution == ResolveWipe::Cancel && !can_cancel)
        {
            return Ok(answer(
                409,
                "The removal has already advanced past this change.",
            ));
        }
        self.can_write()?;
        record
            .extra
            .insert("resolution".into(), json!(resolution.state()));
        for detail in ["error", "needsExport", "unresolved"] {
            record.extra.shift_remove(detail);
        }
        insert_removal(&mut roster, &record)?;
        let mut next = self.link.clone();
        next.put(
            self.own()?,
            SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("membership serializes"),
            None,
            None,
        )?;
        self.commit(next).await?;
        self.tell_unlinks_now();
        if let Err(error) = self.publish(false).await {
            eprintln!("publishing resolved removal: {error}");
        }
        if resolution == ResolveWipe::Cancel
            && let Err(error) = self.offer_unlinks().await
        {
            eprintln!("publishing cancellation offer: {error}");
        }
        let heard = self.relay_hears(&record).await;
        Ok(self.heard_reply(&record, saved, heard))
    }

    async fn wipe_last(
        &mut self,
        setup: Setup,
        mut roster: Membership,
        mut request: Unlink,
    ) -> Result<Response, Error> {
        if let Some(kept) = wipe::LocalWipe::from(&self.link) {
            return if request.operation().is_some_and(|op| op != kept.operation) {
                Ok(answer(
                    409,
                    "A wipe is already scheduled for this computer.",
                ))
            } else {
                let saved = receipt(
                    self.own()?,
                    &setup.position,
                    kept.operation.clone(),
                    self.link.shared_outcomes.get(&kept.operation)
                        .and_then(|outcome| outcome.known())
                        .ok_or(Error::Conflict)?,
                )?;
                Ok(local_wipe_reply(&kept.operation, saved))
            };
        }
        self.can_write()?;
        let home = self.files.root().to_path_buf();
        if let Err(error) = tokio::task::spawn_blocking(move || wipe::check(&home))
            .await
            .map_err(|_| Error::Invalid("checking local wipe layout"))?
        {
            return Ok(answer(409, &error.to_string()));
        }
        let operation = request.bind_operation()?;
        if self.link.shared_outcomes.contains_key(&operation) {
            return Ok(answer(
                409,
                "This setup already has a decision for this removal.",
            ));
        }
        let record = Removal {
            peer: roster.boxes[0].clone(),
            operation: operation.clone(),
            wipe: true,
            delivered: false,
            extra: object(json!({"local": true})),
        };
        insert_removal(&mut roster, &record)?;
        if let Some(devices) = roster
            .extra
            .get_mut("devices")
            .and_then(Value::as_object_mut)
        {
            devices.insert("phones".into(), json!([]));
        }
        let mut next = self.link.clone();
        let proof = next.put(
            self.own()?,
            SharedKind::MembershipAndAccess,
            json!(roster),
            None,
            Some(operation.clone()),
        )?;
        next.extra.insert(
            "localWipe".into(),
            json!(wipe::LocalWipe {
                setup: setup.position.id,
                operation: operation.clone()
            }),
        );
        for path in ["pairing", "appPairing"] {
            next.extra.shift_remove(path);
        }
        next.extra.insert("phones".into(), json!([]));
        self.commit(next).await?;
        Ok(local_wipe_reply(&operation, proof))
    }

    /// The removals their computers aren't done with, as far as this main knows.
    fn waiting(&self) -> Vec<Removal> {
        let Some(roster) = self.link.setup().ok().filter(|setup| setup.role == Role::Primary).and_then(|_| self.roster().ok()) else {
            return Vec::new();
        };
        waiting_in(&self.link, &roster, crate::lease::wall())
    }

    /// Whether a removal is still to be told from here: not once it's with the relay, unless its
    /// computer is there now.
    pub(super) fn pending_unlinks(&self) -> bool {
        let waiting = self.waiting();
        waiting.iter().any(|record| self.unlink_heard || !self.is_left(record)) || !self.left_over(&waiting).is_empty()
            || self.led_by_removed().is_some()
    }

    /// Tells what's still to be told: a removal to the computer it's of, or to its old main that
    /// this one is done with its own. Every two seconds at first, as an answer can be lost. After
    /// a minute, whoever it's for is away or leaves it unanswered: then it goes again as soon as
    /// that computer is heard from (`RelayEvent::Back`), and otherwise now and then. A removal is
    /// left with the relay as soon as it isn't answered at once, and is told from here no more.
    pub(super) async fn tell_unlinks(&mut self) {
        if let Err(error) = self.resume_local_unlink().await {
            eprintln!("setup unlink cleanup: {error}");
        }
        if self.unlink_tries > 0 && let Err(error) = self.leave_removals().await {
            eprintln!("leaving a removal with the relay: {error}");
        }
        if let Err(error) = self.offer_unlinks().await {
            eprintln!("setup removal delivery: {error}");
        }
        self.unlink_tries = self.unlink_tries.saturating_add(1);
        self.unlink_heard &= self.unlink_tries < 30;
        self.next_unlink = Instant::now()
            + if self.unlink_tries < 30 { Duration::from_secs(2) } else { UNLINK_AGAIN };
    }

    /// A removal is to be told from the start: there's a new one, or this computer is connected
    /// again.
    pub(super) fn tell_unlinks_now(&mut self) {
        self.unlink_tries = 0;
        self.next_unlink = Instant::now();
    }

    /// One it's for is heard from again: told at once, and from the start only if it was silent for
    /// a while. One that hears it and isn't done with it answers each time.
    pub(super) async fn tell_unlinks_back(&mut self) {
        if self.unlink_back.replace(Instant::now()).is_none_or(|before| before.elapsed() >= UNLINK_AGAIN) {
            self.unlink_tries = 0;
        }
        self.unlink_heard = true;
        self.tell_unlinks().await;
    }

    /// Until when a removed computer that's done may not have heard that this one knows: it says so
    /// again until it does, and takes on nothing new before. One on a release that doesn't say it
    /// heard is given `HEARS_WITHIN`.
    pub(super) fn unheard_until(&self) -> Option<u64> {
        let now = crate::lease::wall();
        self.link.extra.get(UNHEARD).and_then(Value::as_object)?.values()
            .filter_map(Value::as_u64).filter(|until| now < *until && until - now <= HEARS_WITHIN).max()
    }

    /// The computers a removal is still to be told to, by where the relay has them, and whether this
    /// computer has to stay connected for them.
    pub(super) fn awaited(&self) -> (bool, Vec<Address>) {
        let waiting = self.waiting();
        let stay = waiting.iter().any(|record| !self.is_left(record)) || self.unlink_answers.is_some_and(|until| Instant::now() < until);
        (stay, waiting.iter().filter_map(|record| Some(record.host()?.address)).collect())
    }

    pub(super) async fn offer_unlinks(&self) -> Result<(), Error> {
        if self.network.is_none() {
            return Ok(());
        }
        if self.can_write().is_err() {
            return self.tell_removed_main().await;
        }
        for record in self.waiting() {
            if self.unlink_heard || !self.is_left(&record) {
                self.offer_unlink(&record).await?;
            }
        }
        Ok(())
    }

    async fn offer_unlink(&self, record: &Removal) -> Result<(), Error> {
        let Some(host) = record.host() else { return Ok(()) };
        let setup = &self.link.setup()?.position;
        let doc = documents::sign(
            &self.own()?.seed,
            Kind::SetupShared,
            setup.epoch,
            object(json!({
                "removal": "offer", "setup": setup.id, "primary": setup.primary,
                "key": record.peer.key, "operation": record.operation,
            })),
        )?;
        self.send_removal(&host, json!({"offer": doc, "left": self.is_left(record)})).await;
        Ok(())
    }

    pub(super) async fn receive_unlink(
        &mut self,
        sender: [u8; 32],
        from: Address,
        envelope: &Envelope,
    ) -> Result<(), Error> {
        if envelope.0.contains_key("offer") && envelope.0.get("left") == Some(&Value::Bool(true))
            && (self.can_write().is_err() || self.link.setup().is_ok_and(|setup| setup.role == Role::Member))
        {
            self.look_for_removal().await?;
        }
        if let Some(note) = envelope.0.get("note").and_then(Value::as_str) {
            return self.take_removal_as_main(sender, note).await;
        }
        if self.link.extra.contains_key("localUnlink")
            || self
                .link
                .setup()
                .is_ok_and(|setup| setup.role == Role::Member)
        {
            return self.take_member_unlink(sender, from, envelope).await;
        }
        if self.can_write().is_err() {
            return Ok(());
        }
        let setup = self.link.setup()?.position.clone();
        let key = encode(&sender);
        let roster = self.roster()?;
        let Some(record) = removal_for(&roster, &key).filter(Removal::exchanges_mail) else {
            return Ok(());
        };
        let Some(peer) = record.host() else {
            return Ok(());
        };
        let message = &envelope.0;
        if message.get("setup").and_then(Value::as_str) != Some(&setup.id) {
            return Ok(());
        }
        if !record.delivered {
            self.unlink_answered();
        }
        if !record.delivered
            && let Some(epoch) = message.get("sync").and_then(Value::as_u64)
            && (1..setup.epoch).contains(&epoch)
            && let Some(signed) = self.link.leadership.get(&(epoch + 1))
        {
            for doc in checkpoint::packet(&self.files, signed)? {
                if doc.d.len() + doc.s.len() + 16 > 48_000 {
                    for part in documents::split(&doc)? {
                        self.send_removal(&peer, json!({"authorityPart": part}))
                            .await;
                    }
                } else {
                    self.send_removal(&peer, json!({"authority": doc})).await;
                }
            }
        } else if record.asks_erase()
            && !record.delivered
            && let Some(review) = WipeReview::read(message.get("review"))
            && message.get("operation").and_then(Value::as_str) == Some(&record.operation)
            && message.get("epoch").and_then(Value::as_u64) == Some(setup.epoch)
        {
            self.removal_review(record, review).await?;
        } else if message.get("heard").and_then(Value::as_str) == Some(&record.operation) {
            self.unlink_heard_of(&key).await?;
        } else if message.get("done").and_then(Value::as_str) == Some(&record.operation)
            && !message.contains_key("generation")
        {
            // (It told the relay too, or for long enough, and waits for no answer.)
            let waits = message.get("kept") != Some(&Value::Bool(true));
            let operation = record.operation.clone();
            if !record.delivered {
                let hears = if message.contains_key("receipt") { WIPED_HEARS_WITHIN } else { HEARS_WITHIN };
                self.removal_done(record, waits.then_some(hears)).await?;
            }
            if !waits {
                return self.unlink_heard_of(&key).await;
            }
            let reply = message
                .get("receipt")
                .and_then(Value::as_str)
                .and_then(decode_exact)
                .map_or(peer, |key| Host { key, address: from });
            self.send_removal(
                &reply,
                json!({"recorded": operation, "setup": setup.id}),
            )
            .await;
        } else if !record.delivered
            && message.get("request").and_then(Value::as_str) == Some(&record.operation)
            && let Some(nonce) = message
                .get("nonce")
                .and_then(Value::as_str)
                .filter(|nonce| safe_token(nonce, 22, 43))
        {
            let doc = documents::sign(
                &self.own()?.seed,
                Kind::SetupShared,
                setup.epoch,
                object(json!({
                    "removal": "instruction", "setup": setup.id, "primary": setup.primary,
                    "key": key, "operation": record.operation, "wipe": record.asks_erase(), "nonce": nonce,
                })),
            )?;
            self.send_removal(&peer, json!({"instruction": doc})).await;
        }
        Ok(())
    }

    /// The computer that was removed knows that this one heard it's done.
    async fn unlink_heard_of(&mut self, key: &str) -> Result<(), Error> {
        let mut next = self.link.clone();
        let Some(rows) = next.extra.get_mut(UNHEARD).and_then(Value::as_object_mut) else { return Ok(()) };
        if rows.shift_remove(key).is_none() {
            return Ok(());
        }
        if rows.is_empty() {
            next.extra.shift_remove(UNHEARD);
        }
        self.commit(next).await
    }

    async fn removal_review(&mut self, mut record: Removal, review: WipeReview) -> Result<(), Error> {
        if !record.asks_erase() || !review.record(&mut record.extra) {
            return Ok(());
        }
        self.put_removal(self.link.clone(), &record).await
    }

    /// The computer that was removed is done with it. `hears`: how long it may take until it knows
    /// that this one heard.
    async fn removal_done(&mut self, mut record: Removal, hears: Option<u64>) -> Result<(), Error> {
        let erase = record.asks_erase();
        record.delivered = true;
        record.extra.shift_remove("error");
        record.extra.shift_remove("unresolved");
        let mut next = self.link.clone();
        if let Some(hears) = hears {
            let now = crate::lease::wall();
            let unheard = next.extra.entry(UNHEARD).or_insert_with(|| json!({}));
            let unheard = unheard.as_object_mut().ok_or(Error::Invalid("removal answers"))?;
            unheard.retain(|_, until| until.as_u64().is_some_and(|until| until > now));
            unheard.insert(record.peer.key.clone(), json!(now + hears));
        }
        if !erase {
            let acks = next.extra.entry("removalAcks").or_insert_with(|| json!({}));
            acks.as_object_mut()
                .ok_or(Error::Invalid("removal acknowledgments"))?
                .insert(record.peer.key.clone(), json!(record.operation));
        }
        self.put_removal(next, &record).await?;
        self.unlink_answers = None;
        // (What's with the relay for it goes.)
        self.next_unlink = Instant::now();
        Ok(())
    }

    async fn put_removal(&mut self, mut next: Link, record: &Removal) -> Result<(), Error> {
        let mut roster = self.roster()?;
        insert_removal(&mut roster, record)?;
        next.put(
            self.own()?,
            SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("membership serializes"),
            None,
            None,
        )?;
        self.commit(next).await?;
        self.publish(false).await
    }

    async fn take_member_unlink(
        &mut self,
        sender: [u8; 32],
        from: Address,
        envelope: &Envelope,
    ) -> Result<(), Error> {
        let message = &envelope.0;
        let source = encode(&sender);
        if let Some(pending) = self.local_unlink()? {
            if !pending.completed || pending.primary.key != source {
                return Ok(());
            }
            if message.contains_key("offer") {
                // (Its old main is back, and hasn't heard it's done.)
                return self.resume_local_unlink().await;
            }
            if message.get("setup").and_then(Value::as_str) == Some(&pending.setup)
                && message.get("recorded").and_then(Value::as_str) == Some(&pending.operation)
            {
                let mut next = self.link.clone();
                next.extra.shift_remove("localUnlink");
                self.commit(next).await?;
                if let Some(host) = Host::from_text(&pending.primary.key, &pending.primary.address) {
                    self.send_removal(&host, json!({"heard": pending.operation, "setup": pending.setup})).await;
                }
                self.next = Some(Instant::now());
            }
            return Ok(());
        }
        let setup = self.link.setup()?.clone();
        if setup.role != Role::Member
            || ["localWipe", "setupMerge"]
                .iter()
                .any(|field| self.link.extra.contains_key(*field))
        {
            return Ok(());
        }
        if self
            .lease
            .seen
            .as_ref()
            .is_some_and(|lease| lease.holder == source)
        {
            let authority = if let Some(part) = message.get("authorityPart") {
                serde_json::from_value(part.clone())
                    .ok()
                    .and_then(|part| self.parts.receive(sender, part).ok().flatten())
            } else {
                message
                    .get("authority")
                    .and_then(|doc| serde_json::from_value(doc.clone()).ok())
                    .and_then(|doc| documents::verify(doc).ok())
            };
            if let Some(doc) =
                authority.filter(|doc| matches!(doc.kind, Kind::SetupCheckpoint | Kind::Leadership))
            {
                self.take_doc(&source, doc).await?;
                return Ok(());
            }
        }
        let key = self.own()?.public.clone();
        let Some((kind, signed)) = message
            .get("offer")
            .map(|signed| ("offer", signed))
            .or_else(|| {
                message
                    .get("instruction")
                    .map(|signed| ("instruction", signed))
            })
        else {
            return Ok(());
        };
        let Some(doc) = serde_json::from_value(signed.clone())
            .ok()
            .and_then(|doc| documents::verify(doc).ok())
        else {
            return Ok(());
        };
        let position = &setup.position;
        let body = &doc.body;
        if doc.kind != Kind::SetupShared
            || doc.n < position.epoch
            || body.get("removal").and_then(Value::as_str) != Some(kind)
            || body.get("setup").and_then(Value::as_str) != Some(&position.id)
            || body.get("primary").and_then(Value::as_str) != Some(&source)
            || body.get("key").and_then(Value::as_str) != Some(&key)
        {
            return Ok(());
        }
        let Some(operation) = body
            .get("operation")
            .and_then(Value::as_str)
            .filter(|op| safe_token(op, 22, 43))
        else {
            return Ok(());
        };
        if kind == "offer" && doc.n > position.epoch {
            self.next = Some(Instant::now());
            let host = self.host(&source).unwrap_or(Host {
                key: sender,
                address: from,
            });
            self.send_removal(&host, json!({"sync": position.epoch, "setup": position.id}))
                .await;
            return Ok(());
        }
        if source != position.primary
            || doc.n != position.epoch
            || encode(&doc.origin) != setup.sign
        {
            return Ok(());
        }
        let Some(primary) = self
            .roster()?
            .boxes
            .into_iter()
            .find(|peer| peer.key == source)
        else {
            return Ok(());
        };
        let Some(host) = Host::from_text(&primary.key, &primary.address) else {
            return Ok(());
        };
        if self.prior_review(&position.id, operation).is_err() {
            return Ok(());
        }
        let now = Instant::now();
        let matches = |challenge: &Challenge| {
            challenge.position == *position
                && challenge.operation == operation
                && now < challenge.expires
        };
        if kind == "offer" {
            if !self.unlink_challenge.as_ref().is_some_and(matches) {
                self.unlink_challenge = Some(Challenge {
                    position: position.clone(),
                    operation: operation.into(),
                    nonce: encode(&random::<16>()?),
                    expires: now + Duration::from_secs(30),
                });
            }
            let nonce = &self.unlink_challenge.as_ref().ok_or(Error::Conflict)?.nonce;
            self.send_removal(
                &host,
                json!({"request": operation, "setup": position.id, "nonce": nonce}),
            )
            .await;
        } else if self.unlink_challenge.as_ref().is_some_and(|challenge| {
            matches(challenge)
                && body.get("nonce").and_then(Value::as_str) == Some(&challenge.nonce)
        }) && body.get("wipe").and_then(Value::as_bool).is_some()
            && !["plan", "generation", "requiresPreparation"]
                .iter()
                .any(|field| body.contains_key(*field))
        {
            let accepted = Accepted {
                position: position.clone(),
                sign: setup.sign.clone(),
                operation: operation.into(),
                wipe: body["wipe"] == true,
                primary,
                left: false,
            };
            if let Some(review) = self.accept_removal(accepted).await? {
                self.send_removal(&host, json!({
                    "setup": position.id, "operation": operation, "epoch": position.epoch, "review": review,
                })).await;
            }
        }
        Ok(())
    }

    /// Why this very removal can't erase this computer, as told before. Refused while another is held.
    fn prior_review(&self, setup: &str, operation: &str) -> Result<Option<WipeReview>, Error> {
        let Some(held) = self.link.extra.get("removalSource") else { return Ok(None) };
        WipeReview::read(held.get("review"))
            .filter(|_| held["setup"] == setup && held["operation"] == operation)
            .map(Some).ok_or(Error::Conflict)
    }

    /// Lets go of the setup, or erases Kuvo here, as its main asked. Answers why it can't be erased.
    async fn accept_removal(&mut self, removal: Accepted) -> Result<Option<WipeReview>, Error> {
        let prior = self.prior_review(&removal.position.id, &removal.operation)?;
        let review = if removal.wipe { WipeReview::for_source(self.files.root(), prior)? } else { None };
        self.unlink_challenge = None;
        if review.is_some() && prior == review {
            return Ok(review);
        }
        let mut next = self.link.clone();
        next.extra.insert("phones".into(), json!([]));
        next.extra.shift_remove("pairing");
        next.extra.shift_remove("appPairing");
        if let Some(review) = review {
            // (One that led since stops, and that main hears why.)
            if next.setup()?.role == Role::Primary {
                next.follow_out(&removal.position, &removal.sign, &removal.primary)?;
            }
            next.extra.insert("removalSource".into(), json!({
                "setup": removal.position.id, "operation": removal.operation, "review": review,
            }));
            self.commit(next).await?;
            return Ok(Some(review));
        }
        // (Its main can be one this computer never followed.)
        if next.setup()?.position != removal.position {
            next.follow_out(&removal.position, &removal.sign, &removal.primary)?;
        }
        if removal.wipe {
            next.extra.insert("localWipe".into(), json!(wipe::member::MemberWipe {
                setup: removal.position.id,
                operation: removal.operation,
                primary: removal.primary,
                source: self.own()?.public.clone(),
            }));
            self.commit(next).await?;
            self.next = Some(Instant::now());
            return Ok(None);
        }
        next.extra.shift_remove("removalSource");
        next.extra.insert("localUnlink".into(), json!(LocalUnlink {
            setup: removal.position.id,
            operation: removal.operation,
            primary: removal.primary,
            completed: false,
            left: removal.left,
            until: None,
        }));
        self.commit(next).await?;
        self.tell_unlinks_now();
        self.resume_local_unlink().await?;
        Ok(None)
    }

    fn local_unlink(&self) -> Result<Option<LocalUnlink>, Error> {
        self.link
            .extra
            .get("localUnlink")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid("local unlink journal"))
    }

    pub(super) async fn resume_local_unlink(&mut self) -> Result<(), Error> {
        let removing = crate::leaving::asked(self.files.root());
        let Some(mut pending) = self.local_unlink()? else {
            return Ok(());
        };
        let Some(host) = Host::from_text(&pending.primary.key, &pending.primary.address) else {
            return Err(Error::Invalid("unlink issuer"));
        };
        if !pending.completed {
            let files = self.files.clone();
            let before = self.link.clone();
            let position = before.setup()?.clone();
            if position.role != Role::Member
                || position.position.id != pending.setup
                || position.position.primary != pending.primary.key
            {
                return Err(Error::Conflict);
            }
            let kind = self.kind;
            pending.completed = true;
            pending.until = Some(crate::lease::wall() + TELLS_FOR);
            let saved = pending.clone();
            let next = tokio::task::spawn_blocking(move || {
                // (A Mac keeps its sign-ins: they're its person's own, and go only with Kuvo itself.)
                let cleared = match kind {
                    _ if removing => cleanup::clear_stores(&files),
                    ComputerKind::Mac => Ok(()),
                    ComputerKind::Machine => cleanup::clear(&files),
                };
                cleared.map_err(|source| Error::File {
                    action: "clearing credentials at",
                    path: files.path(""),
                    source,
                })?;
                let mut after = released(&files, &before, kind)?;
                after.extra.insert("localUnlink".into(), json!(saved));
                Ok::<_, Error>(after)
            })
            .await
            .map_err(|_| Error::Invalid("unlink cleanup task"))??;
            self.commit(next).await?;
            self.lease.seen = None;
            self.exports.clear();
            self.manifests.clear();
            self.pending_tips.clear();
        }
        // (That one may have left it with the relay by now, and be gone.)
        let now = crate::lease::wall();
        let last = pending.until.is_some_and(|until| until <= now);
        let ends = (pending.left || last || self.unlink_tries > 0) && self.say_unlinked(&pending).await || last;
        if ends {
            let mut next = self.link.clone();
            next.extra.shift_remove("localUnlink");
            self.commit(next).await?;
            self.next = Some(Instant::now());
        } else if pending.until.is_none() {
            // (Written by an earlier Kuvo.)
            pending.until = Some(now + TELLS_FOR);
            let mut next = self.link.clone();
            next.extra.insert("localUnlink".into(), json!(pending));
            self.commit(next).await?;
        }
        self.send_removal(
            &host,
            json!({"done": pending.operation, "setup": pending.setup, "kept": ends}),
        )
        .await;
        Ok(())
    }

    async fn send_removal(&self, target: &Host, message: Value) {
        if let Some(network) = &self.network {
            let _ = network
                .sender
                .removal(target.clone(), Envelope(object(message)))
                .await;
        }
    }
}

/// The link of a computer that's let go of its setup, with a setup of its own and what it keeps.
pub(crate) fn released(files: &crate::storage::Files, before: &Link, kind: ComputerKind) -> Result<Link, Error> {
    let position = before.setup()?.clone();
    let identity = crate::model::Identity::read(before)?;
    let personalities = crate::preferences::library(files, before)?;
    crate::preferences::keep_local_library(files, &personalities)?;
    let mut after = released_link(before, &position, &identity.public);
    crate::installer::released::keep_baseline(files, &mut after);
    super::bootstrap(files, &mut after, &identity, kind)?;
    let new_setup = after.setup()?.position.id.clone();
    after.extra.insert("releasedSetup".into(), json!(new_setup));
    Ok(after)
}
