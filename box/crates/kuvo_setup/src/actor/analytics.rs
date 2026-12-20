//! The analytics switch and the setup's random ID, kept for all its computers the way the time
//! zone is. Any computer may change the switch: a member passes the change to the main computer.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Owner, Response, SetupHandle, computer_requests::ComputerRequest};
use crate::{Error, SharedKind, edits::Submitter, model::Role};

/// What the setup keeps: whether analytics are on, the ID its computers send, and the UTC day
/// that ID was made. (Fields a newer computer adds are skipped, not refused.)
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupAnalytics {
    pub enabled: bool,
    /// The first-launch note was shown on one of the setup's computers: nothing is recorded before.
    #[serde(default)]
    pub noted: bool,
    pub setup_id: String,
    /// The UTC day (`YYYY-MM-DD`) the setup's random ID was made (date only, never a time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_since: Option<String>,
    /// Counts the main computer's changes to this value: a computer's own "off" holds until the
    /// value it has from the main computer is at least the change that took it.
    #[serde(default)]
    pub revision: u64,
}

/// What the setup made of a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalyticsChanged {
    /// The switch is the setup's, not this computer's alone for now.
    pub setup_wide: bool,
    /// The setup's ID and which change of its value has it, as the main computer keeps it after
    /// the change (where it says).
    pub kept: Option<(String, u64)>,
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
            Some(Ok(mut kept)) if valid_id(&kept.setup_id) => {
                kept.setup_since = valid_day(kept.setup_since);
                Self::Kept(kept)
            }
            Some(_) => Self::Unreadable,
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_day(day: Option<String>) -> Option<String> {
    day.filter(|d| kuvo_telemetry::store::parse_utc_day(d).is_some())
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
    ) -> Result<AnalyticsChanged, String> {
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
        Ok(AnalyticsChanged {
            setup_wide: answer.value["setupWide"] == true,
            kept: answer.value["setupId"]
                .as_str()
                .zip(answer.value["revision"].as_u64())
                .map(|(id, revision)| (id.to_owned(), revision)),
        })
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

    /// On the main computer: the switch as set, keeping the setup's ID; and which change of the
    /// setup's value has it.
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
        let after = kept_after(before.as_ref(), set, noted, local);
        if before.as_ref() != Some(&after) {
            self.save(SharedKind::SetupAnalytics, json!(after), None, None).await?;
        }
        Ok(Response::ok(json!({"setupWide": true, "setupId": after.setup_id, "revision": after.revision})))
    }
}

