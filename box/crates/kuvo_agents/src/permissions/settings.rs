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

/// The rules `session` (as it's kept) goes by on this computer as it's set now: yours (Settings ›
/// Permissions), and whether it allows the session's mode.
pub(crate) async fn rules_now(home: &Path, location: ConfigLocation, session: Value) -> io::Result<Vec<Rule>> {
    made_now(home, location, session, kuvo_store::session_rules::now).await
}

/// The mode it goes by here now.
pub(super) async fn mode_now(home: &Path, location: ConfigLocation, session: Value) -> io::Result<kuvo_store::session_rules::Mode> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        let here = kuvo_store::session_rules::Here::read(&home, matches!(location, ConfigLocation::Desktop));
        kuvo_store::session_rules::mode(&session, &here)
    }).await.map_err(Into::into)
}

/// Those of them you said yourself (`session_rules::said`).
pub(super) async fn said_now(home: &Path, location: ConfigLocation, session: Value) -> io::Result<Vec<Rule>> {
    made_now(home, location, session, kuvo_store::session_rules::said).await
}

async fn made_now(
    home: &Path,
    location: ConfigLocation,
    session: Value,
    make: fn(&Value, &kuvo_store::session_rules::Here) -> Vec<kuvo_store::session_rules::Rule>,
) -> io::Result<Vec<Rule>> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        let here = kuvo_store::session_rules::Here::read(&home, matches!(location, ConfigLocation::Desktop));
        converted(make(&session, &here))
    }).await.map_err(Into::into)
}

pub(super) fn converted(rules: Vec<kuvo_store::session_rules::Rule>) -> Vec<Rule> {
    rules.into_iter().map(|r| Rule::new(r.action, r.resource, match r.effect.as_str() {
        "allow" => Effect::Allow,
        "ask" => Effect::Ask,
        _ => Effect::Deny,
    })).collect()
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

pub(super) fn read(path: &Path, rules: &mut Vec<Rule>, kind: &str) -> io::Result<bool> {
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

pub(super) fn append_rules(info: &Value, rules: &mut Vec<Rule>, kind: &str) {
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
