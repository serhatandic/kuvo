//! Read Blocks from Kuvo’s settings and the project’s own settings files.

use super::{Effect, Rule};
use kuvo_store::files;
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
pub enum ConfigLocation {
    Desktop,
    Machine,
}

/// Global settings come from Kuvo’s own durable record.
/// Project layers are supplied in the engine's application order.
pub(crate) async fn read_blocks(
    home: &Path,
    location: ConfigLocation,
    project_layers: Vec<PathBuf>,
) -> io::Result<Vec<Rule>> {
    read_rules(home, location, project_layers, "tool.use").await
}

/// MCP server rules remain about the original server, even when its tools
/// share Kuvo's integration relay.
pub(crate) async fn read_mcp_rules(
    home: &Path,
    location: ConfigLocation,
    project_layers: Vec<PathBuf>,
) -> io::Result<Vec<Rule>> {
    read_rules(home, location, project_layers, "mcp.use").await
}

/// Your own rules (Settings › Permissions) as they are now, as a session keeps them.
pub(crate) async fn read_own(home: &Path, location: ConfigLocation, person: Option<PathBuf>) -> io::Result<Vec<Rule>> {
    let settings = kuvo_store::settings::value_async(home, matches!(location, ConfigLocation::Desktop)).await?;
    let said = |rule: &Value| Some((rule["action"].as_str()?.to_owned(), rule["resource"].as_str()?.to_owned(), rule["effect"].as_str()?.to_owned()));
    let rules: Vec<_> = settings["permissions"].as_array().into_iter().flatten().filter_map(said).collect();
    let held = kuvo_store::agent_rules::held(rules.iter().map(|(action, resource, effect)| (action.as_str(), resource.as_str(), effect.as_str())), person.as_deref());
    Ok(held.into_iter().filter_map(|rule| serde_json::from_value(serde_json::json!({"action": rule.action, "resource": rule.resource, "effect": rule.effect})).ok()).collect())
}

async fn read_rules(
    home: &Path,
    location: ConfigLocation,
    project_layers: Vec<PathBuf>,
    kind: &'static str,
) -> io::Result<Vec<Rule>> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut rules = Vec::new();
        let settings =
            kuvo_store::settings::value(&home, matches!(location, ConfigLocation::Desktop))?;
        append_rules(&settings, &mut rules, kind);
        for file in project_layers {
            read(&file, &mut rules, kind)?;
        }
        Ok(rules)
    })
    .await?
}

fn read(path: &Path, rules: &mut Vec<Rule>, kind: &str) -> io::Result<bool> {
    let Some(bytes) = files::read(path)? else {
        return Ok(false);
    };
    let info = settings_object(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Reading Blocks in {}: {error}", path.display()),
        )
    })?;
    append_rules(&info, rules, kind);
    Ok(true)
}

fn append_rules(info: &Value, rules: &mut Vec<Rule>, kind: &str) {
    rules.extend(
        info["policies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|policy| {
                let value = policy["resource"].as_str()?;
                let (action, resource) = match (kind, policy["action"].as_str()?) {
                    ("tool.use", "tool.use") => value.split_once(':').unwrap_or((value, "*")),
                    ("tool.use", "skill.use") => ("skill", value),
                    (kind, action) if kind == action => (kind, value),
                    _ => return None,
                };
                let resource = if resource.is_empty() { "*" } else { resource };
                let effect = match policy["effect"].as_str()? {
                    "allow" => Effect::Allow,
                    "ask" => Effect::Ask,
                    _ => Effect::Deny,
                };
                Some(Rule::new(action, resource, effect))
            }),
    );
}

pub(crate) use kuvo_store::settings::settings_object;
