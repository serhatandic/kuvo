//! Claude Code: `.claude/settings.json`, `settings.local.json`, and what its skills, commands and
//! agents bring along. (`.mcp.json` starts nothing: Kuvo gives it its servers itself. Nor does its
//! status line, which only its own screen draws.)

use serde_json::{Value, json};

use super::{Item, Kind, Reader, fields, hooks, markdown};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Claude];
pub(crate) const LOCAL: &str = "settings.local.json";

/// The uncommitted file of a worktree's main checkout counts in the worktree too.
pub(super) fn read_main(reader: &mut Reader) {
    let file = reader.level.join(".claude").join(LOCAL);
    settings(reader, &file);
}

fn settings(reader: &mut Reader, file: &std::path::Path) {
    if let Some(settings) = reader.object(AGENTS, file) {
        hooks(reader, AGENTS, &settings["hooks"], file);
        for (name, value) in fields(&settings) {
            // (`apiKeyHelper`, `awsAuthRefresh`, `awsCredentialExport` and their like: each a command.)
            let helper = ["Helper", "Refresh", "Export"].iter().any(|end| name.ends_with(end));
            if let (true, Some(command)) = (helper, value.as_str().filter(|command| !command.trim().is_empty())) {
                reader.add(Item { agents: AGENTS, kind: Kind::Helper, name, what: command.to_owned(), definition: value.clone(), file });
            }
        }
        for (name, value) in fields(&settings["env"]) {
            let upper = name.to_uppercase();
            let kind = if ["BASE_URL", "ENDPOINT", "PROXY"].iter().any(|part| upper.contains(part)) { Kind::Address } else { Kind::Environment };
            let what = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            reader.add(Item { agents: AGENTS, kind, name, what, definition: value.clone(), file });
        }
        if file.ends_with(LOCAL) {
            for rule in settings["permissions"]["allow"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                reader.add_quiet(Item { agents: AGENTS, kind: Kind::Rule, name: rule, what: rule.to_owned(), definition: json!(rule), file });
            }
        }
    }
}

pub(super) fn read(reader: &mut Reader) {
    let folder = reader.level.join(".claude");
    for name in ["settings.json", LOCAL] {
        settings(reader, &folder.join(name));
    }
    for part in ["skills", "commands", "agents"] {
        let folder = folder.join(part);
        for file in reader.listed(AGENTS, &folder, |file| if part == "skills" { file.ends_with("SKILL.md") || file.ends_with(".claude-plugin/plugin.json") } else { markdown::is(file) }) {
            if file.ends_with(".claude-plugin/plugin.json") {
                plugin(reader, &file);
            } else if let Some(text) = reader.text(AGENTS, &file) {
                described(reader, &file, &markdown::name(&file, &folder), &text);
            }
        }
    }
}

/// A whole plugin among the skills.
fn plugin(reader: &mut Reader, file: &std::path::Path) {
    let Some(root) = file.parent().and_then(|folder| folder.parent()) else { return };
    let name = root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let what = reader.relative(root);
    super::plugin(reader, AGENTS, &name, what, Value::Null, root, file);
}

fn described(reader: &mut Reader, file: &std::path::Path, name: &str, text: &str) {
    let parts = markdown::parts(text);
    let header = match parts.header {
        Ok(header) => header,
        Err(why) => return reader.unreadable(AGENTS, file, why),
    };
    for (field, value) in &header {
        let what = value.trim().to_owned();
        let kind = match field.as_str() {
            _ if what.is_empty() || matches!(what.as_str(), "[]" | "{}") => continue,
            "hooks" => Kind::Hook,
            "mcpServers" => Kind::Server,
            "allowed-tools" if !only_looks(&what) => Kind::Rule,
            _ => continue,
        };
        reader.add(Item { agents: AGENTS, kind, name, what, definition: json!([field, value]), file });
    }
    let commands = markdown::inline(parts.text);
    if !commands.is_empty() {
        reader.add(Item { agents: AGENTS, kind: Kind::Inline, name, what: commands.join("\n"), definition: json!(commands), file });
    }
}

/// Whether a skill allows itself only tools that never ask.
fn only_looks(tools: &str) -> bool {
    const LOOKS: &[&str] = &["Read", "Grep", "Glob", "LS", "TodoWrite", "TodoRead", "AskUserQuestion", "Skill", "Task", "Agent", "ToolSearch"];
    tools.split(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '"' | '\'')).filter(|tool| !matches!(*tool, "" | "-")).all(|tool| LOOKS.contains(&tool))
}
