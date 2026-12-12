//! Account titles for a bot's work. Ask each catalog once, only when work names a provider.
use http::Method;
use http_body_util::BodyExt;
use kuvo_server::{DispatchRequest, Dispatcher};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

const WAIT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct Integration {
    id: String,
    name: String,
    #[serde(default)]
    metadata: Value,
}
#[derive(Serialize)]
struct Account {
    name: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "shortName")]
    short_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

fn names(value: Value) -> HashMap<String, Account> {
    let value = if value.is_array() {
        value
    } else {
        value["data"].clone()
    };
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let row: Integration = serde_json::from_value(row.clone()).ok()?;
            let name = row.name.trim().to_owned();
            if name.is_empty() {
                return None;
            }
            let label = (row.metadata["source"] == "agent")
                .then(|| row.metadata["accountLabel"].as_str())
                .flatten()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(str::to_owned);
            let title = row.metadata["accountName"].as_str().map(str::to_owned)
                .unwrap_or_else(|| kuvo_services::account_names::work_title(&row.id, &name, label.as_deref()));
            let short_name = row.metadata["accountShortName"].as_str().map(str::to_owned);
            Some((row.id, Account { name, title, short_name, label }))
        })
        .collect()
}

fn provider(row: &Value) -> Option<&str> {
    row["model"]["providerID"]
        .as_str()
        .filter(|id| !id.is_empty() && *id != "auto")
}

impl super::Work {
    pub(super) async fn name_accounts(
        &self,
        answer: &mut Value,
        dispatcher: Dispatcher,
        request: &DispatchRequest,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        let Some(rows) = answer["sessions"].as_array_mut() else {
            return;
        };
        // Only ask on demand: the coding agents' accounts, then OpenCode's for a provider they
        // don't name (its sign-ins, as it says while it runs or as kept, never started for it).
        if !rows.iter().any(|row| provider(row).is_some()) {
            return;
        }
        let from_agents = async {
            let reply = dispatcher
                .dispatch(
                    DispatchRequest {
                        method: Method::GET,
                        path: "kuvo/agents/api/integration".into(),
                        headers: request.headers.clone(),
                        body: Default::default(),
                        caller: request.caller.clone(),
                    },
                    cancel.child_token(),
                )
                .await;
            if !reply.status.is_success() {
                return HashMap::new();
            }
            let Some(bytes) = reply.body.collect().await.ok().map(|body| body.to_bytes()) else {
                return HashMap::new();
            };
            names(serde_json::from_slice(&bytes).unwrap_or_default())
        };
        let agents = tokio::time::timeout(WAIT, from_agents).await.unwrap_or_default();
        let others = rows
            .iter()
            .filter_map(provider)
            .any(|id| !agents.contains_key(id));
        let opencode = if others {
            tokio::time::timeout(WAIT, self.list.engine().opencode_accounts_known())
                .await
                .map(|accounts| names(Value::Array(accounts)))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let mut marks = HashMap::new();
        for row in rows {
            if let Some(id) = provider(row) {
                let account = agents.get(id).or_else(|| opencode.get(id));
                if let Some(account) = account {
                    if row["provider"].is_null() {
                        if let Some(provider) = kuvo_engine::session_provider::resolve_session_provider(None, None, Some(&account.title)) {
                            if let Some(session) = row["session"].as_str() {
                                marks.insert(session.to_owned(), provider.clone());
                            }
                            row["provider"] = Value::String(provider);
                        }
                    }
                    row["account"] = serde_json::to_value(account).expect("account words");
                }
            }
        }
        if let Some(activity) = answer["activity"]["sessions"].as_array_mut() {
            for row in activity {
                if row["computer"].is_null() && row["provider"].is_null() {
                    if let Some(provider) = row["session"].as_str().and_then(|id| marks.get(id)) {
                        row["provider"] = Value::String(provider.clone());
                    }
                }
            }
        }
    }
}
