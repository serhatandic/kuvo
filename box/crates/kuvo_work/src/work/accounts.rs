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
            let title = kuvo_services::account_names::work_title(&row.id, &name, label.as_deref());
            Some((row.id, Account { name, title, label }))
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
        let list = self.sessions.latest_record().unwrap_or_default();
        let native = |row: &Value| {
            row["session"]
                .as_str()
                .is_some_and(|id| list["sessions"][id]["place"] == "bridge")
        };
        // Only ask on demand, and only the place whose catalog is used.
        let (agent_models, engine_models) = rows
            .iter()
            .filter(|row| provider(row).is_some())
            .fold((false, false), |(agents, engine), row| {
                (agents || native(row), engine || !native(row))
            });
        let from_agents = async {
            if !agent_models {
                return HashMap::new();
            }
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
        let from_engine = async {
            if !engine_models {
                return HashMap::new();
            }
            let Some(engine) = self.list.engine().running_bot_engine().await else {
                return HashMap::new();
            };
            names(
                engine
                    .call(Method::GET, "api/integration", None, WAIT)
                    .await
                    .unwrap_or_default(),
            )
        };
        let (agents, engine) = tokio::join!(
            tokio::time::timeout(WAIT, from_agents),
            tokio::time::timeout(WAIT, from_engine)
        );
        let (agents, engine) = (agents.unwrap_or_default(), engine.unwrap_or_default());
        for row in rows {
            if let Some(id) = provider(row) {
                let account = if native(row) {
                    agents.get(id)
                } else {
                    engine.get(id)
                };
                if let Some(account) = account {
                    row["account"] = serde_json::to_value(account).expect("account words");
                }
            }
        }
    }
}
