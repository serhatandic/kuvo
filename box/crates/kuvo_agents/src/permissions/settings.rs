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
pub async fn read_blocks(
    home: &Path,
    location: ConfigLocation,
    project_layers: Vec<PathBuf>,
) -> io::Result<Vec<Rule>> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut rules = Vec::new();
        let settings =
            kuvo_store::settings::value(&home, matches!(location, ConfigLocation::Desktop))?;
        append_rules(&settings, &mut rules);
        for file in project_layers {
            read(&file, &mut rules)?;
        }
        Ok(rules)
    })
    .await?
}

fn read(path: &Path, rules: &mut Vec<Rule>) -> io::Result<bool> {
    let Some(bytes) = files::read(path)? else {
        return Ok(false);
    };
    let info = settings_object(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Reading Blocks in {}: {error}", path.display()),
        )
    })?;
    append_rules(&info, rules);
    Ok(true)
}

fn append_rules(info: &Value, rules: &mut Vec<Rule>) {
    rules.extend(
        info["policies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|policy| {
                let value = policy["resource"].as_str()?;
                let (action, resource) = match policy["action"].as_str()? {
                    "tool.use" => value.split_once(':').unwrap_or((value, "*")),
                    "skill.use" => ("skill", value),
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
