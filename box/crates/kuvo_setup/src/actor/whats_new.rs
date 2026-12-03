//! What's New acknowledgements are kept by the main computer and replicated to
//! the others. The local Help record is still kept when the main is older or away.

use std::{collections::BTreeSet, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use serde_json::json;

use super::{Owner, Response, SetupHandle, computer_requests::ComputerRequest};
use crate::{
    Error, SharedKind, WHATS_NEW_FEATURE,
    edits::Submitter,
    model::{Link, Role},
    storage::Files,
};

pub(super) fn kept(link: &Link) -> BTreeSet<String> {
    link.value(SharedKind::SetupWhatsNewSeen)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

// Only explicitly acknowledged releases go here, never first-run suppression.
// A member may acknowledge while its main is away or still runs older Kuvo.
const PENDING: &str = "run/whats-new-pending.json";
const RETRY: Duration = Duration::from_secs(25);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct PendingSeen {
    setup: String,
    versions: BTreeSet<String>,
}

pub(super) fn read_pending(files: &Files) -> Option<PendingSeen> {
    files.read(PENDING).unwrap_or_else(|error| {
        eprintln!("reading pending What's New acknowledgements: {error}");
        None
    })
}

impl SetupHandle {
    /// Whether this release was already acknowledged anywhere in the setup.
    pub fn whats_new_seen(&self, version: &str) -> bool {
        self.views.borrow().whats_new_seen.contains(version)
    }

    /// Best effort: the Help route keeps its local record regardless, including
    /// when the main does not yet understand the shared record.
    pub async fn mark_whats_new_seen(&self, version: &str) {
        if self.whats_new_seen(version) {
            return;
        }
        match self
            .request_command(super::Command::WhatsNewSeen {
                version: version.to_owned(),
            })
            .await
        {
            Ok(answer) if answer.status == 200 => {}
            Ok(answer) => eprintln!("keeping What's New for the setup: {}", answer.value),
            Err(error) => eprintln!("keeping What's New for the setup: {error}"),
        }
    }
}

impl Owner {
    pub(super) async fn whats_new_seen(
        &mut self,
        version: String,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let Ok(setup) = self.link.setup() else {
            let _ = reply.send(Ok(Response::ok(json!({}))));
            return;
        };
        let scope = setup.position.id.clone();
        let mut pending = self
            .pending_whats_new
            .clone()
            .filter(|pending| pending.setup == scope)
            .unwrap_or(PendingSeen {
                setup: scope,
                versions: BTreeSet::new(),
            });
        pending.versions.insert(version.clone());
        if let Err(error) = self.files.write(PENDING, &pending) {
            eprintln!("keeping pending What's New: {error}");
        }
        self.pending_whats_new = Some(pending);
        self.next_whats_new_offer = Some(Instant::now() + RETRY);
        self.share_whats_new(version, reply).await;
    }

    async fn share_whats_new(
        &mut self,
        version: String,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let answer = match self
            .link
            .setup()
            .map(|setup| (setup.role, setup.position.primary.clone()))
        {
            Err(_) => Ok(Response::ok(json!({}))),
            Ok((Role::Primary, _)) => self.keep_whats_new_seen(version).await,
            Ok((Role::Member, primary)) => {
                let can_share = kuvo_wire::keys::decode_exact::<32>(&primary)
                    .is_some_and(|key| self.knows_feature(&key, WHATS_NEW_FEATURE));
                if can_share {
                    let request = ComputerRequest::WhatsNewSeen { version };
                    if let Err(error) = self
                        .begin_computer_request(request, Submitter::Computer, reply)
                        .await
                    {
                        eprintln!("passing What's New to the main computer: {error}");
                    }
                    return;
                }
                // Unknown or older main: the local record holds, and the pending
                // acknowledgement will be offered when that main supports it.
                Ok(Response::ok(json!({})))
            }
        };
        let _ = reply.send(answer);
    }

    /// Retry only while explicit acknowledgements await the setup's copy. Stop
    /// once replicated, or if the computer has since left that setup.
    pub(super) async fn offer_whats_new(&mut self) -> Result<(), Error> {
        let Some(mut pending) = self.pending_whats_new.clone() else {
            self.next_whats_new_offer = None;
            return Ok(());
        };
        self.next_whats_new_offer = Some(Instant::now() + RETRY);
        if self
            .link
            .setup()
            .is_ok_and(|setup| setup.position.id == pending.setup)
        {
            let shared = kept(&self.link);
            pending.versions.retain(|version| !shared.contains(version));
        } else {
            pending.versions.clear();
        }
        let Some(version) = pending.versions.first().cloned() else {
            self.files.remove(PENDING)?;
            self.pending_whats_new = None;
            self.next_whats_new_offer = None;
            return Ok(());
        };
        if self
            .pending_whats_new
            .as_ref()
            .is_some_and(|old| old.versions != pending.versions)
        {
            self.files.write(PENDING, &pending)?;
            self.pending_whats_new = Some(pending);
        }
        let (reply, _receiver) = tokio::sync::oneshot::channel();
        self.share_whats_new(version, reply).await;
        Ok(())
    }

    pub(super) async fn keep_whats_new_seen(&mut self, version: String) -> Result<Response, Error> {
        if version.is_empty() || version.len() > 100 {
            return Err(Error::Invalid(
                "Say which version What's New was shown for.",
            ));
        }
        // Keep each release: computers can briefly run different versions.
        let mut seen = kept(&self.link);
        if seen.insert(version) {
            self.save(SharedKind::SetupWhatsNewSeen, json!(seen), None, None)
                .await?;
        }
        Ok(Response::ok(json!({})))
    }
}
