//! The setup's Work Queue switch is saved by the main; each computer keeps a
//! copy beside its (independent) local visibility preference.

use serde_json::json;

use super::{changes, Owner, Response, SetupHandle, computer_requests::ComputerRequest};
use crate::{
    Error, SharedKind,
    edits::Submitter,
    model::{Link, Role},
    storage::Files,
};
use kuvo_store::queue_preferences;

pub(super) const FEATURE: &str = kuvo_peers::setup_lists::SETUP_QUEUE_USE;

fn kept(link: &Link) -> Option<bool> {
    link.value(SharedKind::SetupQueueUse)
        .and_then(|value| value["enabled"].as_bool())
}

pub(super) fn revision(link: &Link) -> Option<(String, u64)> {
    let setup = link.setup().ok()?;
    let sequence = link
        .value(SharedKind::SetupQueueUse)
        .and_then(|_| link.shared.get(&SharedKind::SetupQueueUse))
        .map_or(0, |entry| entry.sequence);
    Some((setup.position.id.clone(), sequence))
}

fn write(files: &Files, enabled: bool) -> Result<(), Error> {
    queue_preferences::write_use_work_queue(files.root(), enabled).map_err(|source| Error::File {
        action: "saving",
        path: files.path(queue_preferences::FILE),
        source,
    })
}

pub(super) fn mirror(files: &Files, link: &Link) -> Result<(), Error> {
    if link.setup().is_ok() {
        let enabled = kept(link).unwrap_or(true);
        if queue_preferences::read_use_work_queue(files.root()).ok() != Some(enabled) {
            write(files, enabled)?;
        }
    }
    Ok(())
}

impl SetupHandle {
    /// Changes the Work Queue switch for this setup (or only this computer
    /// outside a setup); a member asks the main to save it.
    pub async fn change_queue_use(&self, enabled: bool) -> Result<(), kuvo_server::Refusal> {
        use http::StatusCode;
        let answer = self
            .request_command(super::Command::QueueUse { enabled })
            .await
            .map_err(|error| {
                kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
            })?;
        if answer.status != 200 {
            return Err(kuvo_server::Refusal::new(
                StatusCode::from_u16(answer.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                answer.value["message"]
                    .as_str()
                    .unwrap_or("Your main computer couldn't save the Work Queue preference."),
            ));
        }
        // Only the setup actor writes the mirror. Wait for the acknowledged
        // revision (or a newer one) rather than writing from this route after
        // a newer shared copy may already have reached it.
        if let (Some(id), Some(sequence)) = (
            answer.value["setup"].as_str(),
            answer.value["sequence"].as_u64(),
        ) {
            let mut views = self.views.clone();
            let reached = tokio::time::timeout(
                std::time::Duration::from_secs(25),
                views.wait_for(|view| {
                    view.queue_use_revision
                        .as_ref()
                        .is_none_or(|(scope, revision)| scope != id || *revision >= sequence)
                }),
            )
            .await;
            let current = reached.ok().and_then(Result::ok).ok_or_else(|| kuvo_server::Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "The main computer saved the preference, but its copy hasn't reached this computer yet."
            ))?;
            if current
                .queue_use_revision
                .as_ref()
                .is_none_or(|(scope, _)| scope != id)
            {
                return Err(kuvo_server::Refusal::new(
                    StatusCode::CONFLICT,
                    "The setup changed before the preference reached this computer.",
                ));
            }
        }
        Ok(())
    }
}

impl Owner {
    pub(super) async fn queue_use(
        &mut self,
        enabled: bool,
        seen: Option<u64>,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let answer = match self
            .link
            .setup()
            .map(|setup| (setup.role, setup.position.primary.clone()))
        {
            Err(_) => write(&self.files, enabled).map(|()| Response::ok(json!({}))),
            Ok((Role::Primary, _)) => self.keep_queue_use(enabled, seen).await,
            Ok((Role::Member, primary)) => {
                if kuvo_wire::keys::decode_exact::<32>(&primary)
                    .is_some_and(|key| self.lacks_feature(&key, FEATURE))
                {
                    Ok(Response {
                        status: 409,
                        value: json!({"message":"Your main computer needs a newer version of Kuvo to change the Work Queue preference from here. It updates by itself: try again once it has."}),
                    })
                } else {
                    if let Err(error) = self
                        .begin_computer_request(
                            ComputerRequest::QueueUse { enabled, seen },
                            Submitter::Computer,
                            reply,
                        )
                        .await
                    {
                        eprintln!(
                            "passing the Work Queue preference to the main computer: {error}"
                        );
                    }
                    return;
                }
            }
        };
        let _ = reply.send(answer);
    }

    /// (With `seen`, only in the place of that change of it.)
    pub(super) async fn keep_queue_use(&mut self, enabled: bool, seen: Option<u64>) -> Result<Response, Error> {
        if kept(&self.link) != Some(enabled) {
            if changes::since(&self.link, SharedKind::SetupQueueUse, seen) {
                return Ok(changes::outrun());
            }
            self.save(
                SharedKind::SetupQueueUse,
                json!({"enabled": enabled}),
                None,
                None,
            )
            .await?;
        } else {
            // A member may ask for a choice the main already has before its
            // accepted copy arrives. Re-offer it as well.
            self.publish(false).await?;
        }
        // Recheck the local copy even for an idempotent request; a previous
        // mirror write may have failed on disk. A member can now wait for this
        // revision to be reflected in its own accepted copy.
        mirror(&self.files, &self.link)?;
        let (setup, sequence) = revision(&self.link).ok_or(Error::Conflict)?;
        Ok(Response::ok(json!({"setup":setup,"sequence":sequence})))
    }
}
