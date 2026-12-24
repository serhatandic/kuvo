//! How often this computer asked the person whether an agent may do something (`box/asks-counted.json`):
//! by day, by the project its session works in, and by what it asked for as a rule would name it
//! (`npm test *`), never the whole command. The last eight days. The person's own computers tell each
//! other what they asked most, for Settings › Permissions; no backup or service is told.

use std::{collections::BTreeMap, io, path::Path};

use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::format::ObjectFormat;

pub const FILE: &str = "box/asks-counted.json";
const FORMAT: ObjectFormat = ObjectFormat::additive("Counts of what was asked");
/// (One more than a week: another computer's today can be yesterday here.)
const DAYS: i64 = 8;
const WEEK: i64 = 7;
/// How many kinds a computer tells the others.
const TOLD: usize = 40;
/// How long what was just stopped can be undone where it was pressed (ms).
const UNDO: i64 = 3_600_000;

/// What was asked for in a project's folder, by its action and what a rule would name.
type Folders = BTreeMap<String, BTreeMap<String, BTreeMap<String, u64>>>;

/// One kind of thing that was asked for in one project (none: in no project), by day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub action: String,
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub days: BTreeMap<String, u64>,
}

impl Asked {
    /// How often in the week up to `today`.
    pub fn times(&self, today: Date) -> u64 {
        self.days.iter().filter(|(day, _)| within(day, today, WEEK)).map(|(_, times)| times).sum()
    }
}

/// Counts one ask for each of `asked` (its action, and what a rule would name), by a session that
/// works in `folder`. `person`: the person's folder.
pub fn count(home: &Path, folder: &str, asked: &[(String, String)], person: Option<&Path>, today: Date) -> io::Result<()> {
    if asked.is_empty() {
        return Ok(());
    }
    let project = project(home, folder);
    change(home, |kept| {
        let mut days = days(kept, today);
        let counted = days.entry(today.to_string()).or_default().entry(project).or_default();
        for (action, resource) in asked {
            *counted.entry(action.clone()).or_default().entry(from_home(resource, person)).or_default() += 1;
        }
        kept.insert("days".into(), serde_json::to_value(days).map_err(io::Error::other)?);
        Ok(())
    })
}

/// What was asked most often in the last days, in each project.
pub fn counted(home: &Path, today: Date) -> io::Result<Vec<Asked>> {
    let mut all: BTreeMap<(String, String, Option<String>), BTreeMap<String, u64>> = BTreeMap::new();
    for (day, folders) in days(&read(home)?, today) {
        for (folder, actions) in folders {
            let project = named(home, &folder);
            for (action, resources) in actions {
                for (resource, times) in resources {
                    *all.entry((action.clone(), resource, project.clone())).or_default().entry(day.clone()).or_default() += times;
                }
            }
        }
    }
    let mut asked: Vec<_> = all.into_iter().map(|((action, resource, project), days)| Asked { action, resource, project, days }).collect();
    asked.sort_by_key(|asked| std::cmp::Reverse(asked.days.values().sum::<u64>()));
    asked.truncate(TOLD);
    Ok(asked)
}

/// Notes that the person stopped (`at`, Unix ms) being asked for this, or undid it (none).
pub fn note_stopped(home: &Path, action: &str, resource: &str, at: Option<i64>) -> io::Result<()> {
    change(home, |kept| {
        let mut stopped = kept.get("stopped").and_then(Value::as_object).cloned().unwrap_or_default();
        stopped.retain(|_, then| at.is_none_or(|at| then.as_i64().is_some_and(|then| recent(then, at))));
        let name = format!("{action} {resource}");
        match at {
            Some(at) => drop(stopped.insert(name, json!(at))),
            None => stopped.retain(|each, _| *each != name),
        }
        kept.insert("stopped".into(), Value::Object(stopped));
        Ok(())
    })
}

