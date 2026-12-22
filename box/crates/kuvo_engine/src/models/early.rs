//! The latest turn, failed on an early version of its agent, offers the way back to the normal one.
use serde_json::{Value, json};

use crate::Engine;

/// Failures no version of the agent changes: the account's, the folder's or Kuvo's own.
const ELSEWHERE: [&str; 7] = ["provider.billing", "provider.auth", "signin", "removed", "folder", "limit", "aborted"];

impl Engine {
    /// Read as the page is: once the agent's back on a normal version, there's nothing to offer.
    pub(crate) fn early_stop(&self, page: &mut Value) {
        let Some(source) = self.agent_models.as_ref() else { return };
        let Some(rows) = page["data"].as_array_mut() else { return };
        let order = crate::conversation::turn_words::oldest_first(rows);
        let Some(&last) = order.last() else { return };
        let row = &rows[last];
        let kuvo = &row["metadata"]["kuvo"];
        if row["type"] != "idle"
            || row["outcome"] != "failed"
            || kuvo["stop"].is_object()
            || kuvo["limit"].is_object()
            || row["error"]["type"].as_str().is_some_and(|kind| ELSEWHERE.contains(&kind))
        {
            return;
        }
        let ran = |row: &Value| row["model"]["providerID"].as_str().map(str::to_owned);
        let provider = row["error"]["model"]["providerID"].as_str().map(str::to_owned)
            .or_else(|| order.iter().rev().find_map(|at| ran(&rows[*at])));
        let Some(provider) = provider else { return };
        let Some(early) = source.early_version(&provider) else { return };
        let label = early.normal.map_or_else(|| "Go Back".into(), |normal| format!("Go Back to {normal}"));
        rows[last]["metadata"]["kuvo"]["stop"] = json!({
            "kind": "early",
            "detail": format!("You’re on an early version, {}", early.installed),
            "actions": [{ "id": "goBack", "label": label, "account": provider }],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentCatalog, AgentModelSource, CatalogRead, EarlyVersion};
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

    struct OnEarly(Arc<AtomicBool>);

    impl AgentModelSource for OnEarly {
        fn catalog(&self, _: bool) -> CatalogRead<'_, AgentCatalog> {
            Box::pin(async { Err(std::io::Error::other("not asked")) })
        }

        fn session_folder<'a>(&'a self, _: &'a str) -> CatalogRead<'a, Option<String>> {
            Box::pin(async { Ok(None) })
        }

        fn early_version(&self, provider: &str) -> Option<EarlyVersion> {
            (provider == "codex-cli" && self.0.load(Ordering::SeqCst))
                .then(|| EarlyVersion { installed: "2.0.0-alpha.2".into(), normal: Some("1.9.0".into()) })
        }
    }

    #[tokio::test]
    async fn only_the_latest_failed_turn_on_an_early_version_offers_the_way_back() {
        let home = tempfile::tempdir().unwrap();
        let early = Arc::new(AtomicBool::new(true));
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(Arc::new(OnEarly(early.clone())));
        let reply = |id: &str, provider: &str| json!({"type":"assistant","id":id,"content":[],"model":{"providerID":provider,"id":"m"}});
        let end = |id: &str, outcome: &str, kind: &str| json!({"type":"idle","id":id,"outcome":outcome,"error":{"type":kind,"message":"It broke."}});
        let stops = async |rows: Vec<Value>| -> Vec<Value> {
            engine.shown_rows("ses_bot", rows).await.iter().map(|row| row["metadata"]["kuvo"]["stop"]["actions"][0].clone()).collect()
        };
        let shown = stops(vec![reply("a", "codex-cli"), end("b", "failed", "agent"), reply("c", "codex-cli"), end("d", "failed", "agent")]).await;
        assert!(shown[1].is_null(), "an earlier turn's failure");
        assert_eq!((&shown[3]["id"], &shown[3]["account"]), (&json!("goBack"), &json!("codex-cli")));
        assert!(shown[3]["label"].as_str().unwrap().contains("1.9.0"));
        for rows in [
            vec![reply("a", "claude-code"), end("b", "failed", "agent")],
            vec![reply("a", "codex-cli"), end("b", "failed", "signin")],
            vec![reply("a", "codex-cli"), end("b", "interrupted", "agent")],
        ] {
            assert!(stops(rows).await[1].is_null());
        }
        early.store(false, Ordering::SeqCst);
        assert!(stops(vec![reply("a", "codex-cli"), end("b", "failed", "agent")]).await[1].is_null(), "back on a normal version");
    }
}
