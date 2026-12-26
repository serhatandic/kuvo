//! COMPAT(0.8.1): a list an earlier version began with nothing, as one put back by hand does once its
//! file is gone, over the one that's here. Goes with `take_in`.
use serde_json::{Map, Value};
use std::{fs, io, path::Path};

/// Each row of `file` is added or takes its row's place. No other goes.
pub(super) fn added(_run: &Path, kept: &mut Map<String, Value>, file: &Map<String, Value>) {
    for (part, value) in file {
        match (kept.get_mut(part), value) {
            (Some(Value::Object(rows)), Value::Object(new)) => rows.extend(new.clone()),
            (Some(Value::Array(rows)), Value::Array(new)) => {
                rows.retain(|row| !new.iter().any(|new| same(row, new)));
                rows.extend(new.iter().cloned());
            }
            _ => drop(kept.insert(part.clone(), value.clone())),
        }
    }
}

/// A row of an array goes by the folder it's of, and by what was kept of that one.
fn same(row: &Value, other: &Value) -> bool {
    row == other || row["root"].is_string() && ["root", "id"].iter().all(|field| row[field] == other[field])
}

/// A worktree that version put away, let go of or brought back is as it says. What's kept of the
/// others put away is still there, and only their row says so.
pub(super) fn worktrees_added(run: &Path, kept: &mut Map<String, Value>, file: &Map<String, Value>) {
    let has = |part: &str, field: &str, value: &Value| {
        !value.is_null() && file.get(part).and_then(Value::as_array).is_some_and(|rows| rows.iter().any(|row| row[field] == *value))
    };
    if let Some(Value::Array(trees)) = kept.get_mut("worktrees") {
        let let_go = |folder: &Value| file.get("removed").zip(folder.as_str()).is_some_and(|(removed, folder)| removed.get(folder).is_some());
        trees.retain(|tree| !has("restorable", "root", &tree["root"]) && !let_go(tree.get("folder").unwrap_or(&tree["root"])));
    }
    if let Some(Value::Array(away)) = kept.get_mut("restorable") {
        away.retain(|row| !has("returned", "id", &row["id"]) && !gone(run, row));
    }
    added(run, kept, file);
}

/// It's certain that nothing is left of what was kept of it: neither its folder in `box/put-away`
/// nor the Git ref that ends with its number.
fn gone(run: &Path, row: &Value) -> bool {
    let (Some(home), Some(id), Some(project)) = (run.parent(), row["id"].as_str(), row["project"].as_str()) else { return false };
    let missing = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    if !fs::symlink_metadata(home.join("box/put-away").join(id)).is_err_and(|error| missing(&error)) { return false; }
    let git = Path::new(project).join(".git");
    if !git.is_dir() || git.join("reftable").exists() { return false; }
    let end = format!("-{id}");
    let named = match fs::read_dir(git.join("refs/kuvo/worktrees")) {
        Ok(files) => files.flatten().any(|file| file.file_name().to_string_lossy().ends_with(&end)),
        Err(error) => !missing(&error),
    };
    let packed = match fs::read_to_string(git.join("packed-refs")) {
        Ok(refs) => refs.lines().any(|line| line.contains("refs/kuvo/worktrees/") && line.ends_with(&end)),
        Err(error) => !missing(&error),
    };
    !named && !packed
}

#[cfg(test)]
mod tests {
    use super::super::{Error, WORKTREES};
    use serde_json::json;

    /// The person puts an earlier version back by hand once its file is gone: it begins a list of its own.
    #[test]
    fn a_list_an_earlier_version_began_with_nothing_adds_to_whats_here() {
        for from_it in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let run = home.path().join("run");
            let old = home.path().join("box/worktrees.json");
            std::fs::create_dir_all(home.path().join("box/put-away/a1")).unwrap();
            let project = home.path().join("project");
            std::fs::create_dir_all(project.join(".git/refs/kuvo/worktrees")).unwrap();
            let tree = |name: &str| json!({"project": project, "root": format!("/w/{name}"), "branch": name});
            let away = |name: &str, id: &str| json!({"project": project, "root": format!("/w/{name}"), "branch": name, "head": "c", "id": id});
            let here = json!({"version": 1, "worktrees": [tree("one"), tree("two"), tree("three")], "removed": {"/w/zero": "/p"}, "restorable": [away("four", "a1")]});
            if from_it {
                std::fs::write(&old, here.to_string()).unwrap();
                assert_eq!(WORKTREES.read(&run).unwrap(), Some(here.clone()));
                crate::replaced::remove(home.path()).unwrap();
                assert!(!old.exists());
            } else {
                // (0.8.0 was the first on this computer.)
                std::fs::create_dir_all(&run).unwrap();
                WORKTREES.change(&run, |kept| { *kept = Some(here.clone()); Ok::<_, Error>(()) }).unwrap();
            }
            let named = |part: &str| -> Vec<String> {
                let kept = WORKTREES.read(&run).unwrap().unwrap();
                kept[part].as_array().unwrap().iter().map(|row| row["branch"].as_str().unwrap().to_owned()).collect()
            };
            // It made one, and put another away that it found in its place.
            let mut theirs = json!({"version": 1, "worktrees": [tree("new")], "removed": {"/w/three": "/p"}, "restorable": [away("two", "b2")]});
            std::fs::write(&old, theirs.to_string()).unwrap();
            assert_eq!(named("worktrees"), ["one", "new"]);
            assert_eq!(named("restorable"), ["four", "two"], "what's put away can still come back");
            assert_eq!(WORKTREES.read(&run).unwrap().unwrap()["removed"], json!({"/w/zero": "/p", "/w/three": "/p"}));
            // What was kept of one is there while its folder is, or its commit is named.
            WORKTREES.change(&run, |kept| { let rows = kept.as_mut().unwrap()["restorable"].as_array_mut().unwrap(); rows.extend([away("five", "c3"), away("six", "d4"), away("seven", "e5")]); Ok::<_, Error>(()) }).unwrap();
            std::fs::write(project.join(".git/refs/kuvo/worktrees/five-c3"), "c").unwrap();
            std::fs::write(project.join(".git/packed-refs"), "c refs/kuvo/worktrees/six-d4\n").unwrap();
            // It brought its own back, and ran once more before the update was confirmed. Then the file goes again.
            theirs["worktrees"][0]["used"] = json!(true);
            theirs["restorable"] = json!([]);
            theirs["returned"] = json!([away("two", "b2")]);
            std::fs::write(&old, theirs.to_string()).unwrap();
            for _ in 0..2 {
                assert_eq!(named("worktrees"), ["one", "new"]);
                assert_eq!(WORKTREES.read(&run).unwrap().unwrap()["worktrees"][1]["used"], true);
                assert_eq!(named("restorable"), ["four", "five", "six"]);
                crate::replaced::remove(home.path()).unwrap();
                assert!(!old.exists());
            }
        }
    }
}