/// What the person stopped being asked for a moment ago, here (its action and resource), and until
/// when that can be undone where it was pressed (Unix ms).
pub fn just_stopped(home: &Path, now: i64) -> io::Result<Vec<(String, String, i64)>> {
    let kept = read(home)?;
    let stopped = kept.get("stopped").and_then(Value::as_object).into_iter().flatten();
    Ok(stopped.filter_map(|(name, then)| {
        let (then, (action, resource)) = (then.as_i64().filter(|then| recent(*then, now))?, name.split_once(' ')?);
        Some((action.to_owned(), resource.to_owned(), then + UNDO))
    }).collect())
}

fn recent(then: i64, now: i64) -> bool {
    (0..UNDO).contains(&(now - then))
}

fn change(home: &Path, change: impl FnOnce(&mut crate::format::Fields) -> io::Result<()>) -> io::Result<()> {
    crate::files::create_private_dirs(&home.join("box"))?;
    let _lock = crate::locks::file_lock(&home.join("box/.asks-counted.lock"))?;
    let mut kept = read(home)?;
    change(&mut kept)?;
    crate::files::write_secret(&home.join(FILE), FORMAT.encode(kept).to_string().as_bytes())
}

fn read(home: &Path) -> io::Result<crate::format::Fields> {
    match FORMAT.read(&home.join(FILE)) {
        Ok(record) => Ok(record.map(|record| record.fields).unwrap_or_default()),
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

/// The days still counted, up to `today`.
fn days(kept: &crate::format::Fields, today: Date) -> BTreeMap<String, Folders> {
    kept.get("days").and_then(Value::as_object).into_iter().flatten().filter(|(day, _)| within(day, today, DAYS))
        .filter_map(|(day, folders)| Some((day.clone(), serde_json::from_value(folders.clone()).ok()?))).collect()
}

/// Whether `day` is one of the last `days`. (One ahead is a clock's that was wrong, or another
/// computer's where it's tomorrow already.)
fn within(day: &str, today: Date, days: i64) -> bool {
    day.parse().is_ok_and(|day: Date| today.saturating_sub((days - 1).days()) <= day && day <= today.saturating_add(1.day()))
}

/// The folder of the project that `folder` is in: a worktree is its project's.
fn project(home: &Path, folder: &str) -> String {
    let kept: Value = std::fs::read(home.join("box/worktrees.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let tree = kept["worktrees"].as_array().into_iter().flatten().find(|tree| {
        ["folder", "root"].iter().filter_map(|key| tree[*key].as_str()).any(|root| Path::new(folder).starts_with(root))
    });
    tree.and_then(|tree| tree["project"].as_str()).unwrap_or(folder).to_owned()
}

/// A project's name. A chat's folder and a bot's, which are Kuvo's own, are no project.
fn named(home: &Path, folder: &str) -> Option<String> {
    let folder = Path::new(folder);
    if folder.starts_with(home) {
        return None;
    }
    folder.file_name().map(|name| name.to_string_lossy().into_owned())
}

/// `resource` from the person's folder on (`~/Documents`), as a rule holds on every computer.
fn from_home(resource: &str, person: Option<&Path>) -> String {
    let within = person.and_then(|person| Path::new(resource).strip_prefix(person).ok()).filter(|within| !within.as_os_str().is_empty());
    within.map_or_else(|| resource.to_owned(), |within| format!("~/{}", within.to_string_lossy().replace('\\', "/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(command: &str) -> (String, String) {
        ("shell".to_owned(), command.to_owned())
    }

    fn day(day: i8) -> Date {
        jiff::civil::date(2026, 12, day)
    }

    /// What's counted, with how often in the week up to `today`.
    fn said(home: &Path, today: Date) -> Vec<(String, Option<String>, u64)> {
        let mut said: Vec<_> = counted(home, today).unwrap().into_iter().map(|asked| (asked.resource.clone(), asked.project.clone(), asked.times(today))).collect();
        said.sort_by_key(|(.., times)| std::cmp::Reverse(*times));
        said
    }

    fn of(resource: &str, project: &str, times: u64) -> (String, Option<String>, u64) {
        (resource.to_owned(), Some(project.to_owned()), times)
    }

    #[test]
    fn a_week_is_counted_by_project_and_older_days_go() {
        let home = tempfile::tempdir().unwrap();
        for (folder, asked, at) in [
            ("/work/web-shop", vec![shell("npm test *")], day(16)),
            ("/work/web-shop", vec![shell("npm test *"), shell("git push *")], day(18)),
            ("/work/newsletter", vec![shell("npm test *")], day(20)),
            ("/work/web-shop", vec![shell("npm test *")], day(24)),
            ("/work/web-shop", vec![], day(24)),
        ] {
            count(home.path(), folder, &asked, None, at).unwrap();
        }
        assert_eq!(said(home.path(), day(24)), [of("npm test *", "web-shop", 2), of("git push *", "web-shop", 1), of("npm test *", "newsletter", 1)]);
        assert_eq!(said(home.path(), day(28)), [of("npm test *", "web-shop", 1)]);
        assert!(!std::fs::read_to_string(home.path().join(FILE)).unwrap().contains("2026-12-16"), "gone from the file too");
        // (Told a day ago by a computer that's away since: this week is still this one.)
        let told = Asked { action: "shell".into(), resource: "ls *".into(), project: None, days: BTreeMap::from([("2026-12-18".into(), 3), ("2026-12-22".into(), 4)]) };
        assert_eq!((told.times(day(24)), told.times(day(25)), told.times(day(30))), (7, 4, 0));
    }

    #[test]
    fn a_worktree_counts_for_its_project_and_kuvos_own_folders_for_none() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("box")).unwrap();
        let tree = home.path().join("worktrees/clear-moon");
        std::fs::write(home.path().join("box/worktrees.json"), json!({ "worktrees": [{ "root": tree, "project": "/work/web-shop", "branch": "b" }] }).to_string()).unwrap();
        for folder in [tree.join("site"), "/work/web-shop".into(), home.path().join("bots/bot_one/workspace")] {
            count(home.path(), &folder.to_string_lossy(), &[shell("npm test *")], None, day(24)).unwrap();
        }
        assert_eq!(said(home.path(), day(24)), [of("npm test *", "web-shop", 2), ("npm test *".into(), None, 1)]);
    }

    #[test]
    fn a_folder_of_the_persons_is_named_as_on_every_computer() {
        let home = tempfile::tempdir().unwrap();
        let asked = ["/Users/sam/Documents", "/Users/sam", "/srv/data"].map(|folder| ("external_directory".to_owned(), folder.to_owned()));
        count(home.path(), "/work", &asked, Some(Path::new("/Users/sam")), day(24)).unwrap();
        let mut named: Vec<_> = said(home.path(), day(24)).into_iter().map(|(resource, ..)| resource).collect();
        named.sort();
        assert_eq!(named, ["/Users/sam", "/srv/data", "~/Documents"]);
    }

    #[test]
    fn what_was_stopped_can_be_undone_for_an_hour() {
        let home = tempfile::tempdir().unwrap();
        count(home.path(), "/work", &[shell("npm test *")], None, day(24)).unwrap();
        let stopped = |now| just_stopped(home.path(), now).unwrap() == [("shell".to_owned(), "npm test *".to_owned(), 10 + UNDO)];
        assert!(!stopped(5));
        note_stopped(home.path(), "shell", "npm test *", Some(10)).unwrap();
        assert!(stopped(11) && !stopped(10 + UNDO));
        assert_eq!(said(home.path(), day(24)).len(), 1, "the counts stay");
        note_stopped(home.path(), "shell", "npm test *", None).unwrap();
        assert!(!stopped(11));
    }

    #[test]
    fn a_newer_files_counts_are_left_as_they_are() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("box")).unwrap();
        std::fs::write(home.path().join(FILE), r#"{"formatVersion":99,"days":[]}"#).unwrap();
        assert!(count(home.path(), "/work", &[shell("ls *")], None, day(24)).is_err());
        assert_eq!(std::fs::read_to_string(home.path().join(FILE)).unwrap(), r#"{"formatVersion":99,"days":[]}"#);
    }
}
