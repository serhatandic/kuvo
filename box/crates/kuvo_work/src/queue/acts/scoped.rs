//! A paired device's change to an item another computer owns (TypeScript `forward-grant.ts` and
//! `takeScopedAct`). The member it reached sends the change on with the device's grant: the
//! setup, the device and the operation. The owner checks that the device still has access here and
//! decides each operation once, keeping its decision where moves carry it, so a retry, even after
//! the device lost access, is answered as it was.

use std::{io, path::Path};

use kuvo_peers::forward_ledger::{self, Ledger, Operation, Reference};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::records::{Act, Method};

/// What a computer says once it takes a paired device's change sent on with its grant.
pub(in crate::queue) const FEATURE: &str = "data.scoped-forward";
pub(in crate::queue) const NO_GRANT: &str = "Use a current device grant and a valid operation id.";
/// How old and how far ahead a forwarded operation may be when it's decided.
const ACT_MEMORY: i64 = 600_000;
const AHEAD: i64 = 60_000;

/// The device a change came from.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(in crate::queue) enum Submitter {
    Paired { key: String, pairing: String },
}

/// A paired device's grant for one operation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(in crate::queue) struct Grant {
    pub setup: String,
    pub submitter: Submitter,
    pub operation: String,
}

impl Grant {
    pub fn device(&self) -> Option<([u8; 32], &str)> {
        let Submitter::Paired { key, pairing } = &self.submitter;
        Some((kuvo_wire::keys::decode_exact(key)?, pairing))
    }
}

/// A paired device asking this computer for a change another computer keeps: its setup, key and
/// pairing, and the operation it named (none: the forwarded act's own id names it).
pub(in crate::queue) struct Device {
    pub setup: String,
    pub key: [u8; 32],
    pub pairing: String,
    pub operation: Option<String>,
}

impl Device {
    pub fn grant(&self, act: &str) -> Grant {
        Grant {
            setup: self.setup.clone(),
            submitter: Submitter::Paired {
                key: kuvo_wire::keys::encode(&self.key),
                pairing: self.pairing.clone(),
            },
            operation: self.operation.clone().unwrap_or_else(|| act.to_owned()),
        }
    }
}

/// The operation a client named for its change: the `x-kuvo-operation` header or the body's
/// `operation` (both, only if they agree), else its `idempotency-key`. `Err` for one that can't be
/// an operation id.
pub(in crate::queue) fn operation(
    headers: &http::HeaderMap,
    body: Option<&Value>,
) -> Result<Option<String>, ()> {
    let header = headers
        .get("x-kuvo-operation")
        .map(|value| value.to_str().map(str::to_owned).map_err(|_| ()))
        .transpose()?;
    let field = body.and_then(|body| body.get("operation"));
    let field = match field {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(()),
    };
    if header.is_some() && field.is_some() && header != field {
        return Err(());
    }
    let named = match header.or(field) {
        Some(named) => Some(named),
        None => headers
            .get("idempotency-key")
            .map(|value| value.to_str().map(str::to_owned).map_err(|_| ()))
            .transpose()?,
    };
    match named {
        Some(named) if !operation_id(&named) => Err(()),
        named => Ok(named),
    }
}

fn operation_id(text: &str) -> bool {
    (1..=80).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// A scoped act as it came: the act, the device's grant, the computer it's for and whether it may
/// only be answered from an earlier decision (the device lost access since).
pub(in crate::queue) struct Given {
    pub act: Act,
    pub grant: Grant,
    pub owner: String,
    pub replay_only: bool,
}

impl Given {
    pub fn read(value: &Value) -> Option<Self> {
        let readable = |value: &Value| {
            value
                .get("formatVersion")
                .is_none_or(|version| matches!(version.as_u64(), Some(0 | 1)))
        };
        if !readable(value) || !readable(&value["grant"]) {
            return None;
        }
        let act = Act::parse(&value["act"])?;
        let grant = serde_json::from_value::<Grant>(value["grant"].clone()).ok()?;
        let owner = value["owner"].as_str()?.to_owned();
        if !operation_id(&grant.operation) || grant.device().is_none() || matches!(act.method, Method::Get) {
            return None;
        }
        Some(Self {
            act,
            grant,
            owner,
            replay_only: value["replayOnly"] == true,
        })
    }

    /// The owner's decision for this operation on the record `reference`, kept under `run`.
    pub fn ledger(&self, run: &Path, reference: Option<Reference>) -> Ledger {
        let act = serde_json::to_value(&self.act).unwrap_or_default();
        Ledger::new(run, as_decided(&self.grant, &self.owner, act), reference)
    }

    pub fn expired(&self, now: i64) -> bool {
        now - self.act.at > ACT_MEMORY || self.act.at - now > AHEAD
    }
}

pub(in crate::queue) const BOUND: &str =
    "That operation id is already bound to another change or owner.";

/// Binds the operation a client named to this change, for this owner, here before it's sent
/// (TypeScript `pinForward`): false where the operation was bound to another change or owner.
/// `lock` keeps two sends of one operation from binding it at once.
pub(in crate::queue) fn pin(
    run: &Path,
    lock: &std::sync::Mutex<()>,
    grant: &Grant,
    owner: &str,
    listed_by: &str,
    act: Value,
) -> io::Result<bool> {
    let _pinning = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    forward_ledger::pin(run, as_decided(grant, owner, act), listed_by)
}

/// The act `act` (as sent) as its owner decides it: the change, without its id and time.
fn as_decided<'a>(grant: &'a Grant, owner: &'a str, mut intent: Value) -> Operation<'a, Submitter> {
    let area = intent["area"].as_str().unwrap_or("queue").into();
    let record = intent["item"].as_str().unwrap_or_default().into();
    if let Some(fields) = intent.as_object_mut() {
        fields.remove("id");
        fields.remove("at");
    }
    Operation {
        setup: &grant.setup,
        operation: &grant.operation,
        owner,
        submitter: &grant.submitter,
        area,
        record,
        intent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_operation_is_named_once_and_must_read_as_an_id() {
        let mut headers = http::HeaderMap::new();
        assert_eq!(operation(&headers, None), Ok(None));
        headers.insert("x-kuvo-operation", "op-1".parse().unwrap());
        assert_eq!(operation(&headers, Some(&json!({"operation":"op-1"}))), Ok(Some("op-1".into())));
        assert_eq!(operation(&headers, Some(&json!({"operation":"op-2"}))), Err(()));
        let mut keyed = http::HeaderMap::new();
        keyed.insert("idempotency-key", "not an id".parse().unwrap());
        assert_eq!(operation(&keyed, None), Err(()));
    }
}
