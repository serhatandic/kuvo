//! Worktrees' page: where new worktrees and projects go, and sessions' own worktrees to remove.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::{page as made, titled};

/// What the page is made from, as the box reads it.
pub struct Read<'a> {
    /// The box's settings (`kuvo/config`): the worktree folder chosen.
    pub config: &'a Value,
    /// `kuvo/work/settings`: the new projects folder.
    pub work: &'a Value,
    /// `kuvo/worktrees/where`: the default folder, and where each project's go.
    pub places: &'a Value,
    /// `kuvo/worktrees`: the worktrees, each with its sessions and what's in it.
    pub listed: &'a Value,
    /// What the box keeps of each worktree it made (`box/worktrees.json`).
    pub records: &'a Value,
    /// The default folder as it's shown (`~/…`).
    pub default_shown: String,
    /// A folder as typed, made a full path (`~` the home folder).
    pub expand: &'a dyn Fn(&str) -> String,
}

/// A worktree's row id, from its folder's path (a route segment, not a path).
pub fn tree_id(path: &str) -> String {
    format!("tree-{}", URL_SAFE_NO_PAD.encode(path))
}

/// The folder a worktree's row id names.
pub fn tree_path(id: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(id.strip_prefix("tree-")?).ok()?;
    String::from_utf8(bytes).ok()
}

/// Whether a worktree (as `kuvo/worktrees` lists it) is safe to remove: no session at work in it,
/// and git sees nothing in it that isn't committed, nor a commit on its branch not in its base.
pub fn safe(tree: &Value) -> Option<bool> {
    if tree["working"] == true || tree["uncommitted"] == true || tree["ahead"].as_u64().is_some_and(|n| n > 0) {
        return Some(false);
    }
    Some(!tree["working"].as_bool()? && !tree["uncommitted"].as_bool()? && tree["ahead"].as_u64()? == 0)
}

/// What removing a worktree sends (`kuvo/worktrees/remove`'s `path` and `was`): the box leaves it
/// where it's changed since. `records` is what the box keeps of the worktrees it made.
pub fn removal(tree: &Value, records: &Value) -> Value {
    let mut was = json!({"uncommitted": tree["uncommitted"]});
    if let Some(record) = records["worktrees"].as_array().into_iter().flatten().find(|r| r["root"] == tree["path"]) {
        was["record"] = record.clone();
    }
    if let Some(ahead) = tree.get("ahead") {
        was["ahead"] = ahead.clone();
    }
    json!({"path": tree["path"], "was": was})
}

