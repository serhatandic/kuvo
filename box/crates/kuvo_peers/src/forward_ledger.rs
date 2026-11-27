//! What a record's owner decided for each operation a paired device sent it through another of
//! your computers (TypeScript `runForwardDecision`). It's kept in `run/owned-data/mutations`, where
//! a move carries it, so a retry is answered as it was, even after the device lost access.

use std::{
    io,
    path::{Path, PathBuf},
};

use kuvo_store::declarations::{self, Owner};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const REVOKED: &str =
    "The submitting device no longer has access. Check the record before sending again.";
pub const EXPIRED: &str = "This forwarded operation expired.";
const REUSED: &str = "That operation id is already in use.";
const CLAIMED: &str = "The owner has claimed this operation. Check the record before trying again.";

/// An answer as a forwarded act gets it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Answer {
    pub status: u16,
    #[serde(default)]
    pub value: Value,
}

impl Answer {
    pub fn refused(message: &str) -> Self {
        Self {
            status: 409,
            value: json!({"message": message}),
        }
    }
}

/// The record an operation changes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Reference {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
}

impl Reference {
    /// The family of decisions the record's owner keeps (TypeScript `forwardDecision`).
    pub fn decisions(&self) -> &'static str {
        if self.kind == "queueItems" {
            return "forwardedQueueDecisions";
        }
        let owner = declarations::data(&self.kind)
            .and_then(|data| data.owner.owner(self.queue.as_deref()));
        match owner {
            Some(Owner::Primary) => "forwardedPrimaryDecisions",
            Some(Owner::SessionComputer) => "forwardedSessionDecisions",
            Some(Owner::GroupHost) => "forwardedGroupDecisions",
            _ => "forwardedComputerDecisions",
        }
    }
}

/// One forwarded operation: which setup and operation it is, whose record, from which device,
/// and the change asked for (the act without its id and time).
pub struct Operation<'a, S> {
    pub setup: &'a str,
    pub operation: &'a str,
    pub owner: &'a str,
    pub submitter: &'a S,
    pub area: String,
    pub record: String,
    pub intent: Value,
}

pub enum Earlier {
    None,
    Answer(Answer),
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Claim {
    format_version: u8,
    digest: String,
    forward: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<i64>,
}

pub struct Ledger {
    path: PathBuf,
    digest: String,
    forward: Value,
}

impl Ledger {
    /// The decision for `operation` on the record `reference` (none: one that isn't here), kept
    /// under `run`.
    pub fn new<S: Serialize>(
        run: &Path,
        operation: Operation<'_, S>,
        reference: Option<Reference>,
    ) -> Self {
        let Operation {
            setup,
            operation,
            owner,
            submitter,
            area,
            record,
            intent,
        } = operation;
        let key = record_key(&["scoped-forward", setup, operation]);
        Self {
            path: run.join("owned-data").join("mutations").join(format!("{key}.json")),
            digest: fingerprint(&json!({"intent": intent, "submitter": submitter, "owner": owner})),
            forward: {
                let kind = reference.as_ref().map_or("forwardedComputerDecisions", Reference::decisions);
                let mut forward = json!({
                    "kind": kind, "setup": setup, "operation": operation, "owner": owner,
                    "submitter": submitter, "area": area, "record": record,
                });
                if let Some(reference) = reference {
                    forward["ref"] = json!(reference);
                }
                forward
            },
        }
    }

    /// What was decided for this operation before: its answer; a refusal when the operation was
    /// used for another change, or when its decision was begun and never finished.
    pub fn earlier(&self) -> io::Result<Earlier> {
        let Some(bytes) = kuvo_store::files::read(&self.path)? else {
            return Ok(Earlier::None);
        };
        let claim = serde_json::from_slice::<Claim>(&bytes).map_err(io::Error::other)?;
        Ok(Earlier::Answer(if claim.digest != self.digest {
            Answer::refused(REUSED)
        } else {
            claim.answer.unwrap_or_else(|| Answer::refused(CLAIMED))
        }))
    }

    /// Notes that this operation is being decided, before anything is done.
    pub fn claim(&self) -> io::Result<()> {
        self.write(None, None)
    }

    /// Keeps `answer` as this operation's decision.
    pub fn decide(&self, answer: &Answer, now: i64) -> io::Result<()> {
        self.write(Some(answer.clone()), Some(now))
    }

    fn write(&self, answer: Option<Answer>, at: Option<i64>) -> io::Result<()> {
        let claim = Claim {
            format_version: 1,
            digest: self.digest.clone(),
            forward: self.forward.clone(),
            answer,
            at,
        };
        write_claim(&self.path, &claim)
    }
}

/// Binds the operation a client named to its change, for this owner, here before it's sent
/// (TypeScript `pinForward`): false where it was bound to another change or owner. The caller
/// holds its pin lock around this.
pub fn pin<S: Serialize>(
    run: &Path,
    operation: Operation<'_, S>,
    listed_by: &str,
) -> io::Result<bool> {
    let Operation {
        setup,
        operation,
        owner,
        submitter,
        area,
        record,
        intent,
    } = operation;
    let digest = fingerprint(&json!({"owner": owner, "intent": intent, "submitter": submitter}));
    let key = record_key(&["forward-origin", setup, operation]);
    let mut missing = Vec::new();
    for folder in ["mutations", "forward-origins"] {
        let path = run.join("owned-data").join(folder).join(format!("{key}.json"));
        match kuvo_store::files::read(&path)? {
            Some(bytes) => {
                let kept = serde_json::from_slice::<Claim>(&bytes).map_err(io::Error::other)?;
                if kept.digest != digest {
                    return Ok(false);
                }
            }
            None => missing.push(path),
        }
    }
    let claim = Claim {
        format_version: 1,
        digest,
        forward: json!({
            "kind": "forwardedOperationOrigins", "setup": setup, "operation": operation,
            "owner": owner, "listedBy": listed_by, "submitter": submitter, "area": area,
            "record": record,
        }),
        answer: None,
        at: None,
    };
    for path in missing {
        write_claim(&path, &claim)?;
    }
    Ok(true)
}

fn write_claim(path: &Path, claim: &Claim) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let bytes = serde_json::to_vec(claim).map_err(io::Error::other)?;
    kuvo_store::files::write_atomic(path, &bytes)
}

/// A record's address among the owned data: the SHA-256 of its parts as a JSON array.
pub(crate) fn record_key(parts: &[&str]) -> String {
    use sha2::Digest;
    kuvo_wire::keys::encode(&sha2::Sha256::digest(
        serde_json::to_vec(parts).expect("string tuples serialize"),
    ))
}

/// A value's SHA-256 over its JSON with every object's keys in order (TypeScript `fingerprint`).
pub fn fingerprint(value: &Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(value))
}
