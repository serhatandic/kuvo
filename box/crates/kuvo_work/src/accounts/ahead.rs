//! Who can be signed in to through OpenCode, for a computer where it isn't installed yet: the first
//! minutes offer them all the same, and install it for the one that's picked. The list is a release's
//! own (`scripts/refresh-opencode-providers.mjs`); once OpenCode is here, only what it says counts.

use serde_json::{Value, json};

const LIST: &str = include_str!("../../../../resources/catalogs/opencode-providers.json");

/// As OpenCode lists them where nobody is signed in.
pub fn providers() -> Vec<Value> {
    let mut list: Value = serde_json::from_str(LIST).expect("a list that's checked in");
    let Value::Array(mut providers) = list["providers"].take() else { return Vec::new() };
    for provider in &mut providers {
        if provider["methods"].is_null() {
            provider["methods"] = json!([{ "type": "key" }]);
        }
        provider["connections"] = json!([]);
    }
    providers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::account_facts;
    use kuvo_protocol::welcome::{self, Account};

    #[test]
    fn the_first_minutes_have_every_plan_before_opencode_is_installed() {
        let described = account_facts::describe(&providers(), false, &Default::default(), "This Mac", &Default::default());
        let listed: Vec<&(Value, Value)> = described.iter().filter(|(_, facts)| facts["listed"] == true).collect();
        assert!(listed.len() > 300 && listed.iter().all(|(_, facts)| facts["state"] == "signedOut" && facts["actions"][0]["id"] == "signIn"));
        let accounts: Vec<Account> = listed.iter()
            .map(|(account, facts)| Account { agent: false, id: account["id"].as_str().unwrap(), name: account["name"].as_str().unwrap(), plan: facts["plan"] == true })
            .collect();
        let plans = welcome::plans(&accounts);
        assert_eq!(plans.tiles.iter().map(|tile| (accounts[tile.at].id, tile.name)).collect::<Vec<_>>(), [
            ("github-copilot", "GitHub Copilot"),
            ("gitlab", "GitLab Duo"),
            ("opencode-go", "OpenCode Go"),
            ("opencode", "OpenCode Zen"),
            ("poe", "Poe"),
        ]);
        assert_eq!(plans.makers.iter().map(|maker| maker.name.as_ref()).collect::<Vec<_>>(), [
            "Alibaba", "Kimi", "KUAE Cloud", "MiniMax", "SCNet", "StepFun", "Tencent", "Umans", "Volcengine", "Xiaomi", "Z.AI", "Zhipu",
        ]);
        let others: Vec<&str> = plans.others.iter().map(|at| accounts[*at].id).collect();
        for id in ["anthropic", "openai", "openrouter", "xai", "digitalocean", "litellm"] {
            assert!(others.contains(&id), "{id}");
        }
        assert!(!others.contains(&"google-ai-plan") && !others.contains(&"claude-agent"), "a plan its own agent runs is there once");
    }
}
