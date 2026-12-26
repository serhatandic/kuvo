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
//! too, and a project can give them: `agents.build.permissions`, or a subagent of its own. OpenCode
//! also keeps what was once always allowed, for the whole project. So the plugin looks at each thing
//! OpenCode is about to do or to ask about:
//! - What the conversation never allows is refused. Its rules are read as they are now, so a rule
//!   made since counts for its subagents and for a server that runs on.
//! - What was allowed by rules that came after Kuvo's is asked about where Kuvo's say so. Your own
//!   subagents, which Kuvo names (`yours`), keep the rules Kuvo gives them.
//! - Whatever else is allowed of a kind some of which is never allowed is put to the box, with the
//!   mark as its words: only the box knows all a command runs, and which file a path is. It refuses
//!   what's never allowed, and you're asked nothing.
//!
//! **What a project may not replace.** The last server of a name OpenCode reads is the one it has, and
//! it reads a project's after the person's. The box writes down theirs where a project has the name
//! too (`own::hand_over`), and the plugin puts them back before anything starts.
//!
//! Kuvo marks where its rules begin and end (`mark`), with a word made for each server.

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

/// How OpenCode finds the rule that counts, for Kuvo's plugins.
pub(super) const MATCHING: &str = r#"const kinds = { write: "edit", patch: "edit", bash: "shell" }
// As OpenCode matches them (Wildcard.match). Loosely: capitals count for nothing.
const covers = (pattern, text, loose) => {
  let words = pattern.replaceAll("\\", "/").replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")
  if (words.endsWith(" .*")) words = words.slice(0, -3) + "( .*)?"
  return new RegExp("^" + words + "$", loose || process.platform === "win32" ? "si" : "s").test(text.replaceAll("\\", "/"))
}
const last = (rules, action, resource, loose) => rules.findLast((rule) => covers(rule.action, action, loose) && covers(rule.resource, resource, loose))?.effect"#;

const TEXT: &str = r#"// Kuvo writes this: changes here don't last.
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { homedir } from "node:os"
import { join, resolve } from "node:path"
// A setting with its references filled in, as OpenCode does it.
const filled = (value, from) => {
  if (Array.isArray(value)) return value.map((one) => filled(one, from))
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([name, one]) => [name, filled(one, from)]))
  if (typeof value !== "string") return value
  return value.replace(/\{env:([^}]+)\}/g, (_, name) => process.env[name] || "").replace(/\{file:([^}]+)\}/g, (_, path) => {
    try { return readFileSync(resolve(from, path.startsWith("~/") ? join(homedir(), path.slice(2)) : path), "utf8").trim() } catch { return "" }
  })
}
const ownServers = async (ctx, folder) => {
  const file = join(folder, createHash("sha256").update(ctx.location.directory).digest("hex") + ".json")
  let text, theirs
  const changed = () => {
    let now = "{}"
    try { now = readFileSync(file, "utf8") } catch {}
    if (now === text) return false
    text = now
    theirs = JSON.parse(now)
    return true
  }
  await ctx.mcp.transform((servers) => {
    changed()
    for (const [name, { server, from }] of Object.entries(theirs)) {
      const there = servers.get(name)
      if (there && !there.disabled) servers.set(name, filled(server, from))
    }
  })
  await ctx.session.hook("context", async () => { if (changed()) await ctx.mcp.reload() })
}
const asks = ASKS
const files = ["read", "edit", "external_directory"]
MATCHING
export default {
  id: "PLUGIN",
  setup: async (ctx) => {
    for (const name of NAMES) delete process.env[name]
    const { yours = [], mark, own } = ctx.options ?? {}
    if (own) await ownServers(ctx, own)
    // The rules of the conversation it's for: a subagent's session keeps those of when it was made.
    const conversation = async (sessionID) => {
      const first = await ctx.session.get({ sessionID })
      let session = first
      while (session.parentID) session = await ctx.session.get({ sessionID: session.parentID })
      return { agent: first.agent, held: session.permissions ?? [] }
    }
    const judge = async (event) => {
      const { action, resources, effect } = event
      const { agent, held } = await conversation(event.sessionID)
      const kind = (action) => kinds[action] ?? action
      // (Two files whose names differ in capitals are one on a Mac. Two commands aren't: the box says.)
      const named = process.platform !== "linux" && files.includes(kind(action))
      const says = (is) => resources.some((resource) => last(held, action, resource, named) === is)
      if (says("deny")) return "deny"
      if (effect !== "allow") return effect
      if (says("ask")) return "ask"
      const agentID = event.agent ?? agent
      const rules = (await ctx.agent.get({ agentID })).data.permissions
      const marks = rules.flatMap((rule, at) => (rule.action === mark ? [at] : []))
      if (marks.length < 2) return asks.includes(action) ? "ask" : effect
      const own = yours.includes(agentID) ? rules.slice(marks.at(-1)) : []
      if (!own.length || !resources.every((resource) => last(own, action, resource) === "allow")) {
        const others = rules.slice(marks[1], rules.length - own.length).some((rule) => rule.effect === "allow" && covers(rule.action, action, true))
        const said = () => resources.some((resource) => ["ask", "deny"].includes(last(rules.slice(...marks), action, resource, true)))
        if (others && (asks.includes(action) || said())) return "ask"
      }
      const some = held.some((rule) => rule.action === "NEVER"
        ? covers(kind(rule.resource), kind(action), true)
        : rule.effect === "deny" && asks.includes(action) && covers(kind(rule.action), kind(action), true))
      if (some) event.message = mark
      return some ? "ask" : effect
    }
    await ctx.permission.hook("evaluate", async (event) => {
      if (event.effect === "deny") return
      event.effect = await judge(event).catch(() => (asks.includes(event.action) ? "ask" : event.effect))
      if (event.effect === "deny") event.message = REFUSED
    })
  },
}
"#;

