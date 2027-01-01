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

impl Accounts {
    /// A current account row can explain a destination before a move starts.
    /// The destination independently checks its own credentials during the move.
    pub fn need(&self, id: &str) -> Option<kuvo_engine::signed::Need> {
        use kuvo_engine::signed::{Account, First, Need, Side, Why};
        let row = self.rows.iter().find(|row| row["id"] == id)?;
        if row["metadata"]["unchecked"] == true || row["section"] == "addCodingAgent" { return None; }
        let first = match row["state"].as_str()? {
            "notInstalled" => First::Install,
            "signedOut" | "ended" => First::SignIn,
            _ => return None,
        };
        let name = row["name"].as_str()?;
        Some(Need {
            account: Account { id:id.into(), name:name.into(), short_name:name.split(" · ").next()?.into(),
                label:row["metadata"]["label"].as_str().map(str::to_owned) },
            side: if row["side"] == "engine" { Side::Engine } else { Side::Agents },
            first,
            why: if row["state"] == "ended" { Why::Ended } else { Why::Never },
        })
    }

    /// Signed-out providers have no individual row. Only use the source's
    /// provider name where the destination has finished its own reading.
    pub(crate) fn need_for_move(
        &self,
        source: &Local,
        provider: &str,
        model: &str,
        nobody: bool,
    ) -> Option<kuvo_engine::signed::Need> {
        use kuvo_engine::signed::{Account, First, Need, Side, Why};
        if self.rows.iter().any(|row| row["id"] == provider) {
            return self.need(provider);
        }
        if let Some(slot) = kuvo_agents::accounts::Provider::parse(provider)
            && slot.account != "default"
        {
            let agent = self.rows.iter().find(|row| row["id"] == slot.kind.provider())?;
            if agent["state"] == "unchecked" || agent["metadata"]["unchecked"] == true { return None; }
            let name = format!("{} · {}", slot.kind.display_name(), slot.account);
            return Some(Need {
                account: Account { id:provider.into(), name, short_name:slot.account, label:None },
                side: Side::Agents,
                first: if agent["state"] == "notInstalled" { First::Install } else { First::SignIn },
                why: Why::Never,
            });
        }
        if self.unread.is_some() && !nobody {
            return None;
        }
        let agent = self.rows.iter().find(|row| row["id"] == kuvo_agents::accounts::AgentKind::OpenCode.provider())?;
        if agent["section"] == "addCodingAgent" || agent["metadata"]["unchecked"] == true || agent["state"] == "unchecked" {
            return None;
        }
        let offered = &source.models.as_ref()?.catalog.offered.models;
        let entry = offered.iter().find(|row| row.provider_id == provider && row.id == model)?;
        if entry.free == Some(true) {
            return None;
        }
        let row = source.accounts.as_ref()?.rows.iter().find(|row|
            row["id"] == provider && row["side"] == "engine" && row["state"] == "signedIn")?;
        let name = row["name"].as_str()?;
        Some(Need {
            account: Account { id: provider.into(), name:name.into(), short_name:name.into(), label:None },
            side: Side::Engine,
            first: if agent["state"] == "notInstalled" { First::Install } else { First::SignIn },
            why: Why::Never,
        })
    }
}

/// The most common sign-ins this computer lacks, derived from the existing
/// account rows. A missing list cannot establish that nobody uses an account.
pub fn elsewhere(computers: &[Told]) -> Option<Vec<Value>> {
    let mut counts = std::collections::BTreeMap::new();
    let mut here = std::collections::BTreeSet::new();
    for computer in computers {
        if computer.checking { return None; }
        let accounts = computer.accounts.as_ref()?;
        if accounts.unread.is_some() { return None; }
        let mut seen = std::collections::BTreeSet::new();
        for row in &accounts.rows {
            let id = row["id"].as_str()?;
            let side = row["side"].as_str().unwrap_or("agents");
            if row["state"] == "unchecked" || row["metadata"]["unchecked"] == true {
                return None;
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

#[test]
fn sign_in_end_costs_one_date_in_an_account_delta() {
    use crate::copy_delta;
    use kuvo_protocol::settings_pages::accounts::shown_metadata;
    use serde_json::json;

    let mut accounts = Accounts::default();
    accounts.rows = (0..2000).map(|i| json!({
        "id":format!("claude-code@{i}"), "state":"signedIn",
        "metadata":shown_metadata(&json!({"version":"2.1.318"}))
    })).collect();
    let history = (0..4000).map(|i| json!({"session":i,"message":i})).collect::<Vec<_>>();
    let bytes = |accounts: &Accounts| serde_json::to_vec(&json!({"accounts":accounts,"history":history})).unwrap();
    let old = bytes(&accounts);
    accounts.rows[1000]["metadata"] = shown_metadata(&json!({
        "version":"2.1.318","signInEndsAt":1_800_000_000_000_u64, "expiresAt":42
    }));
    let dated = bytes(&accounts);
    assert_eq!(dated.len() - old.len(), br#""signInEndsAt":1800000000000,"#.len());
    for (before, after) in [(&old, &dated), (&dated, &old)] {
        let delta = copy_delta::between(before, after).unwrap();
        let size = serde_json::to_vec(&delta).unwrap().len();
        assert!(size < 256, "{size} bytes");
        assert!(copy_delta::apply(before, delta).as_ref() == Some(after));
    }
}
