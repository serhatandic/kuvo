//! COMPAT(2027-03-11): what an earlier version changed in its file since it was taken in, over the list
//! that's here. It went back to that version, or the person put it there by hand: once its file is
//! gone it begins one with nothing. Goes with `take_in`.
use serde_json::{Map, Value, json};
use std::{collections::{HashMap, HashSet}, fs, io, path::Path};

/// A row of an array goes by the folder it's of, and by what was kept of that one.
fn name(row: &Value) -> String {
    match &row["root"] {
        root @ Value::String(_) => json!([root, row["id"]]).to_string(),
        _ => row.to_string(),
    }
}

/// The file's list. None for a damaged one: what's a list here isn't one there.
pub(super) fn sound(file: Value, kept: &Map<String, Value>) -> Option<Map<String, Value>> {
    let Value::Object(file) = file else { return None };
    let same = |part: &str, now: &Value| match kept.get(part) {
        Some(Value::Object(_)) => now.is_object(),
        Some(Value::Array(_)) => now.is_array(),
        _ => true,
    };
    file.iter().all(|(part, now)| same(part, now)).then_some(file)
}

/// What `file` has that `base` hadn't, or not so.
pub(super) fn news(base: &Map<String, Value>, file: &Map<String, Value>) -> Map<String, Value> {
    file.iter().filter_map(|(part, now)| {
        let new = match (base.get(part), now) {
            (Some(Value::Object(was)), Value::Object(now)) => Value::Object(now.iter().filter(|(key, row)| was.get(*key) != Some(row)).map(|(key, row)| (key.clone(), row.clone())).collect()),
            (Some(Value::Array(was)), Value::Array(now)) => {
                let was: HashSet<_> = was.iter().map(Value::to_string).collect();
                now.iter().filter(|row| !was.contains(&row.to_string())).cloned().collect()
            }
            (Some(was), now) if was == now => return None,
            _ => now.clone(),
        };
        Some((part.clone(), new))
    }).collect()
}

/// Takes out what `base` had and `file` hasn't any more, where it didn't change here.
pub(super) fn gone(kept: &mut Map<String, Value>, base: &Map<String, Value>, file: &Map<String, Value>) {
    for (part, was) in base {
        match (kept.get_mut(part), was) {
            (Some(Value::Object(rows)), Value::Object(was)) => {
                rows.retain(|key, row| was.get(key) != Some(row) || file.get(part).is_some_and(|now| now.get(key).is_some()));
            }
            (Some(Value::Array(rows)), Value::Array(was)) => {
                let now: HashSet<_> = file.get(part).and_then(Value::as_array).into_iter().flatten().map(name).collect();
                let was: HashMap<_, _> = was.iter().map(|row| (name(row), row)).collect();
                rows.retain(|row| { let name = name(row); now.contains(&name) || was.get(&name) != Some(&&*row) });
            }
            (Some(row), was) if row == was && !file.contains_key(part) => drop(kept.shift_remove(part)),
            _ => {}
        }
    }
}

/// Each row of `news` is added or takes its row's place. No other goes.
pub(super) fn added(_run: &Path, kept: &mut Map<String, Value>, news: &Map<String, Value>) {
    for (part, value) in news {
        match (kept.get_mut(part), value) {
            (Some(Value::Object(rows)), Value::Object(new)) => rows.extend(new.clone()),
            (Some(Value::Array(rows)), Value::Array(new)) => {
                let names: HashSet<_> = new.iter().map(name).collect();
                rows.retain(|row| !names.contains(&name(row)));
                rows.extend(new.iter().cloned());
            }
            _ => drop(kept.insert(part.clone(), value.clone())),
        }
    }
}

/// A worktree that version put away, let go of or brought back is as it says. One put away here
/// isn't there again for being in its list. What's kept of the others put away is still there, and
/// only their row says so.
pub(super) fn worktrees_added(run: &Path, kept: &mut Map<String, Value>, news: &Map<String, Value>) {
    let has = |list: &Map<String, Value>, part: &str, field: &str, value: &Value| {
        !value.is_null() && list.get(part).and_then(Value::as_array).is_some_and(|rows| rows.iter().any(|row| row[field] == *value))
    };
    if let Some(Value::Array(trees)) = kept.get_mut("worktrees") {
        let let_go = |folder: &Value| news.get("removed").zip(folder.as_str()).is_some_and(|(removed, folder)| removed.get(folder).is_some());
        trees.retain(|tree| !has(news, "restorable", "root", &tree["root"]) && !let_go(tree.get("folder").unwrap_or(&tree["root"])));
    }
    if let Some(Value::Array(away)) = kept.get_mut("restorable") {
        away.retain(|row| !has(news, "returned", "id", &row["id"]) && !lost(run, row));
    }
    let mut news = news.clone();
    if let Some(Value::Array(trees)) = news.get_mut("worktrees") {
        // (Made again at its place, it's both.)
        let there = |root: &Value| root.as_str().and_then(|root| fs::read_dir(root).ok()).is_some_and(|mut files| files.next().is_some());
        trees.retain(|tree| !has(kept, "restorable", "root", &tree["root"]) || there(&tree["root"]));
    }
    added(run, kept, &news);
}

