//! Where new projects go. (Where worktrees go, and what's in them, is on Storage's page.)

use serde_json::{Value, json};

use super::{page as made, untitled};

pub const TITLE: &str = "New Projects";

/// `work`: `kuvo/work/settings`, with the folder new projects go in.
pub fn page(work: &Value) -> Value {
    made("worktrees", TITLE, vec![untitled("folders", vec![
        json!({"id":"projects-folder","title":"New projects folder","line":"Where projects your bots make go. A bot asks you first, and Kuvo never deletes them.","kind":"folder","value":work["projectsFolder"].as_str().unwrap_or_default(),"placeholder":"None","folder":{"choose":"Choose a Folder…","clear":"None","prompt":"Choose","message":"Choose where new projects go. Each one is a folder in it."},"can":true}),
    ])])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[super::marks::asks("projects-folder", None)];
