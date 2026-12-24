//! Plan facts read from a maker, apart from the accepted time-window trail.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Requests,
    Usd,
    Credits,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Amount {
    pub used: f64,
    pub limit: f64,
    pub unit: Unit,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Balance {
    pub left: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    pub unit: Unit,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Extra {
    Spent {
        id: String,
        name: String,
        amount: f64,
        unit: Unit,
        #[serde(rename = "resetsAt", skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
    Capped {
        id: String,
        name: String,
        amount: f64,
        limit: f64,
        unit: Unit,
        #[serde(rename = "resetsAt", skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
    Left {
        id: String,
        name: String,
        amount: f64,
        unit: Unit,
        #[serde(rename = "resetsAt", skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
    Resets {
        id: String,
        name: String,
        count: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expiries: Vec<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        refills: Vec<String>,
        usable: bool,
        /// When its maker was asked: often another moment, and another computer, than the
        /// limits beside it. Older computers don't say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read: Option<u64>,
        /// The last sign of a used reset it was asked after, by the computer that noticed it.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        knew: BTreeMap<String, u64>,
    },
    Unreadable {
        id: String,
        name: String,
        message: String,
    },
    #[serde(untagged)]
    Future(FutureExtra),
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct FutureExtra {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(flatten)]
    pub fields: std::collections::BTreeMap<String, Plain>,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Plain {
    Text(String),
    Number(serde_json::Number),
    Bool(bool),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProblemKind {
    None,
    Ended,
    Expired,
    Unreadable,
    RateLimited,
    Failed,
}
/// Why a read failed, in addition to the older broad problem kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProblemReason {
    Connection,
    Timeout,
    InvalidResponse,
    RequestRefused,
    NoSource,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Problem {
    pub kind: ProblemKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ProblemReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    #[serde(default, skip_serializing_if = "false_value")]
    pub unknown: bool,
}
impl Problem {
    /// The sign-in was refused: only signing in again helps.
    pub(super) fn signed_out(&self) -> bool {
        self.kind == ProblemKind::Expired && !self.unknown
    }
    pub fn new(kind: ProblemKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            reason: None,
            until: None,
            unknown: false,
        }
    }
    pub fn failed(reason: ProblemReason, message: impl Into<String>) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new(ProblemKind::Failed, message)
        }
    }
    pub fn transport(what: &str, error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::failed(
                ProblemReason::Timeout,
                format!("{what} took too long to answer. Try again."),
            )
        } else if error.is_decode() || error.is_builder() {
            Self::changed(what)
        } else {
            Self::failed(
                ProblemReason::Connection,
                format!("Couldn't reach {what}. Check the connection and try again."),
            )
        }
    }
    pub fn changed(what: &str) -> Self {
        Self::failed(
            ProblemReason::InvalidResponse,
            format!("{what} returned an answer Kuvo couldn't read."),
        )
    }
    pub fn refused(what: &str, status: u16) -> Self {
        Self::failed(
            ProblemReason::RequestRefused,
            format!("{what} refused the request (HTTP {status})."),
        )
    }
}
/// Last explicit entitlement from OpenCode Go, separate from a later read failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct GoEntitlement {
    pub at: u64,
    pub ended: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Facts {
    /// A confirmed absence or presence of allowance, versus an older reading without that evidence.
    #[serde(
        default,
        rename = "noAllowance",
        skip_serializing_if = "Option::is_none"
    )]
    pub no_allowance: Option<bool>,
    /// A completed maker read that could not contain every pool.
    #[serde(default, skip_serializing_if = "false_value")]
    pub partial: bool,
    /// Even a partial merged Cursor reading rules out the legacy model pools.
    #[serde(skip)]
    pub cursor_merged: Option<bool>,
    #[serde(
        default,
        rename = "goEntitlement",
        skip_serializing_if = "Option::is_none"
    )]
    pub go_entitlement: Option<GoEntitlement>,
    /// Only key-based Go readings lack a Console member and workspace identity.
    /// Without it, a reading is of a website sign-in or from an older computer.
    #[serde(default, rename = "goApiKey", skip_serializing_if = "false_value")]
    pub go_api_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, rename = "planRead", skip_serializing_if = "Option::is_none")]
    pub plan_read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance: Option<Balance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<Extra>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    #[serde(
        default,
        rename = "consecutiveFailures",
        skip_serializing_if = "Option::is_none"
    )]
    pub consecutive_failures: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<u64>,
    /// Last full maker window inventory. A failed or partial read, or a
    /// turn, cannot make an older peer-only window current again.
    #[serde(default, rename = "windowSetRead", skip_serializing_if = "Option::is_none")]
    pub window_set_read: Option<u64>,
    /// Last accepted values when a later maker check failed.
    #[serde(rename = "valuesRead", skip_serializing_if = "Option::is_none")]
    pub values_read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
    #[serde(default, rename = "holdUntil", skip_serializing_if = "Option::is_none")]
    pub hold_until: Option<u64>,
    /// The models each window counts, by window ID, as the agent itself names them where a window
    /// is a group's rather than a model's (Antigravity's "Gemini Models": its model IDs, as a
    /// conversation names its model).
    #[serde(default, rename = "poolModels", skip_serializing_if = "BTreeMap::is_empty")]
    pub pool_models: BTreeMap<String, Vec<String>>,
}

impl Facts {
    pub(super) fn subscription_ended(&self) -> bool {
        self.problem
            .as_ref()
            .is_some_and(|p| p.kind == ProblemKind::Ended)
    }

    pub(super) fn go_entitlement(&self) -> Option<GoEntitlement> {
        self.go_entitlement.or_else(|| {
            let at = self.checked?;
            if self.subscription_ended() {
                Some(GoEntitlement { at, ended: true })
            } else if self.problem.is_none() && self.plan.as_deref() == Some("Go") {
                Some(GoEntitlement { at, ended: false })
            } else {
                None
            }
        })
    }

    pub(super) fn meter_read(&self) -> Option<u64> {
        self.values_read.or(self.checked)
    }
}

/// The most recent explicit Go entitlement answer. A failed transport or
/// rejected key is not proof of a subscription change. An ended answer wins a
/// timestamp tie, but a later successful maker read confirms a renewal.
pub(super) fn latest_go_entitlement<'a>(
    facts: impl Iterator<Item = &'a Facts>,
) -> Option<GoEntitlement> {
    facts
        .filter_map(Facts::go_entitlement)
        .max_by_key(|entitlement| (entitlement.at, entitlement.ended))
}

/// Free subscriptions, including Cursor's Hobby name, carry no paid plan allowance.
pub(super) fn free_plan(plan: Option<&str>) -> bool {
    plan.map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|s| matches!(s.as_str(), "free" | "hobby" | "free plan" | "hobby plan"))
}
fn false_value(value: &bool) -> bool {
    !*value
}

/// A Retry-After can be a delay or an HTTP date. A past date means now.
pub(super) fn retry_at(raw: &str, now: u64) -> Option<u64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.bytes().all(|b| b.is_ascii_digit()) {
        return Some(now.saturating_add(raw.parse::<u64>().ok()?.saturating_mul(1000)));
    }
    if let Ok(date) = httpdate::parse_http_date(raw) {
        let at = date
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        return Some(u64::try_from(at).ok()?.max(now));
    }
    let stamp = raw.parse::<jiff::Timestamp>().ok()?.as_millisecond();
    Some(u64::try_from(stamp).unwrap_or(0).max(now))
}