/// The setup's value after a change. Sets apply in the order the main computer gets them (no
/// computer's clock is compared with another's): an "off" passed on late, from a computer that
/// couldn't reach the main computer, undoes an "on" made meanwhile. Each change counts.
fn kept_after(before: Option<&SetupAnalytics>, set: Option<bool>, noted: bool, local: SetupAnalytics) -> SetupAnalytics {
    let mut after = SetupAnalytics {
        enabled: set.or(before.map(|kept| kept.enabled)).unwrap_or(local.enabled),
        noted: noted || before.map_or(local.noted, |kept| kept.noted),
        setup_id: before.map_or(local.setup_id, |kept| kept.setup_id.clone()),
        setup_since: valid_day(before.and_then(|kept| kept.setup_since.clone()))
            .or_else(|| valid_day(local.setup_since)),
        revision: before.map_or(0, |kept| kept.revision),
    };
    let unchanged = before.is_some_and(|kept| (kept.enabled, kept.noted) == (after.enabled, after.noted));
    if !unchanged {
        after.revision += 1;
    }
    after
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
            Shared::Kept(SetupAnalytics {
                enabled: false,
                noted: false,
                setup_id: id.into(),
                setup_since: None,
                revision: 0,
            })
        );
        for broken in [json!({"enabled": "no", "setupId": id}), json!({"enabled": true}), json!({"enabled": true, "setupId": "me@example.com"}), json!(null)] {
            assert_eq!(Shared::of(Some(&broken)), Shared::Unreadable, "{broken}");
        }
    }

    /// #5603: sets apply in the order the main computer gets them, whatever the clocks: an "off"
    /// passed on late undoes an "on" kept meanwhile. Each change counts; the note's Keep On
    /// changes nothing else.
    #[test]
    fn the_main_keeps_sets_in_the_order_it_gets_them_and_counts_each_change() {
        let id = "0123456789abcdef0123456789abcdef";
        let local = || SetupAnalytics {
            enabled: true,
            noted: false,
            setup_id: "f".repeat(32),
            setup_since: Some("2026-12-07".into()),
            revision: 0,
        };
        let kept = |enabled, noted, revision| SetupAnalytics {
            enabled,
            noted,
            setup_id: id.into(),
            setup_since: Some("2026-11-01".into()),
            revision,
        };
        // The first value: a computer's own (off there), counted.
        let first = SetupAnalytics { enabled: false, ..local() };
        assert_eq!(kept_after(None, None, true, first.clone()), SetupAnalytics { noted: true, revision: 1, ..first });
        // Keep On answered: noted, counted, still on, keeping the setup's date.
        let start = kept(true, false, 4);
        let noted = kept_after(Some(&start), None, true, local());
        assert_eq!(noted, kept(true, true, 5));
        // Shown again: nothing changes, nothing counted.
        assert_eq!(kept_after(Some(&noted), None, true, local()), noted);
        // An off arrives, then an on, then a late off: each wins as it comes.
        let off = kept_after(Some(&noted), Some(false), false, local());
        assert_eq!(off, kept(false, true, 6));
        assert_eq!(kept_after(Some(&off), Some(false), false, local()), off, "the same off again");
        let on = kept_after(Some(&off), Some(true), false, local());
        assert_eq!(on, kept(true, true, 7));
        assert_eq!(kept_after(Some(&on), Some(false), false, local()), kept(false, true, 8));
    }

    #[test]
    fn setup_since_is_compatible_with_beta61_in_both_directions_and_backfills_once() {
        // Exact shape as released in 0.8.0-beta.61 (no `setupSince`, no `deny_unknown_fields`).
        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Beta61SetupAnalytics {
            enabled: bool,
            #[serde(default)]
            noted: bool,
            setup_id: String,
            #[serde(default)]
            revision: u64,
        }

        let id = "0123456789abcdef0123456789abcdef".to_owned();

        // Direction 1: new main writes `setupSince` (date only) -> beta.61 member reads it without
        // refusing or losing the switch, note-shown fact, setup ID, or revision.
        let new_value = SetupAnalytics {
            enabled: true,
            noted: true,
            setup_id: id.clone(),
            setup_since: Some("2026-11-01".into()),
            revision: 3,
        };
        let wire = serde_json::to_value(&new_value).unwrap();
        assert_eq!(wire["setupSince"], "2026-11-01");
        let beta_read: Beta61SetupAnalytics = serde_json::from_value(wire).unwrap();
        assert_eq!(
            beta_read,
            Beta61SetupAnalytics { enabled: true, noted: true, setup_id: id.clone(), revision: 3 }
        );

        // COMPAT(2027-03-11): Direction 2: beta.61 main writes old shape without `setupSince` -> new box reads it with
        // `setup_since: None` and preserves switch, noted, setup ID, and revision.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let old_wire = serde_json::to_value(&beta_read).unwrap();
        assert!(old_wire.get("setupSince").is_none());
        let Shared::Kept(read_old) = Shared::of(Some(&old_wire)) else {
            panic!("expected Shared::Kept");
        };
        assert_eq!(
            read_old,
            SetupAnalytics {
                enabled: true,
                noted: true,
                setup_id: id.clone(),
                setup_since: None,
                revision: 3,
            }
        );

        // Backfill on main: sets `setup_since` once without losing switch/noted/setup_id/revision.
        let backfill_local = SetupAnalytics {
            enabled: false,
            noted: false,
            setup_id: "f".repeat(32),
            setup_since: Some("2026-10-15".into()),
            revision: 0,
        };
        let backfilled = kept_after(Some(&read_old), None, false, backfill_local);
        assert_eq!(
            backfilled,
            SetupAnalytics {
                enabled: true,
                noted: true,
                setup_id: id.clone(),
                setup_since: Some("2026-10-15".into()),
                revision: 3,
            }
        );
        // Once set, a later local value with a different date never overwrites the setup's date.
        let later_local = SetupAnalytics {
            enabled: true,
            noted: true,
            setup_id: "e".repeat(32),
            setup_since: Some("2026-12-07".into()),
            revision: 0,
        };
        assert_eq!(kept_after(Some(&backfilled), None, false, later_local), backfilled);

        // A malformed timestamp (with time) is ignored as `None`, never turning the switch unreadable.
        let bad_date = json!({"enabled": true, "noted": true, "setupId": id, "setupSince": "2026-11-01T12:00:00Z", "revision": 3});
        assert_eq!(
            Shared::of(Some(&bad_date)),
            Shared::Kept(SetupAnalytics {
                enabled: true,
                noted: true,
                setup_id: id,
                setup_since: None,
                revision: 3,
            })
        );
    }

    #[test]
    fn a_setup_value_with_a_field_a_newer_computer_added_is_read() {
        let value = json!({"enabled": false, "setupId": "0123456789abcdef0123456789abcdef", "later": 1});
        assert!(matches!(Shared::of(Some(&value)), Shared::Kept(SetupAnalytics { enabled: false, revision: 0, .. })));
    }

    #[test]
    fn a_kind_a_newer_computer_added_is_kept_but_not_applied() {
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
        assert_eq!(link.shared.known.keys().collect::<Vec<_>>(), [&SharedKind::SetupTimeZone]);
        assert_eq!(link.shared_outcomes.keys().collect::<Vec<_>>(), ["op_a", "op_b"]);
        assert!(link.shared_outcomes["op_a"].known().is_none());
        assert_eq!(json!(link)["shared"]["setupSomethingLater"]["sequence"], 1);
    }
}
