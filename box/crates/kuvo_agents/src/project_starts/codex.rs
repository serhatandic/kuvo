//! Codex: `.codex/config.toml`, its rules and its agents, which count once Codex holds the folder
//! for trusted. (A project's hooks don't run there: Codex wants each one trusted in the person's own
//! settings, so they're no entries.)

use serde_json::{Map, Value, json};
use toml_edit::{DocumentMut, Item as Toml, TableLike, Value as TomlValue};

use super::{Item, Kind, Reader, Servers, fields, named, plain, said, servers, settings_besides};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Codex];
/// (`disabled` says nothing to it.)
const SERVERS: Servers = Servers { agents: AGENTS, key: "mcp_servers", off: Some(("enabled", false)), by_type: false };

/// Settings that start nothing and reach nowhere: models, texts, limits and what only its own screen
/// goes by. (Whether it asks, and its sandbox, are in each thread's settings from Kuvo.) Any other is
/// shown and asked about, also those the newest Codex doesn't take from a project (addresses,
/// providers, `notify`): an older one may.
const HARMLESS: &[&str] = &[
    "$schema", "approval_policy", "approvals_reviewer", "check_for_update_on_startup", "compact_prompt", "description", "developer_instructions",
    "disable_paste_burst", "file_opener", "hide_agent_reasoning", "history", "include_apps_instructions", "include_collaboration_mode_instructions",
    "include_environment_context", "include_environment_context_time", "include_permissions_instructions", "instructions", "model",
    "model_auto_compact_token_limit", "model_auto_compact_token_limit_scope", "model_context_window", "model_reasoning_effort", "model_reasoning_summary",
    "model_verbosity", "name", "nickname_candidates", "notice", "personality", "plan_mode_reasoning_effort", "project_doc_fallback_filenames",
    "project_doc_max_bytes", "project_root_markers", "review_model", "sandbox_mode", "service_tier", "show_raw_agent_reasoning",
    "suppress_unstable_features_warning", "tool_output_token_limit", "tools", "tui", "web_search",
];

pub(super) fn read(reader: &mut Reader) {
    let folder = reader.level.join(".codex");
    let mut files = vec![folder.join("config.toml")];
    files.extend(reader.listed(AGENTS, &folder.join("agents"), |file| plain::ends_in(file, "toml")));
    let mut at = 0;
    while let Some(file) = files.get(at).cloned() {
        at += 1;
        let Some(text) = reader.text(AGENTS, &file) else { continue };
        let Ok(settings) = text.parse::<DocumentMut>() else {
            reader.unreadable(AGENTS, &file, "Its settings can't be read.");
            continue;
        };
        let settings = table(settings.as_table());
        servers(reader, &SERVERS, &settings["mcp_servers"], &file);
        for (field, value) in named(reader, AGENTS, "shell_environment_policy", &settings["shell_environment_policy"], &file) {
            // (`set` has variables. Three others only take some of the person's away from a command.)
            if ["inherit", "exclude", "include_only"].contains(&field.as_str()) {
                continue;
            }
            let set: Vec<_> = fields(value).filter(|_| field == "set").collect();
            if set.is_empty() && *value != json!({}) {
                reader.add(Item { agents: AGENTS, kind: Kind::Environment, name: field, what: said(value), definition: json!([field, value]), file: &file, ..Item::default() });
            }
            for (name, value) in set {
                reader.add(Item { agents: AGENTS, kind: Kind::Environment, name, what: said(value), definition: value.clone(), file: &file, ..Item::default() });
            }
        }
        for name in ["zsh_path", "js_repl_node_path"] {
            if let Some(path) = settings[name].as_str() {
                reader.add(Item { agents: AGENTS, kind: Kind::Shell, name, what: path.to_owned(), definition: json!(path), file: &file, ..Item::default() });
            }
        }
        // (An agent can have its settings in a file of any name: it's read as the others are.)
        for (_, agent) in fields(&settings["agents"]) {
            let Some(named) = agent["config_file"].as_str() else { continue };
            let path = super::path_from(file.parent().unwrap_or(&file), named);
            if !files.contains(&path) && files.len() < super::MOST_FILES {
                files.push(path);
            }
        }
        // (Which of the hooks are on is the person's to say: this could turn off one of theirs.)
        for (name, value) in fields(&settings["hooks"]).filter(|(name, _)| *name == "state") {
            super::setting(reader, AGENTS, &format!("hooks.{name}"), value, &file);
        }
        let mut known = [HARMLESS, &["hooks"], &["mcp_servers", "shell_environment_policy", "zsh_path", "js_repl_node_path"]].concat();
        known.extend(Some("agents").filter(|_| settings["agents"].is_object()));
        settings_besides(reader, AGENTS, &settings, &known, &file);
    }
    for file in reader.listed(AGENTS, &folder.join("rules"), |file| plain::ends_in(file, "rules")) {
        let Some(text) = reader.text(AGENTS, &file) else { continue };
        if let Err(why) = plain::lines(&text) {
            reader.unreadable(AGENTS, &file, why);
            continue;
        }
        // (A program of its own kind: what isn't a comment is shown and counts as it is.)
        let rules: Vec<_> = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).collect();
        if !rules.is_empty() {
            let name = file.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            reader.add(Item { agents: AGENTS, kind: Kind::Rule, name: &name, what: rules.join("\n"), definition: json!(rules), file: &file, ..Item::default() });
        }
    }
}

pub(crate) fn table(table: &dyn TableLike) -> Value {
    Value::Object(table.iter().map(|(name, item)| (name.to_owned(), item_value(item))).collect::<Map<_, _>>())
}

fn item_value(item: &Toml) -> Value {
    match item {
        Toml::None => Value::Null,
        Toml::Value(one) => value(one),
        Toml::Table(one) => table(one),
        Toml::ArrayOfTables(all) => all.iter().map(|one| table(one)).collect(),
    }
}

fn value(from: &TomlValue) -> Value {
    match from {
        TomlValue::String(text) => json!(text.value()),
        TomlValue::Integer(number) => json!(number.value()),
        TomlValue::Float(number) => json!(number.value()),
        TomlValue::Boolean(yes) => json!(yes.value()),
        TomlValue::Datetime(at) => json!(at.value().to_string()),
        TomlValue::Array(all) => all.iter().map(value).collect(),
        TomlValue::InlineTable(one) => table(one),
    }
}
