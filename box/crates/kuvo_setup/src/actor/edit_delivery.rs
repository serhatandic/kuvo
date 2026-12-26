use serde_json::{Value, json};

use tokio::sync::oneshot;

use super::{Owner, Response};
use crate::{Error, edits, lease};

/// How many edits that wait go to the main computer at once: any number can wait.
const AT_ONCE: usize = 50;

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

    pub(super) async fn deliver_edit(
        &mut self,
        outgoing: &mut edits::Outgoing,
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
        } else if let Some(peer) = self.host(&outgoing.owner) {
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
        let mut waiting = edits::waiting(&self.files)?;
        // (The rest the next time, and then these again: one that's never answered holds up no other.)
        let from = waiting.partition_point(|row| row.turn() <= self.edits_told);
        if from < waiting.len() {
            waiting.drain(..from);
        }
        waiting.truncate(AT_ONCE);
        for mut outgoing in waiting {
            self.edits_told = outgoing.turn();
            self.deliver_edit(&mut outgoing).await?;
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
            && self
                .link
                .setup()
                .is_ok_and(|current| current.position.id == setup)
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
