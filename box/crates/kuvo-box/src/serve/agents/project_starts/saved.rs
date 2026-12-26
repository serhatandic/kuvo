//! Permissions lists the last decision made for each folder, and the folders where a conversation in
//! Full Access started things nobody was asked about (`unasked`), to turn off. Opening the page never scans a
//! project or starts its programs. Review opens the live question at the original location.
use super::*;
use kuvo_protocol::routes::get_kuvo_project_starts_saved_events as saved;
use std::collections::BTreeMap;

type Choices = BTreeMap<String, Value>;

fn choices(home: &Path) -> std::io::Result<Choices> {
    let mut latest: BTreeMap<String, (i64, Value)> = BTreeMap::new();
    for row in settings_store::read(home, PROJECT_STARTS)?.into_values() {
        let Some(project) = row["folder"].as_str() else { continue };
        let folder = row["source"].as_str().unwrap_or(project);
        let at = row["at"].as_i64().unwrap_or_default();
        let (last, value) = latest.entry(folder.to_owned()).or_insert((i64::MIN, Value::Null));
        if *last > at {
            continue;
        }
        if *last < at || value.is_null() {
            *last = at;
            *value = json!({"folder":folder, "project":project, "allowed":row["answer"]=="yes",
                "name":row["name"], "digests":[row["digest"].clone()]});
            if row["answer"].is_null() {
                value["unasked"] = true.into();
            }
        } else {
            value.as_object_mut().unwrap().remove("name");
            value["digests"].as_array_mut().unwrap().push(row["digest"].clone());
            if row["answer"] != "yes" {
                value["allowed"] = false.into();
            }
        }
    }
    Ok(latest.into_iter().map(|(folder, (_, row))| (folder, row)).collect())
}

fn delta(old: Option<&Choices>, now: &Choices) -> Option<Value> {
    if old == Some(now) {
        return None;
    }
    let changed: Vec<_> = now.iter().filter(|(id, row)| old.and_then(|rows| rows.get(*id)) != Some(*row)).map(|(_, row)| row).collect();
    let gone: Vec<_> = old.into_iter().flat_map(|rows| rows.keys()).filter(|id| !now.contains_key(*id)).collect();
    Some(json!({"changed":changed, "gone":gone}))
}

pub(super) fn register(home: &Path, routes: &mut Registry) {
    let home = home.to_owned();
    routes.register::<saved::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let home = home.clone();
        async move {
            let mut updates = settings_store::changes(&home, &[PROJECT_STARTS]);
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut told = None;
                let mut unread = false;
                loop {
                    let root = home.clone();
                    let read = tokio::task::spawn_blocking(move || choices(&root)).await.map_err(std::io::Error::other).flatten();
                    let line = match read {
                        Ok(now) => {
                            let line = delta(told.as_ref(), &now).or_else(|| unread.then(|| json!({"changed":[],"gone":[]})));
                            told = Some(now);
                            unread = false;
                            line
                        }
                        Err(_) => (!std::mem::replace(&mut unread, true)).then(|| json!({"changed":[], "gone":[], "unread":"Couldn’t read your project choices."})),
                    };
                    if let Some(line) = line {
                        yield JsonLine::new(serde_json::from_value(line).map_err(std::io::Error::other)?)?;
                    }
                    tokio::select! {
                        _ = call.cancel.cancelled() => break,
                        _ = updates.changed() => {}
                    }
                }
            }))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_uses_the_folder_that_was_open_and_only_the_last_answer_there() {
        let room = tempfile::tempdir().unwrap();
        let home = room.path().join("home");
        let root = room.path().join("shop");
        let folder = root.join("web");
        std::fs::create_dir_all(home.join("box")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        let setup = folder.join("opencode.json");
        let write = |program: &str| {
            std::fs::write(&setup, json!({"mcp":{"preview":{"command":[program]}}}).to_string()).unwrap();
            starts::read(&home, &folder, None).entries[0].digest.clone()
        };
        let first = write("old-preview");
        assert!(choices(&home).unwrap().is_empty());
        starts::answer(&home, &folder, None, &[(first, Answer::Yes)], 1).unwrap();
        let next = write("new-preview");
        starts::answer(&home, &folder, None, &[(next.clone(), Answer::No)], 2).unwrap();
        std::fs::remove_file(setup).unwrap();
        let rows = choices(&home).unwrap();
        assert_eq!(rows.len(), 1);
        let saved = &rows[folder.to_str().unwrap()];
        assert_eq!(saved["project"], json!(root.canonicalize().unwrap()));
        assert_eq!(saved["allowed"], false);
        assert_eq!(saved["digests"], json!([next]));
        assert!(!saved.to_string().contains("new-preview"));
    }

    #[test]
    fn what_started_unasked_is_listed_until_there_is_an_answer() {
        let room = tempfile::tempdir().unwrap();
        let (home, folder) = (room.path().join("home"), room.path().join("shop"));
        std::fs::create_dir_all(home.join("box")).unwrap();
        let row = |digest: &str, answer: Value, at: i64| json!({"folder":folder,"digest":digest,"agents":["claude"],"kind":"server","name":"notes","answer":answer,"at":at,"met":at});
        let keep = |digest: &str, answer: Value, at: i64| settings_store::change(&home, PROJECT_STARTS, |rows| {
            rows.insert(digest.into(), row(digest, answer, at));
            Ok(())
        }).unwrap();
        keep("one", Value::Null, 1);
        let listed = || choices(&home).unwrap().remove(folder.to_str().unwrap()).unwrap();
        assert_eq!((&listed()["unasked"], &listed()["allowed"], &listed()["digests"]), (&json!(true), &json!(false), &json!(["one"])));
        keep("one", json!("no"), 2);
        assert!(listed()["unasked"].is_null());
    }

    #[test]
    fn one_choice_among_two_thousand_is_one_row_and_no_change_is_silent() {
        let mut all: Choices = (0..2_000)
            .map(|i| {
                let folder = format!("/work/project-{i:04}");
                (folder.clone(), json!({"folder":folder,"project":folder,"name":"preview","allowed":false,"digests":[format!("{i:064x}")]}))
            })
            .collect();
        let before = all.clone();
        assert_eq!(delta(Some(&before), &all), None);
        all.get_mut("/work/project-1000").unwrap()["allowed"] = true.into();
        let one = delta(Some(&before), &all).unwrap();
        assert_eq!(one["changed"].as_array().unwrap().len(), 1);
        let bytes = one.to_string().len() + 1;
        println!(
            "Permissions with 2,000 choices: first {} bytes, one change {bytes} bytes, same 0",
            delta(None, &all).unwrap().to_string().len() + 1
        );
        assert!(bytes < 250);
        all.remove("/work/project-1000");
        assert_eq!(delta(Some(&before), &all).unwrap(), json!({"changed":[], "gone":["/work/project-1000"]}));
    }
}
