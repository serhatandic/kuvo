//! The analytics switch and the setup's random ID, kept for all its computers the way the time
//! zone is. Any computer may change the switch: a member passes the change to the main computer.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Owner, Response, SetupHandle, computer_requests::ComputerRequest};
use crate::{Error, SharedKind, edits::Submitter, model::Role};

/// What the setup keeps: whether analytics are on, and the ID its computers send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupAnalytics {
    pub enabled: bool,
    /// The first-launch note was shown on one of the setup's computers: nothing is recorded before.
    #[serde(default)]
    pub noted: bool,
    pub setup_id: String,
}

/// The setup's analytics as this computer sees them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shared {
    /// Not in a setup, or its value hasn't reached this computer: its own holds.
    Local,
    Kept(SetupAnalytics),
    /// There, but unreadable: counts as off.
    Unreadable,
}

impl Shared {
    pub(crate) fn of(value: Option<&serde_json::Value>) -> Self {
        match value.map(|value| serde_json::from_value::<SetupAnalytics>(value.clone())) {
            None => Self::Local,
            Some(Ok(kept)) if valid_id(&kept.setup_id) => Self::Kept(kept),
            Some(_) => Self::Unreadable,
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl SetupHandle {
    pub fn analytics(&self) -> Shared {
        self.views.borrow().analytics.clone()
    }

    /// Set the switch for all the setup's computers (`set`), say the first-launch note was shown
    /// (`noted`), or only make sure the setup has its value, from this computer's own (`local`)
    /// where it has none yet. Whether the switch is
    /// the setup's (`true`) or this computer's alone for now; the main computer's words if not.
    pub async fn change_analytics(
        &self,
        set: Option<bool>,
        noted: bool,
        local: SetupAnalytics,
    ) -> Result<bool, String> {
        let answer = self
            .request_command(super::Command::Analytics { set, noted, local })
            .await
            .map_err(|error| error.to_string())?;
        if answer.status != 200 {
            return Err(answer.value["message"]
                .as_str()
                .unwrap_or("Your main computer couldn't change it now.")
                .to_owned());
        }
        Ok(answer.value["setupWide"] == true)
    }
}

impl Owner {
    pub(super) async fn analytics(
        &mut self,
        set: Option<bool>,
        noted: bool,
        local: SetupAnalytics,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let answer = match self.link.setup().map(|setup| (setup.role, setup.position.primary.clone())) {
            Err(_) => Ok(alone()),
            Ok((Role::Primary, _)) => self.keep_analytics(set, noted, local).await,
            Ok((Role::Member, primary)) => match (set, noted) {
                (None, false) => Ok(Response::ok(json!({
                    "setupWide": matches!(self.handle.analytics(), Shared::Kept(_)),
                }))),
                (enabled, noted) => {
                    let main_reads_it = kuvo_wire::keys::decode_exact::<32>(&primary)
                        .is_some_and(|key| self.knows_analytics(&key));
                    if !main_reads_it {
                        // An older main computer: the switch holds here, so turning it off
                        // always works.
                        Ok(alone())
                    } else {
                        let request = ComputerRequest::Analytics { enabled, noted };
                        if let Err(error) =
                            self.begin_computer_request(request, Submitter::Computer, reply).await
                        {
                            eprintln!("passing the analytics switch to the main computer: {error}");
                        }
                        return;
                    }
                }
            },
        };
        let _ = reply.send(answer);
    }

    /// On the main computer: the switch as set, keeping the setup's ID.
    pub(super) async fn keep_analytics(
        &mut self,
        set: Option<bool>,
        noted: bool,
        local: SetupAnalytics,
    ) -> Result<Response, Error> {
        let before = match Shared::of(self.link.value(SharedKind::SetupAnalytics)) {
            Shared::Kept(kept) => Some(kept),
            Shared::Local | Shared::Unreadable => None,
        };
        let after = SetupAnalytics {
            enabled: set.or(before.as_ref().map(|kept| kept.enabled)).unwrap_or(local.enabled),
            noted: noted || before.as_ref().map_or(local.noted, |kept| kept.noted),
            setup_id: before.as_ref().map_or(local.setup_id, |kept| kept.setup_id.clone()),
        };
        if before.as_ref() != Some(&after) {
            self.save(SharedKind::SetupAnalytics, json!(after), None, None).await?;
        }
        Ok(Response::ok(json!({"setupWide": true})))
    }
}

fn alone() -> Response {
    Response::ok(json!({"setupWide": false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_setup_value_that_cant_be_read_counts_as_off() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(Shared::of(None), Shared::Local);
        assert_eq!(
            Shared::of(Some(&json!({"enabled": false, "setupId": id}))),
            Shared::Kept(SetupAnalytics { enabled: false, noted: false, setup_id: id.into() })
        );
        for broken in [json!({"enabled": "no", "setupId": id}), json!({"enabled": true}), json!({"enabled": true, "setupId": "me@example.com"}), json!(null)] {
            assert_eq!(Shared::of(Some(&broken)), Shared::Unreadable, "{broken}");
        }
    }

    #[test]
    fn a_kind_a_newer_computer_added_is_skipped_not_refused() {
        let link: crate::model::Link = serde_json::from_value(json!({
            "shared": {
                "setupTimeZone": {"sequence": 2, "value": {"zone": "Europe/Istanbul"}},
                "setupSomethingLater": {"sequence": 1, "value": {}},
            },
            "sharedOutcomes": {
                "op_a": {"kind": "setupSomethingLater", "epoch": 1, "sequence": 1, "baseRevision": 0, "proposal": "p", "status": "committed"},
                "op_b": {"kind": "setupTimeZone", "epoch": 1, "sequence": 2, "baseRevision": 1, "proposal": "p", "status": "committed"},
            },
        }))
        .unwrap();
        assert_eq!(link.shared.keys().collect::<Vec<_>>(), [&SharedKind::SetupTimeZone]);
        assert_eq!(link.shared_outcomes.keys().collect::<Vec<_>>(), ["op_b"]);
    }
}