/// It's certain that nothing is left of what was kept of it: neither its folder in `box/put-away`
/// nor the Git ref that ends with its number.
fn lost(run: &Path, row: &Value) -> bool {
    if row["privateObjects"] == true { return false; }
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

    /// The update went back before the earlier file was let go of. One was put away here meanwhile, with
    /// work in it that's nowhere else.
    #[test]
    fn what_was_put_away_here_stays_so_with_the_earlier_versions_file_in_place() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let old = home.path().join("box/worktrees.json");
        std::fs::create_dir_all(home.path().join("box/put-away/a1")).unwrap();
        std::fs::create_dir_all(home.path().join("project/.git")).unwrap();
        let root = |name: &str| home.path().join("trees").join(name);
        let row = |name: &str, more: serde_json::Value| {
            let mut row = json!({"project": home.path().join("project"), "root": root(name), "branch": name});
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            row
        };
        let tree = |name: &str| row(name, json!({}));
        let theirs = |trees: &[serde_json::Value], away: &[serde_json::Value]| {
            std::fs::write(&old, json!({"version": 1, "worktrees": trees, "removed": {}, "restorable": away}).to_string()).unwrap();
        };
        let named = || ["worktrees", "restorable"].map(|part| -> Vec<String> {
            let kept = WORKTREES.read(&run).unwrap().unwrap();
            kept[part].as_array().unwrap().iter().map(|row| row["branch"].as_str().unwrap().to_owned()).collect()
        });
        theirs(&[tree("one"), tree("two"), tree("three")], &[]);
        assert_eq!(named(), [vec!["one", "two", "three"], vec![]]);
        WORKTREES.change(&run, |kept| {
            let kept = kept.as_mut().unwrap();
            kept["worktrees"].as_array_mut().unwrap().remove(0);
            kept["worktrees"].as_array_mut().unwrap().push(tree("made here"));
            kept["restorable"] = json!([row("one", json!({"id": "a1", "head": "c"}))]);
            Ok::<_, Error>(())
        }).unwrap();

        // It made one, and let go of another.
        theirs(&[tree("one"), tree("two"), tree("new")], &[]);
        assert_eq!(named(), [vec!["two", "made here", "new"], vec!["one"]]);
        // It ran a second time, and noted something of the one that isn't there.
        theirs(&[row("one", json!({"used": true})), tree("two"), tree("new")], &[]);
        assert_eq!(named(), [vec!["two", "made here", "new"], vec!["one"]], "never listed as there and as put away");
        // It put one away, which came back here. Its list says nothing new of it the next time.
        let away = row("two", json!({"id": "b2", "head": "c"}));
        std::fs::create_dir_all(home.path().join("box/put-away/b2")).unwrap();
        theirs(&[tree("new")], &[away.clone()]);
        assert_eq!(named(), [vec!["made here", "new"], vec!["one", "two"]]);
        WORKTREES.change(&run, |kept| {
            let kept = kept.as_mut().unwrap();
            kept["restorable"].as_array_mut().unwrap().remove(1);
            kept["worktrees"].as_array_mut().unwrap().push(tree("two"));
            Ok::<_, Error>(())
        }).unwrap();
        theirs(&[tree("new"), tree("last")], &[away.clone()]);
        assert_eq!(named(), [vec!["made here", "new", "two", "last"], vec!["one"]]);
        // It made the first one again at its place: that's there, and what was put away can still come back.
        std::fs::create_dir_all(root("one").join("src")).unwrap();
        theirs(&[row("one", json!({"restored": true})), tree("new"), tree("last")], &[away]);
        let both = [vec!["made here", "new", "two", "last", "one"], vec!["one"]];
        assert_eq!(named(), both);
        // One that's damaged takes nothing away, and is an error until it can be read.
        let sound = std::fs::read(&old).unwrap();
        for damaged in ["{", "[]", r#"{"worktrees": 1}"#] {
            std::fs::write(&old, damaged).unwrap();
            assert!(WORKTREES.read(&run).is_err() && crate::replaced::remove(home.path()).is_err() && old.exists(), "{damaged}");
        }
        std::fs::write(&old, sound).unwrap();
        assert_eq!(named(), both);
        crate::replaced::remove(home.path()).unwrap();
        assert!(!old.exists());
        assert_eq!(named(), both);
    }
}
