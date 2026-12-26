//! Codex: `.codex/config.toml`, its rules and its agents, which count once Codex holds the folder
//! for trusted. (A project's hooks don't run there: Codex wants each one trusted in the person's own
//! settings. Nor may a project name a provider.)

use serde_json::{Map, Value, json};
use toml_edit::{DocumentMut, Item as Toml, TableLike, Value as TomlValue};

use super::{Item, Kind, Reader, fields, servers};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Codex];

pub(super) fn read(reader: &mut Reader) {
    let folder = reader.level.join(".codex");
    let mut files = vec![folder.join("config.toml")];
    files.extend(reader.listed(AGENTS, &folder.join("agents"), |file| file.extension().is_some_and(|end| end == "toml")));
    for file in files {
        let Some(text) = reader.text(AGENTS, &file) else { continue };
        let Ok(settings) = text.parse::<DocumentMut>() else {
            reader.unreadable(AGENTS, &file, "Its settings can't be read.");
            continue;
        };
        let settings = table(settings.as_table());
        servers(reader, AGENTS, &settings["mcp_servers"], &file);
        for (name, value) in fields(&settings["shell_environment_policy"]) {
            // (`set` has variables; the others say which of the person's a command starts with.)
            let set = value.as_object().filter(|_| name == "set");
            for (name, value) in set.into_iter().flatten() {
                let what = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                reader.add(Item { agents: AGENTS, kind: Kind::Environment, name, what, definition: value.clone(), file: &file });
            }
        }
        for name in ["zsh_path", "js_repl_node_path"] {
            if let Some(path) = settings[name].as_str() {
                reader.add(Item { agents: AGENTS, kind: Kind::Shell, name, what: path.to_owned(), definition: json!(path), file: &file });
            }
        }
    }
    for file in reader.listed(AGENTS, &folder.join("rules"), |file| file.extension().is_some_and(|end| end == "rules")) {
        let Some(text) = reader.text(AGENTS, &file) else { continue };
        // (A program of its own kind: what isn't a comment is shown and counts as it is.)
        let rules: Vec<_> = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).collect();
        if !rules.is_empty() {
            let name = file.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            reader.add(Item { agents: AGENTS, kind: Kind::Rule, name: &name, what: rules.join("\n"), definition: json!(rules), file: &file });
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
