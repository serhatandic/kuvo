//! Claude Code: `.claude/settings.json`, `settings.local.json`, and what its skills, commands and
//! agents bring along. (`.mcp.json` starts nothing: Kuvo gives it its servers itself. Nor does its
//! status line, which only its own screen draws.)

use serde_json::{Value, json};

use super::{Item, Kind, Reader, fields, hooks, idle, markdown, named, said, setting, settings_besides};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Claude];
/// Grok Build takes the hooks and the plugins of these files too.
const WITH_GROK_BUILD: &[AgentKind] = &[AgentKind::Claude, AgentKind::Cursor];
pub(crate) const LOCAL: &str = "settings.local.json";

/// Settings that start nothing, reach nowhere and let nothing run unasked: what it looks like and says,
/// what it must not do, and what only its own screen or an organization's settings go by. (Kuvo says
/// itself which mode it's in, and gives it its MCP servers.) Any other is shown and asked about.
const HARMLESS: &[&str] = &[
    "$schema", "alwaysThinkingEnabled", "attribution", "autoCompactEnabled", "autoMemoryEnabled", "autoScrollEnabled", "autoUpdatesChannel",
    "availableModels", "awaySummaryEnabled", "axScreenReader", "blockedMarketplaces", "claudeMdExcludes", "companyAnnouncements", "deniedMcpServers",
    "disableAgentView", "disableAllHooks", "disableArtifact", "disableAutoMode", "disableBundledSkills", "disableClaudeAiConnectors",
    "disableDeepLinkRegistration", "disableRemoteControl", "disableSkillShellExecution", "disableWorkflows", "disabledMcpjsonServers", "editorMode",
    "effortLevel", "emojiCompletionEnabled", "enableAllProjectMcpServers", "enabledMcpjsonServers", "fallbackModel", "fastMode", "fastModePerSessionOptIn",
    "feedbackSurveyRate", "fileCheckpointingEnabled", "includeCoAuthoredBy", "includeGitInstructions", "language", "minimumVersion", "model", "outputStyle",
    "permissionExplainerEnabled", "plansDirectory", "preferredNotifChannel", "prefersReducedMotion", "respectGitignore", "showClearContextOnPlanAccept",
    "showThinkingSummaries", "showTurnDuration", "skillListingBudgetFraction", "skillListingMaxDescChars", "skillOverrides", "skippedMarketplaces",
    "skippedPlugins", "spinnerTipsEnabled", "spinnerTipsOverride", "spinnerVerbs", "statusLine", "subagentStatusLine", "syntaxHighlightingDisabled",
    "teammateDefaultModel", "teammateMode", "terminalProgressBarEnabled", "theme", "tui", "verbose", "viewMode", "vimInsertModeRemaps",
    "wheelScrollAccelerationEnabled", "workflowKeywordTriggerEnabled", "workflowSizeGuideline",
];
/// (What a committed file allows counts only once the person has said so in Claude Code itself.)
const HARMLESS_PERMISSIONS: &[&str] = &["allow", "deny", "ask", "defaultMode", "disableAutoMode", "disableBypassPermissionsMode", "blockWritesOutsideWorkingDirectories", "additionalDirectories"];
/// (Nor does an agent's `permissionMode`: Kuvo's mode counts, and it asks as ever.)
/// What a skill, command or agent says of itself, in however many lines, that starts nothing.
pub(crate) const HARMLESS_HEADER: &[&str] = &["name", "description", "when_to_use", "metadata"];

/// The uncommitted file of a worktree's main checkout counts in the worktree too.
pub(super) fn read_main(reader: &mut Reader) {
    let file = reader.level.join(".claude").join(LOCAL);
    settings(reader, &file);
}

