//! The second OpenCode server, for every project that's held (`project_starts`).
//!
//! OpenCode takes a project's settings, plugins, servers and formatters for the whole server or not at
//! all (`OPENCODE_DISABLE_PROJECT_CONFIG`). So conversations in a held project run on a server of the
//! same program without them, which starts with the first of these and parks as the shared one does.
//! Both have the same database: a conversation moves from one to the other between turns, and is
//! never on both. What's harmless of each project is in a file here for its folder, which this
//! plugin of Kuvo's gives OpenCode where it opens that folder.

use std::{fs, io, path::{Path, PathBuf}, time::{Duration, SystemTime}};

use reqwest::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::server::Use;

/// The server's folder, with its record.
pub(super) const FOLDER: &str = "run/agents/opencode-held";
const PLUGIN: &str = "plugin";
const PROJECTS: &str = "projects";
/// How long the end of a turn waits for its folder to be closed, at most.
const CLOSES: Duration = Duration::from_secs(3);

/// What has OpenCode leave a project's own settings be: its name now, and before.
pub(super) const WITHOUT_PROJECTS: [&str; 2] = ["OPENCODE_CONFIG_PROJECT_DISABLE", "OPENCODE_DISABLE_PROJECT_CONFIG"];

const TEXT: &str = r#"// Kuvo writes this: changes here don't last.
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { join } from "node:path"
const words = (text) => (text.match(/"[^"]*"|'[^']*'|\S+/g) ?? []).map((word) => word.replace(/^(["'])(.*)\1$/s, "$2"))
// A command's text with what was typed after it, as OpenCode fills it in.
const filled = (template, typed) => {
  const given = words(typed)
  const last = Math.max(0, ...(template.match(/\$[1-9]\d*/g) ?? []).map((name) => Number(name.slice(1))))
  const text = template.replace(/\$ARGUMENTS|\$([1-9]\d*)/g, (name, at) =>
    at === undefined ? typed : Number(at) === last ? given.slice(at - 1).join(" ") : given[at - 1] ?? "")
  return last || template.includes("$ARGUMENTS") || !typed.trim() ? text : `${text}\n\n${typed}`
}
MATCHING
const kind = (action) => kinds[action] ?? action
const builtin = ["build", "plan", "general", "explore"]
export default {
  id: "kuvo-code.held",
  setup: async (ctx) => {
    const name = createHash("sha256").update(ctx.location.directory).digest("hex") + ".json"
    const file = join(ctx.options.projects, name)
    let text, has
    const changed = () => {
      let now = "{}"
      try { now = readFileSync(file, "utf8") } catch {}
      if (now === text) return false
      text = now
      has = JSON.parse(now)
      return true
    }
    changed()
    await ctx.agent.transform((agents) => {
      for (const [id, agent] of Object.entries(has.agents ?? {})) {
        const there = agents.get(id)
        if (there && !builtin.includes(id)) continue
        const { permissions, own, ...rest } = agent
        // (One that's added has none of the rules everything here has.)
        const base = there ? [] : [...(agents.get(agent.mode === "primary" ? "build" : "general")?.permissions ?? [])]
        agents.update(id, (now) => { Object.assign(now, rest); now.permissions.push(...base) })
      }
    })
    await ctx.skill.transform((skills) => {
      for (const skill of has.skills ?? []) if (!skills.get(skill.id)) skills.add(skill)
    })
    await ctx.command.transform((commands) => {
      for (const { name, description, template } of has.commands ?? []) commands.add({
        name, description,
        execute: async ({ prompt, sessionID, delivery }) => {
          await ctx.session.prompt({ ...prompt, sessionID, text: filled(template, prompt.text), delivery })
        },
      })
    })
    // What the project forbids or has asked about counts whatever OpenCode lists after it, Kuvo's too.
    // So does what the person has in their own folder, which neither takes back.
    await ctx.permission.hook("evaluate", async (event) => {
      if (event.effect === "deny") return
      const agentID = event.agent ?? (await ctx.session.get({ sessionID: event.sessionID })).agent
      const agent = has.agents?.[agentID]
      const lists = [[has.rules, agent?.permissions], [has.own, agent?.own]]
        .map((lists) => lists.flatMap((rules) => rules ?? []).map((rule) => ({ ...rule, action: kind(rule.action) })))
      const says = (effect) => lists.some((rules) => event.resources.some((resource) => last(rules, kind(event.action), resource) === effect))
      if (says("deny")) event.effect = "deny"
      else if (says("ask")) event.effect = "ask"
    })
    await ctx.session.hook("context", async () => {
      if (changed()) await Promise.all([ctx.agent.reload(), ctx.skill.reload(), ctx.command.reload()])
    })
  },
}
"#;

/// Writes the plugin, and gives it as the server's settings name it.
pub(super) fn plugin(home: &Path) -> io::Result<Value> {
    let folder = home.join(FOLDER).join(PLUGIN);
    kuvo_store::files::create_private_dirs(&folder)?;
    for (name, text) in [("package.json", r#"{"name":"kuvo-code-held","type":"module","main":"./index.js","exports":{".":"./index.js","./server":"./index.js"}}"#), ("index.js", &TEXT.replace("MATCHING", super::withheld::MATCHING))] {
        write_changed(&folder.join(name), text.as_bytes())?;
    }
    let address = reqwest::Url::from_file_path(&folder).map(String::from)
        .map_err(|()| io::Error::other("The folder of Kuvo's plugin has no address."))?;
    Ok(json!({"package": address, "options": {"projects": home.join(FOLDER).join(PROJECTS)}}))
}

/// As the server starts, no folder is open there: what was handed over before goes.
pub(super) fn forget(home: &Path) {
    let _ = fs::remove_dir_all(home.join(FOLDER).join(PROJECTS));
}

/// What `directory` has of its project (`OpenCodeStart::parts`), for the server to find.
pub(super) fn hand_over(home: &Path, directory: &Path, parts: &Value) -> io::Result<()> {
    write_for(&home.join(FOLDER).join(PROJECTS), directory, parts)
}

/// The files in `folder` for `directory`: by its name as it's asked with, and as the disk has it.
/// OpenCode may use either.
fn files_for(folder: &Path, directory: &Path) -> Vec<PathBuf> {
    let mut names = vec![directory.to_owned(), kuvo_store::folders::real(directory)];
    names.dedup();
    names.iter().map(|name| folder.join(hex::encode(Sha256::digest(name.to_string_lossy().as_bytes())) + ".json")).collect()
}

pub(super) fn handed_over(folder: &Path, directory: &Path) -> bool {
    files_for(folder, directory).iter().any(|file| file.exists())
}

/// Writes what a plugin of Kuvo's finds in `folder` for `directory`.
pub(super) fn write_for(folder: &Path, directory: &Path, parts: &Value) -> io::Result<()> {
    kuvo_store::files::create_private_dirs(folder)?;
    let bytes = serde_json::to_vec(parts)?;
    files_for(folder, directory).iter().try_for_each(|file| write_changed(file, &bytes))
}

/// As a turn of `native` in `directory` ends on the shared server: its folder is closed there if
/// its project has something of its own for OpenCode. An open one is watched, and a plugin that
/// changes is started at once. Not while anything else is at work there: the last to end closes
/// it, or OpenCode does once nothing has happened there for a while.
pub(super) async fn close(used: &Use, native: &str, directory: &Path) {
    if used.server().held().is_none() {
        return;
    }
    let concerns = async {
        let home = kuvo_store::home::Home::new(used.server().root().to_owned()).ok()?;
        Some(crate::project_starts::view_now(&home, directory, None).await.ok()?.concerns(crate::accounts::AgentKind::OpenCode))
    };
    if concerns.await != Some(true) {
        return;
    }
    let closed = async {
        let active = used.call(Method::GET, "api/session/active", None, None).await?;
        let ids: Vec<String> = match &active["data"] {
            Value::Array(ids) => ids.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            Value::Object(ids) => ids.iter().filter(|(_, busy)| **busy != false).map(|(id, _)| id.clone()).collect(),
            _ => return Ok(()),
        };
        for id in ids.iter().filter(|id| *id != native) {
            let info = used.call(Method::GET, &format!("api/session/{id}"), None, None).await?;
            if info["data"]["location"]["directory"].as_str().is_none_or(|other| Path::new(other) == directory) {
                return Ok(());
            }
        }
        let shells = used.call(Method::GET, "api/shell", None, Some(directory)).await?;
        if shells["data"].as_array().is_none_or(|shells| shells.iter().any(|shell| shell["status"] == "running")) {
            return Ok(());
        }
        used.call(Method::DELETE, "api/debug/location", None, Some(directory)).await.map(drop)
    };
    match tokio::time::timeout(CLOSES, closed).await {
        Ok(Err(error)) => eprintln!("OpenCode could not close a project's folder: {}", std::io::Error::from(error)),
        Ok(Ok(())) | Err(_) => {}
    }
}

fn write_changed(file: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(file).ok().as_deref() == Some(bytes) {
        // (Its time says when it was last said.)
        let _ = fs::File::options().append(true).open(file).and_then(|file| file.set_modified(SystemTime::now()));
        return Ok(());
    }
    kuvo_store::files::write_atomic(file, bytes)
}