pub fn page(read: &Read) -> Value {
    let Read { config, work, places, listed, records, default_shown, expand } = read;
    let chosen = config["worktree"].get("directory");
    let default = places["default"].as_str().unwrap_or_default();
    let folder = chosen.and_then(Value::as_str).unwrap_or_default();
    let mut rows = vec![
        json!({"id":"worktrees-folder","title":"Worktree folder","line":"Each session’s worktree is a folder in it. Leave it empty for the default.","kind":"folder","value":folder,"placeholder":default_shown,"folder":{"choose":"Choose a Folder…","clear":"Default Folder","prompt":"Choose","message":"Choose where new worktrees go. Each one is a folder in it."},"can":if config.get("worktree").is_none_or(Value::is_object)&&chosen.is_none_or(Value::is_string){json!(true)}else{json!({"why":"This folder is set in the settings file as something other than text. Change it there."})}}),
    ];
    let projects = places["projects"].as_array().cloned().unwrap_or_default();
    let common = !projects.is_empty() && projects.iter().all(|p| p["folder"] == projects[0]["folder"]);
    let expected = if folder.is_empty() { default.to_owned() } else { expand(folder) };
    let needs = |p: &Value| p["exists"] == false && p["canMake"] == false || p["inside"] == true && p["ignored"] != true;
    let projects = if common { vec![projects.iter().find(|p| needs(p)).unwrap_or(&projects[0]).clone()] } else { projects };
    let places = projects
        .iter()
        .filter(|p| needs(p) || p["folder"].as_str().is_some_and(|s| s != expected && !std::path::Path::new(s).starts_with(&expected)))
        .collect::<Vec<_>>();
    for each in places.iter().take(5) {
        let name = each["name"].as_str().unwrap_or_default();
        let mut row = json!({"id":format!("place-{}",each["project"].as_str().unwrap_or_default()),"title":if common{"New worktrees go in"}else{name},"kind":"status","value":each["folder"].as_str().unwrap_or("Known once the engine runs")});
        if each["exists"] == false && each["canMake"] == false {
            row["line"] = json!("Kuvo can’t create this folder. Choose another one.");
            row["tone"] = json!("warning");
        } else if each["inside"] == true && each["ignored"] != true {
            let whose = if common { format!("{name}’s") } else { "this project’s".into() };
            row["line"] = json!(format!("It’s inside {whose} repository, so git would list each worktree as new files there. Choose a folder outside it."));
            row["tone"] = json!("warning");
        }
        rows.push(row);
    }
    if places.len() > 5 {
        let count = places.len() - 5;
        rows.push(json!({"id":"more-worktree-projects","title":format!("And {count} more {}",if count==1{"project"}else{"projects"}),"kind":"status"}));
    }
    rows.push(json!({"id":"projects-folder","title":"New projects folder","line":"Where projects your bots make go. A bot asks you first, and Kuvo never deletes them.","kind":"folder","value":work["projectsFolder"].as_str().unwrap_or_default(),"placeholder":"None","folder":{"choose":"Choose a Folder…","clear":"None","prompt":"Choose","message":"Choose where new projects go. Each one is a folder in it."},"can":true}));
    // The owner checks the native conversation inventory again before removing a checkout.
    // Its list being available no longer depends on a running OpenCode server.
    let inventory_known = listed["worktrees"].is_array();
    let record = |path: &Value| records["worktrees"].as_array().into_iter().flatten().find(|r| &r["root"] == path).cloned();
    // Unused: nothing in it that isn't committed, and its sessions archived (or none left): these first.
    let unused = |tree: &Value| tree["working"] != true && tree["uncommitted"] == false && tree["sessions"].as_u64() == tree["archived"].as_u64().or(Some(0));
    let mut trees: Vec<&Value> = listed["worktrees"].as_array().into_iter().flatten().collect();
    trees.sort_by_key(|tree| !unused(tree));
    let gone: Vec<Value> = trees.iter().filter(|tree| unused(tree)).map(|tree| removal(tree, records)).collect();
    let n = gone.len();
    let them = if n == 1 { "1 unused worktree".to_owned() } else { format!("{n} unused worktrees") };
    let mut unused_row = json!({"id":"unused-worktrees","title":if n == 0 { "No unused worktrees".to_owned() } else { them.clone() },
        "line":"Unused: Git sees nothing in it that isn’t committed, and its sessions are archived.","kind":"actions","value":gone,
        "actions":[{"id":"remove-unused","title":"Remove…","style":"destructive","can":true,
            "confirm":{"title":format!("Remove {them}?"),"body":"Their folders are deleted. Git sees nothing in them that isn’t committed. Their branches and archived sessions stay.","button":"Remove"}}]});
    let checking = listed["checking"] == true;
    if checking {
        unused_row = json!({"id":"unused-worktrees","title":"Checking for unused worktrees…","kind":"status"});
    } else if trees.iter().any(|tree| !tree["uncommitted"].is_boolean()) {
        let line = "Git couldn’t check all the worktrees. Only those it checked can be counted as unused.";
        if n == 0 {
            unused_row = json!({"id":"unused-worktrees","title":"Unused worktrees","line":line,"kind":"status","tone":"warning"});
        } else {
            unused_row["line"] = json!(line);
        }
    } else if n == 0 {
        unused_row["actions"][0]["can"] = json!({"why":"None now."});
    } else if !inventory_known {
        unused_row["actions"][0]["can"] = json!({"why":"The coding agents aren't ready, so worktrees stay. Try again once they're ready."});
    }
    let items = trees
        .into_iter()
        .map(|tree| {
            let branch = tree["branch"].as_str().unwrap_or_default();
            let path = tree["path"].as_str().unwrap_or_default();
            let name = tree["projectName"].as_str().unwrap_or_default();
            let sessions = tree["sessions"].as_u64().unwrap_or_default();
            let line = format!("{name} · {sessions} {}",if sessions==1{"session"}else{"sessions"});
            if checking {
                return json!({"id":tree_id(path),"title":branch,"line":line,"kind":"status"});
            }
            let mut value = json!({});
            // (Matched by its path as text: one without a path matches no record.)
            if let Some(record) = record(&json!(path)) {
                value["record"] = record;
            }
            for key in ["uncommitted", "ahead"] {
                if let Some(v) = tree.get(key) {
                    value[key] = v.clone();
                }
            }
            let can = if tree["working"] == true {
                json!({"why":format!("An agent is still working in the worktree of {branch}, so it stays. Stop it first, then remove the worktree.")})
            } else if inventory_known {
                json!(true)
            } else {
                json!({"why":format!("The coding agents aren't ready, so the worktree of {branch} stays. Try again once they're ready.")})
            };
            let mut words = match tree["uncommitted"].as_bool() {
                Some(true) => "Its folder is deleted, with changes in it that aren’t committed.",
                Some(false) => "Its folder is deleted. Git sees nothing in it that isn’t committed.",
                None => "Its folder and anything in it that isn’t committed are deleted.",
            }
            .to_owned();
            if let Some(ahead) = tree["ahead"].as_u64().filter(|n| *n > 0) {
                words.push_str(&format!(" {branch} keeps its {ahead} {} not merged yet.", if ahead == 1 { "commit" } else { "commits" }));
            }
            words.push_str(" Its sessions stay, without a folder to run in.");
            json!({"id":tree_id(path),"title":branch,"line":line,"kind":"actions","value":value,"actions":[{"id":"remove","title":"Remove…","style":"destructive","can":can,"confirm":{"title":format!("Remove the worktree for {branch}?"),"body":words,"button":"Remove"}}]})
        })
        .collect::<Vec<_>>();
    let mut card = titled(
        "session-worktrees",
        "Sessions’ Worktrees",
        vec![unused_row, json!({"id":"worktrees","title":"Sessions’ Worktrees","kind":"list","empty":"None yet. Choose Worktree in a new session’s composer to give it one.","items":items})],
    );
    card["note"] = json!("Removing one deletes its folder and anything in it that isn’t committed. Its branch stays if it isn’t merged yet.");
    made("worktrees", "Worktrees", vec![titled("folders", "Folders", rows), card])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks("worktrees-folder", None),
    super::marks::asks("projects-folder", None),
    super::marks::asks("unused-worktrees", Some("remove-unused")),
    super::marks::asks("*", Some("remove")),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktrees_row_id_names_its_folder_and_back() {
        let id = tree_id("/Users/sam/.kuvo-code/data/opencode/worktree/kuvo/fix");
        assert!(!id[5..].contains('/'));
        assert_eq!(tree_path(&id).as_deref(), Some("/Users/sam/.kuvo-code/data/opencode/worktree/kuvo/fix"));
        assert_eq!(tree_path("tree-*"), None);
    }
}
