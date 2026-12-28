use serde_json::{Value, json};

use tokio::{
    sync::oneshot,
    time::{Duration, Instant},
};

use super::{Owner, Response};
use crate::{Error, edits, lease};

/// How many edits that wait go to the main computer at once: any number can wait.
const AT_ONCE: usize = 50;
const FIRST: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct Retry {
    pause: Duration,
    // The first mail may precede the announcement. Wake for it once,
    // not for each message in the same exchange.
    heard: bool,
}

impl Retry {
    pub(super) fn waiting(&self) -> bool {
        !self.pause.is_zero() && !self.heard
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Main {
    Available,
    Unknown,
    Hold,
}

impl Owner {
    pub(super) async fn seed_ring_pin_preferences(&mut self) -> Result<(), Error> {
        let kind = crate::SharedKind::SetupUsageDisplay;
        if self.link.value(kind).is_none()
            && let Some(value) = crate::ring_pins::initial_preferences(
                &self.files, &self.link.setup()?.position.id,
            )?
        {
            self.save(kind, value, Some(0), None).await?;
        }
        Ok(())
    }

    pub(super) async fn settle_edit(&mut self, envelope: &edits::Envelope) -> Result<Option<Value>, Error> {
        if self.link.setup()?.position.id != envelope.setup || self.can_write().is_err() {
            return Ok(None);
        }
        let op = &envelope.edit.operation;
        if envelope.edit.reference.kind == crate::SharedKind::SetupUsageDisplay
            && envelope.edit.fields.as_ref().is_some_and(|fields| fields.contains_key(crate::ring_pins::UNIT) || fields.contains_key("pauseCaps"))
            && envelope.can_edit(&self.link)
            && self.seed_ring_pin_preferences().await.is_err()
        {
            return Ok(Some(edits::interrupted(
                op, "The main computer couldn't keep its usage preferences. Try again.",
            )));
        }
        let (next, receipt) = match edits::apply(&self.files, &self.link, self.own()?, envelope) {
            Ok(result) => result,
            Err(Error::Capacity) => {
                return Ok(Some(json!({
                    "operation": op, "status": "capacity", "message": "This edit exceeds the setup’s saved preference capacity.",
                })));
            }
            Err(Error::Conflict) => {
                return Ok(Some(edits::interrupted(
                    op,
                    "That operation id was already used for a different edit.",
                )));
            }
            Err(Error::Invalid(_)) => {
                return Ok(Some(edits::interrupted(
                    op,
                    edits::NOT_EDITABLE,
                )));
            }
            Err(error) => return Err(error),
        };
        if let Some(next) = next {
            self.commit(next).await?;
            if let Err(error) = self.publish(false).await {
                eprintln!("publishing accepted setup edit: {error}");
            }
            if let Err(error) = self.try_primary_bot().await {
                eprintln!("deciding Chief after a setup edit: {error}");
            }
        }
        Ok(Some(receipt))
    }

    fn edit_destination(&self) -> Main {
        let Ok(setup) = self.link.setup() else { return Main::Unknown };
        let key = &setup.position.primary;
        if self.identity.as_ref().is_some_and(|own| own.public == *key) {
            return Main::Available;
        }
        let Some(peers) = self.handle.heard.get() else {
            // The resident starts before the view of saved absences is
            // attached. Standalone tools have no directory to wait for.
            return if self.directory_expected { Main::Hold } else { Main::Unknown };
        };
        let view = peers.view();
        if view.peer_is_away(key, peers.now()) {
            Main::Hold
        } else if view.relay_connected && view.confirmed_announcement(key).is_some() {
            Main::Available
        } else {
            Main::Unknown
        }
    }

    /// Removals and changes made alone also require a lease and a
    /// confirmed announcement. A stale announcement no longer suffices.
    pub(super) fn can_report_to_main(&self) -> bool {
        self.main_available() && self.edit_destination() == Main::Available
    }

    pub(super) fn wake_edits(&mut self) {
        self.edit_retry = Retry::default();
        self.next_edits = Some(Instant::now());
        self.next_reports = self.next_edits;
    }

    pub(super) fn main_heard(&mut self) {
        if self.edit_retry.waiting() {
            self.wake_edits();
            self.edit_retry.heard = true;
        }
    }

    pub(super) fn main_view_changed(&mut self) {
        if self.next_reports.is_some() {
            self.next_reports = Some(Instant::now());
        }
        if self.next_edits.is_none() { return; }
        if self.edit_destination() == Main::Hold {
            // Even if it returns before our first retry, wake on its return.
            self.edit_retry.pause = self.edit_retry.pause.max(FIRST);
            self.edit_retry.heard = false;
        } else {
            self.main_heard();
        }
    }

    /// One pause per pass, however many rows it visited. Keep checking
    /// even an absent main in case a return notification was missed.
    fn retry_edits(&mut self, main: Main) {
        let retry = &mut self.edit_retry;
        retry.pause = match main {
            Main::Available => Duration::ZERO,
            Main::Unknown | Main::Hold => (retry.pause * 2).clamp(FIRST, LONGEST),
        };
        // Coalesce mail only during the first pause after contact. If
        // the view still says away, its update must wake us again.
        retry.heard = retry.heard && main == Main::Unknown && retry.pause == FIRST;
        let due = Instant::now() + retry.pause.max(FIRST);
        self.next_edits = Some(self.next_edits.map_or(due, |at| at.min(due)));
    }

    /// A new submission gets a fresh attempt independently of the file watcher.
    pub(super) async fn deliver_edit(
        &mut self,
        outgoing: &mut edits::Outgoing,
    ) -> Result<(), Error> {
        let main = self.edit_destination();
        let result = self.try_edit(outgoing, main).await;
        // A failed receipt write can leave the on-disk edit pending even
        // after the main computer accepted it.
        if result.is_err() || outgoing.queued_edit.is_some() {
            self.edit_retry = Retry::default();
            self.retry_edits(main);
        }
        result
    }

    async fn try_edit(
        &mut self,
        outgoing: &mut edits::Outgoing,
        main: Main,
    ) -> Result<(), Error> {
        let Some(mut envelope) = outgoing.queued_edit.clone() else {
            return Ok(());
        };
        let setup = &self.link.setup()?.position;
        if outgoing.setup != setup.id {
            return Ok(());
        }
        if outgoing.owner != setup.primary {
            outgoing.owner = setup.primary.clone();
            outgoing.keep(&self.files)?;
        }
        if outgoing.owner == self.own()?.public {
            if let Some(receipt) = self.settle_edit(&envelope).await? {
                self.edit_settled(outgoing, receipt)?;
            }
        } else if main != Main::Hold
            && let Some(peer) = self.host(&outgoing.owner)
        {
            envelope.replay_only = !outgoing.submitter.current(&self.link);
            self.send(
                &peer,
                json!({"scopedOfflineEdit": envelope, "at": lease::wall()}),
            )
            .await;
        }
        Ok(())
    }

    pub(super) async fn flush_edits(&mut self) -> Result<(), Error> {
        if self.link.setup().is_err() || self.identity.is_none() {
            return Ok(());
        }
        let result = self.send_waiting().await;
        if result.is_err() {
            self.retry_edits(self.edit_destination());
        }
        result
    }

    async fn send_waiting(&mut self) -> Result<(), Error> {
        let mut waiting = edits::waiting(&self.files)?;
        // (The rest the next time, and then these again: one that's never answered holds up no other.)
        let total = waiting.len();
        let from = waiting.partition_point(|row| row.turn() <= self.edits_told);
        if from < waiting.len() {
            waiting.drain(..from);
        }
        waiting.truncate(AT_ONCE);
        let mut pending = waiting.len() < total;
        let mut main = Main::Available;
        for mut outgoing in waiting {
            main = self.edit_destination();
            if main == Main::Hold {
                // Don't rotate past a batch that never went out.
                pending = true;
                break;
            }
            self.edits_told = outgoing.turn();
            self.try_edit(&mut outgoing, main).await?;
            pending |= outgoing.queued_edit.is_some();
        }
        if pending {
            self.retry_edits(main);
        } else {
            self.edit_retry = Retry::default();
        }
        Ok(())
    }

    pub(super) async fn receive_edit(&mut self, from: &str, value: &Value) -> Result<(), Error> {
        let envelope = edits::Envelope::read(value, from)?;
        if let Some(receipt) = self.settle_edit(&envelope).await?
            && let Some(peer) = self.host(from)
        {
            self.send(&peer, json!({"offlineEditReceipt": {"setup": envelope.setup, "receipt": receipt}, "at": lease::wall()})).await;
        }
        Ok(())
    }

    /// Files what the main computer made of an edit, and tells who waits for it here.
    fn edit_settled(&mut self, outgoing: &mut edits::Outgoing, receipt: Value) -> Result<(), Error> {
        outgoing.finish(&self.files, receipt)?;
        if let Some(waiting) = outgoing.receipt["operation"].as_str().and_then(|operation| self.waiting_edits.remove(operation)) {
            let _ = waiting.send(Ok(outgoing.answer()));
        }
        Ok(())
    }

    /// Answers `reply` once the main computer has settled `operation`, an edit made here.
    pub(super) fn await_edit(&mut self, operation: String, reply: oneshot::Sender<Result<Response, Error>>) {
        let answer = match edits::read_outgoing(&self.files, &operation) {
            Ok(Some(row)) if row.queued_edit.is_some() => {
                self.waiting_edits.retain(|_, waiting| !waiting.is_closed());
                self.waiting_edits.insert(operation, reply);
                return;
            }
            Ok(Some(row)) => Ok(row.answer()),
            Ok(None) => Err(Error::Conflict),
            Err(error) => Err(error),
        };
        let _ = reply.send(answer);
    }

    pub(super) fn receive_edit_receipt(&mut self, from: &str, value: &Value) -> Result<(), Error> {
        if let Some((setup, operation, receipt)) = edits::received_receipt(value)
            // An untried row may still name the previous main.
            && self.link.setup().is_ok_and(|current| {
                current.position.id == setup && current.position.primary == from
            })
            && let Some(mut outgoing) = edits::read_outgoing(&self.files, operation)?
            && outgoing.setup == setup
            && outgoing.owner == from
        {
            self.edit_settled(&mut outgoing, receipt)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "edit_relay_tests.rs"]
mod relay_tests;

#[cfg(test)]
mod tests {
    use super::super::replication::marketplace_replication_tests::pair;
    use super::*;
    use crate::{SharedKind, auto_archive};

    /// Both parts of the archive setting changed on the member `Desk`: the owners of both
    /// computers, the one edit Desk keeps for the main one, and the answer it waits for.
    async fn changed(root: &std::path::Path, fields: Value) -> (Owner, Owner, edits::Outgoing, oneshot::Receiver<Result<Response, Error>>) {
        let (main, member) = pair(root).await;
        let ((mut main, _), (mut member, _)) = (main.owner(None).unwrap(), member.owner(None).unwrap());
        main.lease.hold(&main.link);
        let view = edits::view(&member.files, &member.link, edits::Target { kind: SharedKind::SetupUsageDisplay }, false).unwrap();
        let edit = edits::Edit::read(json!({
            "ref": {"kind": "setupUsageDisplay"}, "operation": "op_archive", "baseRevision": view["revision"], "fields": fields,
        })).unwrap();
        let outgoing = edits::Outgoing::stage(&member.files, &member.link, &member.own().unwrap().public, edit, edits::Submitter::Computer).unwrap();
        let (reply, answer) = oneshot::channel();
        member.await_edit(outgoing.receipt["operation"].as_str().unwrap().to_owned(), reply);
        (main, member, outgoing, answer)
    }

    async fn answered(main: &mut Owner, member: &mut Owner, outgoing: &edits::Outgoing) -> Value {
        let envelope = outgoing.queued_edit.as_ref().unwrap();
        let receipt = main.settle_edit(envelope).await.unwrap().unwrap();
        let from = main.own().unwrap().public.clone();
        member.receive_edit_receipt(&from, &json!({"setup": envelope.setup, "receipt": receipt})).unwrap();
        receipt
    }

    #[tokio::test]
    async fn an_offline_edit_gets_another_delivery_even_without_a_file_notification() {
        use crate::actor::Command;

        let root = tempfile::tempdir().unwrap();
        let (main, member) = pair(root.path()).await;
        let (mut main, _) = main.owner(None).unwrap();
        let (mut member, _) = member.owner(None).unwrap();
        // Idle after the startup scan, with no relay and no file watcher.
        member.next_edits = None;
        let target = edits::Target { kind: SharedKind::SetupUsageNotices };
        let before = edits::view(&member.files, &member.link, target, false).unwrap();
        let edit = edits::Edit::read(json!({
            "ref": target, "operation": "usage-quiet", "baseRevision": before["revision"],
            "fields": {"underTenPercent": "never"},
        })).unwrap();
        let pending = member.execute(Command::SubmitEdit(edit, edits::Submitter::Computer)).await.unwrap();
        assert_eq!(pending.status, 202);
        let waiting = edits::waiting(&member.files).unwrap();
        assert_eq!(waiting.len(), 1);
        let due = member.next_edits.expect("nothing will send the saved edit again");
        assert!(due <= Instant::now() + Duration::from_secs(5));
        // The first retry can also miss. Keep the same operation scheduled
        // until the main computer answers.
        member.next_edits = None;
        member.flush_edits().await.unwrap();
        assert_eq!(member.edits_told, waiting[0].turn());
        assert!(member.next_edits.is_some());
        main.lease.hold(&main.link);
        assert_eq!(answered(&mut main, &mut member, &waiting[0]).await["status"], "committed");
        assert_eq!(main.link.value(target.kind).unwrap()["underTenPercent"], "never");
        assert!(edits::waiting(&member.files).unwrap().is_empty());
        member.next_edits = None;
        member.flush_edits().await.unwrap();
        assert!(member.next_edits.is_none());
    }

    #[tokio::test]
    async fn a_failed_receipt_write_keeps_the_same_edit_due() {
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let (mut main, _, mut outgoing, _) = changed(root.path(), json!({auto_archive::DAYS: 30})).await;
        outgoing.keep(&main.files).unwrap();
        main.next_edits = None;
        // Block the receipt write after the pending edit was read.
        let outbox = main.files.path("run/owned-data/edit-outbox");
        let saved = root.path().join("saved");
        fs::rename(&outbox, &saved).unwrap();
        fs::write(&outbox, []).unwrap();
        assert!(main.deliver_edit(&mut outgoing).await.is_err());
        assert_eq!(outgoing.receipt["status"], "committed");
        assert!(main.next_edits.is_some());
        let sequence = main.link.shared[&SharedKind::SetupUsageDisplay].sequence;
        fs::remove_file(&outbox).unwrap();
        fs::rename(saved, outbox).unwrap();
        main.flush_edits().await.unwrap();
        assert_eq!(main.link.shared[&SharedKind::SetupUsageDisplay].sequence, sequence);
        assert!(edits::waiting(&main.files).unwrap().is_empty());
    }

    #[tokio::test]
    async fn one_edit_takes_both_parts_and_its_receipt_answers_who_waits() {
        let root = tempfile::tempdir().unwrap();
        let (mut main, mut member, outgoing, mut answer) = changed(root.path(), json!({auto_archive::DAYS: 30, auto_archive::MERGED: true})).await;
        assert!(answer.try_recv().is_err(), "nothing is said before the main computer answers");
        answered(&mut main, &mut member, &outgoing).await;
        assert_eq!(answer.await.unwrap().unwrap().status, 200);
        let units = &main.link.value(SharedKind::SetupUsageDisplay).unwrap()["units"];
        assert_eq!((&units[auto_archive::DAYS]["value"], &units[auto_archive::MERGED]["value"]), (&json!(30), &json!(true)));
    }

    #[tokio::test]
    async fn a_part_changed_meanwhile_leaves_the_other_as_it_was_too() {
        let root = tempfile::tempdir().unwrap();
        let (mut main, mut member, outgoing, answer) = changed(root.path(), json!({auto_archive::DAYS: 30, auto_archive::MERGED: true})).await;
        // (Seen by the main as the revision Desk read, then changed there.)
        for days in [Value::Null, json!(7)] {
            let view = edits::view(&main.files, &main.link, edits::Target { kind: SharedKind::SetupUsageDisplay }, false).unwrap();
            let edit = edits::Edit::read(json!({
                "ref": {"kind": "setupUsageDisplay"}, "operation": format!("op_{days}"), "baseRevision": view["revision"],
                "fields": {auto_archive::DAYS: days},
            })).unwrap();
            let mut own = edits::Outgoing::stage(&main.files, &main.link, &main.own().unwrap().public, edit, edits::Submitter::Computer).unwrap();
            main.deliver_edit(&mut own).await.unwrap();
        }
        assert_eq!(answered(&mut main, &mut member, &outgoing).await["status"], "refresh");
        assert_eq!(answer.await.unwrap().unwrap().status, 409);
        let units = &main.link.value(SharedKind::SetupUsageDisplay).unwrap()["units"];
        assert_eq!((&units[auto_archive::DAYS]["value"], units.get(auto_archive::MERGED)), (&json!(7), None));
    }

    /// (A setting this Kuvo doesn't know stands for one an older main computer doesn't.)
    #[tokio::test]
    async fn a_main_computer_whose_kuvo_doesnt_know_the_setting_says_so() {
        let root = tempfile::tempdir().unwrap();
        let (mut main, mut member, outgoing, answer) = changed(root.path(), json!({"addedLater": true})).await;
        answered(&mut main, &mut member, &outgoing).await;
        let answer = answer.await.unwrap().unwrap();
        assert_eq!((answer.status, answer.value["message"].as_str()), (409, Some(edits::NOT_EDITABLE)));
    }

    #[tokio::test]
    async fn an_edit_taken_back_is_never_sent_later() {
        let root = tempfile::tempdir().unwrap();
        let (_main, member, outgoing, _answer) = changed(root.path(), json!({auto_archive::DAYS: 30})).await;
        assert_eq!(edits::rows(&member.files).unwrap().len(), 1);
        assert!(edits::withdraw(&member.files, outgoing.receipt["operation"].as_str().unwrap()).unwrap().is_none());
        assert!(edits::rows(&member.files).unwrap().is_empty());
    }
}
