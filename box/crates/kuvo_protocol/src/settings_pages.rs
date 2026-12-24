//! What a box's settings are (PROTOCOL.md, "A box's settings") where the words and shape are the
//! box's alone: the sections it lists; the pages This Computer, Clock, Instructions, New Sessions,
//! Git, Worktrees, Storage, Archived Sessions, Browser and Advanced, and the Activity Card's
//! switches; an Accounts row's update notice; and how a size is said.
//! One definition: the box describes these pages from what it reads, and the app's stand-in plays
//! the box from the same with made-up values, so the app's tests and pictures can't show a row the
//! box doesn't send. A page comes without its rows' revisions: whoever answers adds them.

pub mod accounts;
pub mod activity;
pub mod advanced;
pub mod agents;
pub mod archived;
pub mod browser;
pub mod clock;
pub mod computer;
pub mod damaged;
pub mod every_account;
pub mod everywhere;
pub mod instructions;
pub mod marks;
pub mod models;
pub mod new_sessions;
pub mod permissions;
pub mod sections;
pub mod storage;
pub mod updates;
pub mod worktrees;

use serde_json::{Value, json};

/// Keep the picker's provider description once, on its first model, even in
/// settings pages that repeat the same catalog for several controls.
pub fn model_choices(offered: &Value) -> Vec<Value> {
    let mut providers: std::collections::HashMap<_, _> = offered["providers"]
        .as_array().into_iter().flatten()
        .filter_map(|row| Some((row["id"].as_str()?, row)))
        .collect();
    offered["models"].as_array().into_iter().flatten().filter_map(|model| {
        let provider = model["providerID"].as_str()?;
        let id = model["id"].as_str()?;
        let title = model["name"].as_str().unwrap_or(id);
        let mut choice = json!({"id":format!("{provider}/{id}"),"title":title,"model":{"providerID":provider,"id":id}});
        if let Some(row) = providers.remove(provider) {
            choice["modelProvider"] = row.clone();
        }
        Some(choice)
    }).collect()
}

/// A page: its id, its title and its groups.
pub fn page(id: &str, title: &str, groups: Vec<Value>) -> Value {
    json!({ "id": id, "title": title, "groups": groups })
}

/// A group with its heading.
fn titled(id: &str, title: impl Into<Value>, rows: Vec<Value>) -> Value {
    json!({ "id": id, "title": title.into(), "rows": rows })
}

/// A group with no heading of its own (drawn under the one before it).
fn untitled(id: &str, rows: Vec<Value>) -> Value {
    json!({ "id": id, "rows": rows })
}

/// Each row of a page's groups, to give it its revision.
pub fn rows_mut(page: &mut Value) -> impl Iterator<Item = &mut Value> {
    page["groups"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .flat_map(|group| group["rows"].as_array_mut().into_iter().flatten())
}

/// This computer's title as a sentence says it ("This PC" is "this PC"); another's name as it is.
pub fn in_words(title: &str) -> String {
    match title.strip_prefix("This ") {
        Some("Computer") => "this computer".into(),
        Some(kind) => format!("this {kind}"),
        None => title.to_owned(),
    }
}

/// The unit a size is said in, as a page gives it with a row's value (`unit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSizeUnit {
    pub name: &'static str,
    pub factor: u64,
    pub decimals: u8,
    pub rounding: &'static str,
}

impl FileSizeUnit {
    /// As a row's `unit` says it.
    pub fn described(&self) -> Value {
        json!({ "name": self.name, "factor": self.factor, "decimals": self.decimals, "rounding": self.rounding })
    }
}

const UNIT_NAMES: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];

/// The unit `bytes` is said in: the largest it's at least one of, after rounding to a tenth.
pub fn file_size_unit(bytes: u64) -> FileSizeUnit {
    let mut scale: usize = if bytes > 0 { (((bytes as f64).log10() / 3.0).floor() as isize).clamp(0, 4) as usize } else { 0 };
    let factor = 1000u64.pow(scale as u32);
    if scale < 4 && (((bytes as f64) / (factor as f64) * 10.0).round() / 10.0) >= 1000.0 {
        scale += 1;
    }
    FileSizeUnit { name: UNIT_NAMES[scale], factor: 1000u64.pow(scale as u32), decimals: 1, rounding: "nearest" }
}

/// `bytes` in words, to a tenth: "1.5 MB", "1,200 TB".
pub fn file_size(bytes: u64) -> String {
    let unit = file_size_unit(bytes);
    let tenths = ((bytes as f64) / (unit.factor as f64) * 10.0).round() as u64;
    let (whole, frac) = (tenths / 10, tenths % 10);
    let digits = whole.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if frac == 0 { format!("{grouped} {}", unit.name) } else { format!("{grouped}.{frac} {}", unit.name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_that_rounds_up_to_a_thousand_uses_next_unit() {
        assert_eq!(file_size(999_949), "999.9 KB");
        assert_eq!(file_size(999_999), "1 MB");
        assert_eq!(file_size(999_999_999), "1 GB");
        assert_eq!(file_size(999), "999 bytes");
        assert_eq!(file_size(1_500_000), "1.5 MB");
        let unit = file_size_unit(999_999);
        assert_eq!((unit.name, unit.factor), ("MB", 1_000_000));
    }

    #[test]
    fn a_computer_is_said_in_a_sentence_as_its_title_says_it() {
        assert_eq!(in_words("This Mac"), "this Mac");
        assert_eq!(in_words("This Computer"), "this computer");
        assert_eq!(in_words("devbox"), "devbox");
    }

    #[test]
    fn model_choices_keep_every_providers_description_once_including_agents() {
        let offered = json!({
            "providers": [
                {"id":"openai","name":"OpenAI","group":{"id":"opencode","name":"OpenCode","heading":"OpenAI · through OpenCode"}},
                {"id":"claude-code","name":"Claude Code · Max","account":{"agent":"claude","id":"default","agentName":"Claude Code","name":"Claude Code · Max","shortName":"Max"}}
            ],
            "models": [
                {"providerID":"openai","id":"gpt-6","name":"GPT-6","side":"engine"},
                {"providerID":"claude-code","id":"opus","name":"Opus","side":"agents"},
                {"providerID":"claude-code","id":"sonnet","name":"Sonnet","side":"agents"}
            ]
        });
        let choices = model_choices(&offered);
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[0]["modelProvider"], offered["providers"][0]);
        assert_eq!(choices[1]["modelProvider"], offered["providers"][1]);
        assert!(choices[2].get("modelProvider").is_none(), "the provider's description is kept once");
    }
}
