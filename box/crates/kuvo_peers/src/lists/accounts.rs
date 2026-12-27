//! A computer's coding agents and their accounts, as it tells your others: the rows its own
//! Accounts lists, so Accounts and Updates show every computer's together.
use super::*;
use serde_json::Value;
use std::sync::Arc;

/// Whether a computer tells its accounts, and reads those of others.
pub const FEATURE: &str = "line.accounts";

/// No credential is ever among them: only what Accounts draws (`shown_metadata`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Accounts {
    /// The rows of `kuvo/accounts/catalog?layout=rows`, each coding agent's own with its accounts
    /// under it. Kept as they came: a newer computer's can say more than this one knows.
    #[serde(default)]
    pub rows: Vec<Value>,
    /// Those that are no coding agent's (GitHub for Work Queue).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apart: Vec<Value>,
    /// Why some of them couldn't be read, in words for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<String>,
}

/// The most common sign-ins this computer lacks, derived from the existing
/// account rows. A missing list cannot establish that nobody uses an account.
pub fn elsewhere(computers: &[Told]) -> Option<Vec<Value>> {
    let mut counts = std::collections::BTreeMap::new();
    let mut here = std::collections::BTreeSet::new();
    for computer in computers {
        if computer.checking { return None; }
        let accounts = computer.accounts.as_ref()?;
        let mut seen = std::collections::BTreeSet::new();
        for row in &accounts.rows {
            let id = row["id"].as_str()?;
            let side = row["side"].as_str().unwrap_or("agents");
            if row["state"] == "unchecked" || row["metadata"]["unchecked"] == true {
                if computer.origin.here { here.insert((id, side)); }
                continue;
            }
            if row["state"] != "signedIn" { continue; }
            if computer.origin.here {
                here.insert((id, side));
            } else if seen.insert((id, side)) {
                *counts.entry((id, side)).or_insert(0usize) += 1;
            }
        }
    }
    let mut plans: Vec<_> = counts.into_iter().filter(|(key, _)| !here.contains(key)).collect();
    plans.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    plans.truncate(6);
    Some(plans.into_iter().map(|((id, side), _)| serde_json::json!({"id":id, "side":side})).collect())
}

/// One computer's accounts, as the setup has them.
#[derive(Clone)]
pub struct Told {
    pub origin: Origin,
    /// None: never told (it's new here, or its Kuvo is from before they were told).
    pub accounts: Option<Arc<Accounts>>,
    /// They're being read there, or not heard of yet: `accounts` is how they were before.
    pub checking: bool,
    /// Its Kuvo is from before accounts were told.
    pub older: bool,
}
