//! Held messages with a computer still on the earlier Kuvo: it takes them as its own scoped mail
//! (`scopedOwnerDraft`, `scopedOwnerMessage`, `scopedSubmission`) and answers each with a receipt
//! (`ownerDraftReceipt`, `ownerMessageReceipt`, `submissionReceipt`), never with owner requests.
//! It sends its own held messages here the same way, again until this computer's receipt.

use kuvo_wire::keys::{decode_exact, encode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Action, Error, Reply, Request, Submitter};
use crate::directory::ComputerKey;

/// Which held message: a draft, an addressed message, or a scoped submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Draft,
    Message,
    Submission,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Draft, Self::Message, Self::Submission];

    pub(super) fn field(self) -> &'static str {
        match self {
            Self::Draft => "scopedOwnerDraft",
            Self::Message => "scopedOwnerMessage",
            Self::Submission => "scopedSubmission",
        }
    }

    pub(super) fn receipt(self) -> &'static str {
        match self {
            Self::Draft => "ownerDraftReceipt",
            Self::Message => "ownerMessageReceipt",
            Self::Submission => "submissionReceipt",
        }
    }
}

/// `request` as the earlier Kuvo's held message for `owner`.
pub(super) fn mail(request: &Request, owner: &ComputerKey) -> Result<(Kind, Value), Error> {
    let mut given = json!({
        "setup": request.setup, "record": request.session, "operation": request.operation,
        "owner": encode(owner), "submitter": request.submitter,
    });
    let kind = match &request.action {
        Action::Deliver { message } if message.get("draft").is_some() => {
            given["body"] = message["draft"].clone();
            given["draft"] = true.into();
            given["delivery"] = true.into();
            if let Some(mode) = message["deliveryMode"].as_str() {
                given["deliveryMode"] = mode.into();
            }
            Kind::Draft
        }
        Action::Deliver { message } => {
            given["body"] = message.get("prompt").ok_or(Error::Invalid)?.clone();
            Kind::Message
        }
        Action::Submit { draft } => {
            given["body"] = draft.clone();
            given["draft"] = true.into();
            given["scoped"] = true.into();
            Kind::Submission
        }
        Action::Outcome { .. } => return Err(Error::Invalid),
    };
    Ok((kind, given))
}

/// What the earlier Kuvo answered of a held message.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Receipt {
    operation: String,
    owner: String,
    status: String,
    accepted_at: Option<u64>,
    message: Option<String>,
}

impl Receipt {
    /// Its answer to `request`, sent to `owner`, as an owner's reply; none for another's.
    pub(super) fn reply(self, request: &Request, owner: &ComputerKey) -> Option<Reply> {
        if self.operation != request.operation || self.owner != encode(owner) {
            return None;
        }
        let id = message_id(request)?;
        match self.status.as_str() {
            "committed" => Some(Reply {
                status: 200,
                body: json!({ "message": id, "acceptedAt": self.accepted_at? }),
            }),
            "interrupted" => Some(Reply {
                status: 409,
                body: json!({ "message": self.message? }),
            }),
            _ => None,
        }
    }
}

/// A held message the earlier Kuvo sent this computer (`here`), as an owner request; and
/// whether it's sent only to settle it (its submitter's access was taken back).
pub(super) fn given(
    envelope: &kuvo_wire::mail::Envelope,
    here: &ComputerKey,
) -> Option<(Kind, Request, bool)> {
    let (kind, given) = Kind::ALL
        .into_iter()
        .find_map(|kind| Some((kind, super::decode::<Value>(envelope, kind.field())?)))?;
    if !given["formatVersion"]
        .as_u64()
        .is_none_or(|version| version <= 1)
        || decode_exact::<32>(given["owner"].as_str()?)? != *here
        || (kind != Kind::Message) != (given["draft"] == true)
        || (kind == Kind::Submission) != (given["scoped"] == true)
    {
        return None;
    }
    let submitter = match given.get("submitter") {
        Some(submitter) => serde_json::from_value::<Submitter>(submitter.clone()).ok()?,
        None if kind == Kind::Message => Submitter::Computer,
        None => return None,
    };
    let body = given["body"].clone();
    let action = match kind {
        Kind::Draft => Action::Deliver {
            message: match given["deliveryMode"].as_str() {
                Some(mode) => json!({ "draft": body, "deliveryMode": mode }),
                None => json!({ "draft": body }),
            },
        },
        Kind::Message => Action::Deliver {
            message: json!({ "prompt": body }),
        },
        Kind::Submission => Action::Submit { draft: body },
    };
    let request = Request {
        setup: given["setup"].as_str()?.to_owned(),
        session: given["record"].as_str()?.to_owned(),
        operation: given["operation"].as_str()?.to_owned(),
        submitter,
        action,
    };
    Some((kind, request, given["replayOnly"] == true))
}

/// This computer's receipt for the earlier Kuvo's held message, as it reads it; none while it
/// can't say (the earlier Kuvo sends it again).
pub(super) fn receipt(
    kind: Kind,
    request: &Request,
    here: &ComputerKey,
    reply: &Reply,
    now: i64,
) -> Option<Value> {
    let body = &reply.body;
    if reply.status >= 500 || body["ambiguous"] == true || body["answer"]["ambiguous"] == true {
        return None;
    }
    let id = message_id(request)?;
    let taken =
        (200..300).contains(&reply.status) && (kind == Kind::Message || body["message"] == id);
    let mut receipt = json!({ "operation": request.operation, "owner": encode(here) });
    if taken {
        receipt["status"] = "committed".into();
        receipt["acceptedAt"] = body["acceptedAt"].as_i64().unwrap_or(now).into();
    } else {
        let decision = if body["answer"].is_object() {
            &body["answer"]
        } else {
            body
        };
        let message = decision["error"].as_str().or(decision["message"].as_str()).unwrap_or(match kind {
            Kind::Message => "The owner couldn’t confirm acceptance. Check the conversation before sending again.",
            _ => "The owner did not send this draft. Check the conversation before sending again.",
        });
        receipt["status"] = "interrupted".into();
        receipt["message"] = message.chars().take(500).collect::<String>().into();
    }
    if kind == Kind::Submission {
        receipt["digest"] = body["digest"].clone();
    }
    Some(json!({ (kind.receipt()): receipt }))
}

/// The id of the message `request` carries.
fn message_id(request: &Request) -> Option<Value> {
    match &request.action {
        Action::Deliver { message } => {
            Some(message.get("draft").or(message.get("prompt"))?["id"].clone())
        }
        Action::Submit { draft } => Some(draft["id"].clone()),
        Action::Outcome { .. } => None,
    }
}
