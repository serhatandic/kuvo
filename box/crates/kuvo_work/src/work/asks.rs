//! What a bot asks you before it does it (PROTOCOL.md, "Work": `kuvo/work/asks`): making a
//! project, or cloning one, and using a plan's limit reset. Kept in `run/work/asks.json` until you
//! answer, on whichever client you use; their cards are `session_asks`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use super::{Work, session_asks::is_reset};

const ACTIONS: &[&str] = &["makeProject", "cloneProject", "resetLimits"];

/// A project's folder name, from its name: plain letters, digits, `.`, `_` and `-`.
pub fn folder_name(name: &str) -> Option<String> {
    let folded: String = name
        .nfkd()
        .filter(|ch| !('\u{300}'..='\u{36f}').contains(ch))
        .collect::<String>()
        .to_lowercase();
    let mut dashed = String::new();
    for ch in folded.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-') {
            dashed.push(ch);
        } else if !dashed.ends_with('-') {
            dashed.push('-');
        }
    }
    while dashed.contains("--") {
        dashed = dashed.replace("--", "-");
    }
    let trimmed = dashed.trim_matches(|ch| ch == '-' || ch == '.');
    let cut: String = trimmed.chars().take(60).collect();
    let cut = cut.trim_end_matches(['-', '.']);
    (!cut.is_empty()).then(|| cut.to_owned())
}

/// Where a project named so would go in `root`.
pub fn project_place(name: &str, root: Option<&Path>) -> Option<PathBuf> {
    Some(root?.join(folder_name(name)?))
}

/// The asks kept in `file` (`asks.json`): of the actions asked today.
pub(super) fn asks_in(file: &Path) -> Vec<Value> {
    let kept: Value = kuvo_store::files::text_of(file)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    kept["asks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|each| {
            // (A reset an older version asked for ended with the tool that waited for it.)
            each["id"].is_string()
                && (!is_reset(each) || each["late"] == true)
                && each["action"]
                    .as_str()
                    .is_some_and(|action| ACTIONS.contains(&action))
        })
        .cloned()
        .collect()
}

impl Work {
    pub(super) fn asks_file(&self) -> PathBuf {
        self.records.folder().join("asks.json")
    }

    pub(super) fn kept_asks(&self) -> Vec<Value> {
        asks_in(&self.asks_file())
    }

    /// What's asked now (not answered), as clients list them: of bots still here, and of other
    /// conversations.
    pub fn asks(&self) -> Vec<Value> {
        let root = self.settings.projects_folder().unwrap_or_default();
        let mut listed: Vec<Value> = self.work_asks.open()
            .into_iter()
            .map(|kept| {
                let mut listed = kept.clone();
                let listed_map = listed.as_object_mut().expect("an ask");
                for private in ["given", "why", "late", "lastAsked", "answering", "answered", "toldLate", "suggested", "group", "groupName"] {
                    listed_map.remove(private);
                }
                if is_reset(&kept) {
                    listed_map.insert("folder".into(), Value::Null);
                    return listed;
                }
                let named = kept["given"]["folder"].as_str().map(PathBuf::from);
                let folder = named.clone().or_else(|| {
                    project_place(kept["project"].as_str().unwrap_or_default(), root.as_deref())
                });
                listed_map.insert(
                    "folder".into(),
                    json!(folder.map(|folder| folder.display().to_string())),
                );
                if root.is_none()
                    && named.is_none()
                    && let Some(suggested) = self.settings.suggested()
                {
                    listed_map.insert("suggested".into(), json!(suggested.display().to_string()));
                }
                listed
            })
            .collect();
        listed.sort_by_key(|ask| ask["at"].as_i64().unwrap_or_default());
        listed
    }
}

#[cfg(test)]
mod tests {
    use super::folder_name;

    #[test]
    fn a_projects_folder_is_named_from_its_name() {
        assert_eq!(folder_name("Café Menu!").as_deref(), Some("cafe-menu"));
        assert_eq!(folder_name("  --My..App--  ").as_deref(), Some("my..app"));
        assert_eq!(folder_name("???"), None);
        assert_eq!(
            folder_name(&"a".repeat(80)).map(|name| name.len()),
            Some(60)
        );
    }
}
