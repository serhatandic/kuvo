//! Kuvo's plugin for its own OpenCode server: what its settings can't say.
//!
//! **What nothing that server starts may have.**
//! The settings have the key to Kuvo's tools, and the password opens the server. OpenCode reads
//! them once, as it starts, but passes its whole environment on to every program: commands, MCP
//! servers, formatters. Its hook for a command's environment (`shell.create.before`) covers
//! commands alone, and only once that folder's plugins run. So a small plugin of Kuvo's, named in
//! those settings, takes them out of the server's own environment, for all of it at once. The
//! server isn't used until that has run (`Inner::withhold`).
//!
//! **What a project may not allow.** An agent's own rules come after everyone's in OpenCode, Kuvo's
//! too, and a project can give them: `agents.build.permissions`, or a subagent of its own. So what
//! one is allowed by those is asked about all the same.
//! Your own subagents, which Kuvo names (`yours`), keep the rules Kuvo gives them, from `OWN` on.

use std::{io, path::Path};

use serde_json::{Value, json};

const NAMES: [&str; 5] = [
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_PASSWORD",
    "OPENCODE_SERVER_PASSWORD",
    "OPENCODE_USERNAME",
    "OPENCODE_SERVER_USERNAME",
];

const ID: &str = "kuvo-code.withheld";
const PLACE: &str = "run/agents/opencode-plugin";

/// Where Kuvo's rules for a subagent of yours begin: a project can have given one of its name some.
const OWN: &str = "kuvo_own";

const TEXT: &str = r#"// Kuvo writes this: changes here don't last.
const asks = ASKS
const covers = (pattern, action) => new RegExp("^" + pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".") + "$").test(action)
export default {
  id: "PLUGIN",
  setup: async (ctx) => {
    for (const name of NAMES) delete process.env[name]
    const yours = ctx.options?.yours ?? []
    // Whether rules that came after Kuvo's, and that Kuvo didn't give it, let the agent do it.
    const letIn = async (agentID, action) => {
      const rules = (await ctx.agent.get({ agentID })).data.permissions
      const said = rules.findIndex((rule) => rule.action === asks[0] && rule.resource === "*" && rule.effect === "ask")
      const own = yours.includes(agentID) ? rules.findLastIndex((rule) => rule.action === "OWN") : rules.length
      return rules.some((rule, at) => at > said && at < own && rule.effect === "allow" && covers(rule.action, action))
    }
    await ctx.permission.hook("evaluate", async (event) => {
      if (event.effect !== "allow" || !asks.includes(event.action)) return
      if (!event.agent || (await letIn(event.agent, event.action).catch(() => true))) event.effect = "ask"
    })
  },
}
"#;

/// Writes the plugin, and gives it as the server's settings name it (OpenCode takes a folder), with
/// your subagents that have rules of their own in `config`.
pub(super) fn plugin(home: &Path, config: &mut Value) -> io::Result<Value> {
    let mut yours = Vec::new();
    for (name, agent) in config.get_mut("agents").and_then(Value::as_object_mut).into_iter().flatten() {
        if let Some(rules) = agent.get_mut("permissions").and_then(Value::as_array_mut) {
            rules.insert(0, json!({"action": OWN, "resource": "*", "effect": "ask"}));
            yours.push(name);
        }
    }
    let folder = home.join(PLACE);
    kuvo_store::files::create_private_dirs(&folder)?;
    let names = serde_json::to_string(&NAMES)?;
    let asks = serde_json::to_string(&super::ASKS.map(|(action, _)| action))?;
    for (name, text) in [
        ("package.json", r#"{"name":"kuvo-code-withheld","type":"module","main":"./index.js","exports":{".":"./index.js","./server":"./index.js"}}"#.to_owned()),
        ("index.js", TEXT.replace("PLUGIN", ID).replace("OWN", OWN).replace("NAMES", &names).replace("ASKS", &asks)),
    ] {
        let file = folder.join(name);
        // (A running server watches it: only what changed is written.)
        if std::fs::read(&file).ok().as_deref() != Some(text.as_bytes()) {
            kuvo_store::files::write_atomic(&file, text.as_bytes())?;
        }
    }
    let address = reqwest::Url::from_file_path(&folder).map(String::from)
        .map_err(|()| io::Error::other("The folder of Kuvo's plugin has no address."))?;
    Ok(json!({"package": address, "options": {"yours": yours}}))
}

/// Whether it has run, from the server's list of plugins: none while it's still loading.
pub(super) fn ran(plugins: &Value) -> Option<Result<(), String>> {
    let status = |plugin: &Value| plugin["state"]["status"].as_str().map(str::to_owned);
    plugins["data"].as_array()?.iter().find_map(|plugin| {
        if plugin["id"] == ID && status(plugin).as_deref() == Some("active") {
            return Some(Ok(()));
        }
        let ours = plugin["id"] == ID
            || plugin["source"]["path"].as_str().is_some_and(|path| path.replace('\\', "/").contains(PLACE));
        (ours && status(plugin).as_deref() == Some("failed"))
            .then(|| Err(plugin["state"]["error"].to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_plugin_is_named_by_its_folder_and_known_once_it_ran() {
        let home = tempfile::Builder::new().prefix("a home").tempdir().unwrap();
        let mut config = json!({"agents": {"helper": {"permissions": [{"action": "*", "resource": "*", "effect": "allow"}]}, "other": {}}});
        let given = plugin(home.path(), &mut config).unwrap();
        assert_eq!(config["agents"]["helper"]["permissions"][0]["action"], OWN);
        assert_eq!(given["options"], json!({"yours": ["helper"]}));
        let named = given["package"].as_str().unwrap();
        assert_eq!(reqwest::Url::parse(named).unwrap().to_file_path().unwrap(), home.path().join(PLACE));
        let text = std::fs::read_to_string(home.path().join(PLACE).join("index.js")).unwrap();
        assert!(text.contains(&format!("id: \"{ID}\"")) && !["PLUGIN", "OWN", "NAMES", "ASKS"].iter().any(|word| text.contains(word)), "{text}");
        assert_eq!(text.matches(ID).count(), 1, "{text}");
        assert!(NAMES.iter().chain(super::super::ASKS.iter().map(|(action, _)| action)).all(|name| text.contains(&format!("\"{name}\""))));
        let list = |own: Value| json!({"data": [{"id": "opencode.agent", "source": "builtin", "state": {"status": "active"}}, own]});
        assert_eq!(ran(&list(json!({"id": "persons", "source": {"path": "/x"}, "state": {"status": "failed"}}))), None);
        assert_eq!(ran(&list(json!({"id": ID, "state": {"status": "active"}}))), Some(Ok(())));
        let failed = json!({"source": {"path": home.path().join(PLACE).join("index.js")}, "state": {"status": "failed", "error": "no"}});
        assert_eq!(ran(&list(failed)), Some(Err("\"no\"".into())));
    }
}