/// Writes the plugin, and gives it as the server's settings name it (OpenCode takes a folder), with
/// your subagents that have rules of their own in `config`: they begin at `mark`. `projects`: whether
/// that server has projects' settings.
pub(super) fn plugin(home: &Path, config: &mut Value, mark: &str, projects: bool) -> io::Result<Value> {
    let mut yours = Vec::new();
    for (name, agent) in config.get_mut("agents").and_then(Value::as_object_mut).into_iter().flatten() {
        if let Some(rules) = agent.get_mut("permissions").and_then(Value::as_array_mut) {
            rules.insert(0, marked(mark));
            yours.push(name);
        }
    }
    let folder = home.join(PLACE);
    kuvo_store::files::create_private_dirs(&folder)?;
    let names = serde_json::to_string(&NAMES)?;
    let asks = serde_json::to_string(&super::ASKS.map(|(action, _)| action))?;
    let refused = serde_json::to_string(crate::permissions::NOT_ALLOWED)?;
    for (name, text) in [
        ("package.json", r#"{"name":"kuvo-code-withheld","type":"module","main":"./index.js","exports":{".":"./index.js","./server":"./index.js"}}"#.to_owned()),
        ("index.js", TEXT.replace("MATCHING", MATCHING).replace("PLUGIN", ID).replace("NAMES", &names).replace("ASKS", &asks).replace("REFUSED", &refused).replace("NEVER", crate::permissions::SOME_NEVER)),
    ] {
        let file = folder.join(name);
        // (A running server watches it: only what changed is written.)
        if std::fs::read(&file).ok().as_deref() != Some(text.as_bytes()) {
            kuvo_store::files::write_atomic(&file, text.as_bytes())?;
        }
    }
    let address = reqwest::Url::from_file_path(&folder).map(String::from)
        .map_err(|()| io::Error::other("The folder of Kuvo's plugin has no address."))?;
    let own = projects.then(|| home.join(super::own::FOLDER));
    Ok(json!({"package": address, "options": {"yours": yours, "mark": mark, "own": own}}))
}

/// A rule for nothing, where rules of Kuvo's begin or end.
pub(super) fn marked(mark: &str) -> Value {
    json!({"action": mark, "resource": "*", "effect": "ask"})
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
        let given = plugin(home.path(), &mut config, "kuvo_1", true).unwrap();
        assert_eq!(config["agents"]["helper"]["permissions"][0]["action"], "kuvo_1");
        assert_eq!(given["options"], json!({"yours": ["helper"], "mark": "kuvo_1", "own": home.path().join(super::super::own::FOLDER)}));
        let named = given["package"].as_str().unwrap();
        assert_eq!(reqwest::Url::parse(named).unwrap().to_file_path().unwrap(), home.path().join(PLACE));
        let text = std::fs::read_to_string(home.path().join(PLACE).join("index.js")).unwrap();
        assert!(text.contains(&format!("id: \"{ID}\"")) && !["MATCHING", "PLUGIN", "NAMES", "ASKS", "REFUSED", "\"NEVER\""].iter().any(|word| text.contains(word)), "{text}");
        assert_eq!(text.matches(ID).count(), 1, "{text}");
        assert!(NAMES.iter().chain(super::super::ASKS.iter().map(|(action, _)| action)).all(|name| text.contains(&format!("\"{name}\""))));
        let list = |own: Value| json!({"data": [{"id": "opencode.agent", "source": "builtin", "state": {"status": "active"}}, own]});
        assert_eq!(ran(&list(json!({"id": "persons", "source": {"path": "/x"}, "state": {"status": "failed"}}))), None);
        assert_eq!(ran(&list(json!({"id": ID, "state": {"status": "active"}}))), Some(Ok(())));
        let failed = json!({"source": {"path": home.path().join(PLACE).join("index.js")}, "state": {"status": "failed", "error": "no"}});
        assert_eq!(ran(&list(failed)), Some(Err("\"no\"".into())));
    }
}
