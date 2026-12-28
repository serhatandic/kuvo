//! Only the latest stopped turn offers to change this conversation. Resolve
//! choices here, on its own computer, from the same catalogs as the picker.
use super::*;
use crate::AgentCatalog;
use kuvo_store::plan_refusal;

impl Engine {
    pub(crate) async fn plan_stop(&self, session: &str, page: &mut Value) {
        let Some(rows) = page["data"].as_array_mut() else {
            return;
        };
        if !rows
            .iter()
            .any(|row| matches!(row["error"]["type"].as_str(), Some(plan_refusal::KIND | "signin" | "provider.auth")))
        {
            return;
        }
        let Some(&last) = crate::conversation::turn_words::oldest_first(rows).last() else {
            return;
        };
        let row = &mut rows[last];
        if row["type"] != "idle" || !matches!(row["error"]["type"].as_str(), Some(plan_refusal::KIND | "signin" | "provider.auth")) {
            return;
        }
        let Ok(model) = serde_json::from_value::<ModelRef>(row["error"]["model"].clone()) else {
            return;
        };
        let agents = async { self.agent_models.as_ref()?.catalog(false).await.ok() };
        let providers = async {
            let folder = picker_folder(self, session).await.ok()?;
            let lease = self.opencode(Demand::Passive).await;
            catalog_for(self, lease.as_ref(), &folder, false).await
        };
        let (agents, providers) = tokio::join!(agents, providers);
        describe(
            row,
            &model,
            &self.home.join("run"),
            agents.as_ref(),
            providers.as_deref(),
        );
    }
}

fn describe(
    row: &mut Value,
    model: &ModelRef,
    run: &Path,
    agents: Option<&AgentCatalog>,
    providers: Option<&Catalog>,
) {
    let signin = matches!(row["error"]["type"].as_str(), Some("signin" | "provider.auth"));
    let refused = &model.provider;
    let mut actions = Vec::new();
    let own = agents.and_then(|list| {
        list.accounts
            .iter()
            .find(|account| &account.provider == refused && account.installed && !account.removed)
    });
    let source = own
        .map(|account| ("agents", account.name.as_str()))
        .or_else(|| {
            providers?
                .account(refused)
                .map(|account| ("engine", account.name()))
        });
    if let Some((side, name)) = source {
        let agent = name.split(" · ").next().unwrap_or(name);
        if !signin { row["line"] = format!("{agent} can’t use this account’s plan.").into(); }
        actions.push(json!({"id":"signInAgain","label":"Sign In Again","account":refused,"name":name,"side":side}));
    }
    let mut offer = |name: &str, target: ModelRef| {
        if target.provider != *refused && !plan_refusal::active(run, &target.provider) {
            actions.push(json!({"id":"useModel","label":format!("Use {name}"),"model":target}));
        }
    };
    if let Some(list) = agents {
        for account in &list.accounts {
            if account.signed_in_as.is_none() || account.kind == "opencode" {
                continue;
            }
            if let Some(mut target) = list.first_of(&account.provider) {
                // Keep the chosen model where the other account also offers it.
                if list.models.iter().any(|m| {
                    m.provider == account.provider && m.id == model.id && !m.hidden && !m.retiring
                }) {
                    target.id.clone_from(&model.id);
                }
                offer(&account.name, target);
            }
        }
    }
    if let Some(list) = providers.filter(|_| !agents.is_some_and(AgentCatalog::opencode_removed)) {
        let offered = list.offered();
        for account in &list.accounts {
            if !account.connections.is_empty()
                && let Some(target) = offered.iter().find(|m| {
                    m.identity.provider == account.id && !m.retiring() && m.hidden != Some(true)
                })
            {
                offer(
                    &format!("OpenCode · {}", account.name()),
                    target.identity.clone(),
                );
            }
        }
    }
    row["metadata"]["kuvo"]["stop"] = json!({"kind":if signin { "signin" } else { plan_refusal::KIND },"actions":actions});
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentModel, ModelAccount};

    fn catalog() -> AgentCatalog {
        let mut list = AgentCatalog {
            accounts: vec![],
            models: vec![],
            unavailable: vec![],
            generations: Default::default(),
        };
        for (provider, signed) in [
            ("claude-code", true),
            ("claude-code@5e9389de", true),
            ("codex-cli", true),
            ("antigravity", false),
        ] {
            list.accounts.push(ModelAccount {
                provider: provider.into(),
                kind: provider.into(),
                id: "default".into(),
                name: provider.into(),
                short_name: provider.into(),
                label: None,
                signed_in_as: signed.then(|| provider.into()),
                plan: None,
                installed: true,
                signed_in: signed,
                complete: true,
                removed: false,
                state: None,
            });
            list.models.push(AgentModel {
                provider: provider.into(),
                id: "default".into(),
                name: provider.into(),
                aliases: vec![],
                efforts: vec![],
                default_effort: None,
                speeds: vec![],
                hidden: false,
                retiring: false,
                provisional: false,
            });
        }
        list
    }

    struct Accounts;

    impl crate::AgentModelSource for Accounts {
        fn catalog(&self, _: bool) -> crate::CatalogRead<'_, AgentCatalog> {
            Box::pin(async { Ok(catalog()) })
        }

        fn session_folder<'a>(&'a self, _: &'a str) -> crate::CatalogRead<'a, Option<String>> {
            Box::pin(async { Ok(None) })
        }
    }

    async fn stopped(engine: &Engine, model: &str) -> Value {
        let rows = engine.shown_rows("ses_bot", vec![
            json!({"type":"assistant","id":"a","content":[],"error":{"type":"provider.billing"}}),
            json!({"type":"idle","id":"b","outcome":"failed","error":{"type":"provider.billing","model":{"providerID":"claude-code","id":model}}})
        ]).await;
        assert!(rows[0]["metadata"]["kuvo"]["stopped"].is_null());
        rows[1]["metadata"]["kuvo"]["stop"].clone()
    }

    #[tokio::test]
    async fn a_plan_stop_offers_the_refused_slot_and_only_signed_in_alternatives() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(std::sync::Arc::new(Accounts));
        let stop = stopped(&engine, "default").await;
        let actions = stop["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 3);
        assert_eq!(actions[0]["id"], "signInAgain");
        assert_eq!(actions[0]["account"], "claude-code");
        assert_eq!(actions[0]["side"], "agents");
        assert_eq!(actions[1]["id"], "useModel");
        assert_eq!(actions[1]["model"]["providerID"], "claude-code@5e9389de");
        assert_eq!(actions[2]["model"]["providerID"], "codex-cli");
    }

    #[tokio::test]
    async fn changing_models_within_a_refused_slot_keeps_the_stop_and_actions() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(std::sync::Arc::new(Accounts));
        let run = home.path().join("run");
        plan_refusal::set(&run, "claude-code", true);
        let first = stopped(&engine, "default").await;
        let next = stopped(&engine, "opus").await;
        assert_eq!(next["kind"], "provider.billing");
        assert_eq!(next["actions"], first["actions"]);
        assert!(plan_refusal::active(&run, "claude-code"));
    }
}