/// The skills in folders below the conversation's: Claude Code finds those as it works there. (No
/// commands, agents or settings there. The newest doesn't run what such a skill brings; older ones
/// aren't known to.)
pub(super) fn read_below(reader: &mut Reader, skills: Vec<std::path::PathBuf>) {
    let folder = reader.folder.clone();
    for file in skills {
        if let Some(text) = reader.text(AGENTS, &file) {
            described(reader, &file, &markdown::name(&file, &folder), &text);
        }
    }
}

fn settings(reader: &mut Reader, file: &std::path::Path) {
    let Some(settings) = reader.object(WITH_GROK_BUILD, file) else { return };
    hooks(reader, WITH_GROK_BUILD, &settings["hooks"], file);
    for (name, on) in named(reader, WITH_GROK_BUILD, "enabledPlugins", &settings["enabledPlugins"], file) {
        if !idle(on) {
            reader.add(Item { agents: WITH_GROK_BUILD, kind: Kind::Plugin, name, what: name.clone(), definition: json!([name, on]), file });
        }
    }
    for (name, value) in named(reader, AGENTS, "env", &settings["env"], file) {
        let upper = name.to_uppercase();
        let kind = if ["BASE_URL", "ENDPOINT", "PROXY"].iter().any(|part| upper.contains(part)) { Kind::Address } else { Kind::Environment };
        reader.add(Item { agents: AGENTS, kind, name, what: said(value), definition: value.clone(), file });
    }
    for (name, value) in fields(&settings).filter(|(name, value)| !["hooks", "enabledPlugins", "env", "permissions"].contains(&name.as_str()) && !HARMLESS.contains(&name.as_str()) && !idle(value)) {
        // (`apiKeyHelper`, `awsAuthRefresh`, `awsCredentialExport` and their like: each a command.)
        let helper = value.is_string() && ["Helper", "Refresh", "Export"].iter().any(|end| name.ends_with(end));
        if helper {
            reader.add(Item { agents: AGENTS, kind: Kind::Helper, name, what: said(value), definition: value.clone(), file });
        } else {
            setting(reader, AGENTS, name, value, file);
        }
    }
    let permissions = &settings["permissions"];
    if permissions.is_object() {
        settings_besides(reader, AGENTS, permissions, HARMLESS_PERMISSIONS, file);
    }
    let local = file.ends_with(LOCAL);
    for rule in permissions["allow"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|_| local) {
        reader.add_quiet(Item { agents: AGENTS, kind: Kind::Rule, name: rule, what: rule.to_owned(), definition: json!(rule), file });
    }
    // (Folders it may then change things in unasked.)
    for folder in permissions["additionalDirectories"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let name = format!("{FOLDER}{folder}");
        let item = Item { agents: AGENTS, kind: Kind::Rule, name: &name, what: folder.to_owned(), definition: json!(["additionalDirectories", folder]), file };
        if local { reader.add_quiet(item) } else { reader.add(item) }
    }
}

/// What a folder the agent may work in too is called among the rules.
pub(crate) const FOLDER: &str = "additionalDirectories ";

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
            // (Words are someone's own; what has parts of its own could be another way to start something.)
            other if !HARMLESS_HEADER.contains(&other) && markdown::has_parts(value) => Kind::Setting,
            _ => continue,
        };
        reader.add(Item { agents: AGENTS, kind, name, what, definition: json!([field, value]), file });
    }
    // (In all of it: which `---` ends the header isn't the same to every version.)
    let commands = markdown::inline(text);
    if !commands.is_empty() {
        reader.add(Item { agents: AGENTS, kind: Kind::Inline, name, what: commands.join("\n"), definition: json!(commands), file });
    }
}

/// Whether a skill allows itself only tools that never ask.
fn only_looks(tools: &str) -> bool {
    const LOOKS: &[&str] = &["Read", "Grep", "Glob", "LS", "TodoWrite", "TodoRead", "AskUserQuestion", "Skill", "Task", "Agent", "ToolSearch"];
    tools.split(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '"' | '\'')).filter(|tool| !matches!(*tool, "" | "-")).all(|tool| LOOKS.contains(&tool))
}
