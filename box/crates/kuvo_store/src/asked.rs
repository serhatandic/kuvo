//! How often this computer asked the person whether an agent may do something (`box/asks-counted.json`):
//! by day, by the folder its session works in, and by what it asked for as a rule would name it
//! (`npm test *`), never the whole command. The last eight days, on this computer only: no other
//! computer, backup or service is told.

use std::{collections::BTreeMap, io, path::Path};

use jiff::{ToSpan, civil::Date};
use serde_json::Value;

use crate::format::ObjectFormat;

pub const FILE: &str = "box/asks-counted.json";
const FORMAT: ObjectFormat = ObjectFormat::additive("Counts of what was asked");
const DAYS: i64 = 8;

/// What was asked for in a session's folder, by its action and what a rule would name.
type Folders = BTreeMap<String, BTreeMap<String, BTreeMap<String, u64>>>;

/// One kind of thing that was asked for in one folder, and how often in those days.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub action: String,
    pub resource: String,
    pub folder: String,
    pub times: u64,
}

/// Counts one ask for each of `asked` (its action, and what a rule would name).
pub fn count(home: &Path, folder: &str, asked: &[(String, String)], today: Date) -> io::Result<()> {
    if asked.is_empty() {
        return Ok(());
    }
    crate::files::create_private_dirs(&home.join("box"))?;
    let _lock = crate::locks::file_lock(&home.join("box/.asks-counted.lock"))?;
    let mut kept = read(home)?;
    let mut days = days(&kept, today);
    let counted = days.entry(today.to_string()).or_default().entry(folder.to_owned()).or_default();
    for (action, resource) in asked {
        *counted.entry(action.clone()).or_default().entry(resource.clone()).or_default() += 1;
    }
    kept.insert("days".into(), serde_json::to_value(days).map_err(io::Error::other)?);
    crate::files::write_secret(&home.join(FILE), FORMAT.encode(kept).to_string().as_bytes())
}

/// What was asked in the days up to `today`, most often first.
pub fn counted(home: &Path, today: Date) -> io::Result<Vec<Asked>> {
    let mut all: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    for (folder, actions) in days(&read(home)?, today).into_values().flatten() {
        for (action, resources) in actions {
            for (resource, times) in resources {
                *all.entry((action.clone(), resource, folder.clone())).or_default() += times;
            }
        }
    }
    let mut asked: Vec<_> = all.into_iter().map(|((action, resource, folder), times)| Asked { action, resource, folder, times }).collect();
    asked.sort_by_key(|asked| std::cmp::Reverse(asked.times));
    Ok(asked)
}

fn read(home: &Path) -> io::Result<crate::format::Fields> {
    match FORMAT.read(&home.join(FILE)) {
        Ok(record) => Ok(record.map(|record| record.fields).unwrap_or_default()),
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

/// The days still counted, up to `today`. (One from a clock that was ahead isn't.)
fn days(kept: &crate::format::Fields, today: Date) -> BTreeMap<String, Folders> {
    let first = today.saturating_sub((DAYS - 1).days());
    let of = |day: &str, folders: &Value| {
        let date: Date = day.parse().ok()?;
        (first <= date && date <= today).then(|| Some((day.to_owned(), serde_json::from_value(folders.clone()).ok()?))).flatten()
    };
    kept.get("days").and_then(Value::as_object).into_iter().flatten().filter_map(|(day, folders)| of(day, folders)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(command: &str) -> (String, String) {
        ("shell".to_owned(), command.to_owned())
    }

    #[test]
    fn a_week_is_counted_by_folder_and_older_days_go() {
        let home = tempfile::tempdir().unwrap();
        let day = |day| jiff::civil::date(2026, 12, day);
        for (folder, asked, at) in [
            ("/work/web-shop", vec![shell("npm test *")], day(16)),
            ("/work/web-shop", vec![shell("npm test *"), shell("git push *")], day(17)),
            ("/work/newsletter", vec![shell("npm test *")], day(20)),
            ("/work/web-shop", vec![shell("npm test *")], day(24)),
            ("/work/web-shop", vec![], day(24)),
        ] {
            count(home.path(), folder, &asked, at).unwrap();
        }
        let said = |today| counted(home.path(), today).unwrap().into_iter().map(|asked| (asked.resource, asked.folder, asked.times)).collect::<Vec<_>>();
        let of = |resource: &str, folder: &str, times| (resource.to_owned(), folder.to_owned(), times);
        assert_eq!(said(day(24)), [of("npm test *", "/work/web-shop", 2), of("git push *", "/work/web-shop", 1), of("npm test *", "/work/newsletter", 1)]);
        assert_eq!(said(day(28)), [of("npm test *", "/work/web-shop", 1)]);
        assert!(!std::fs::read_to_string(home.path().join(FILE)).unwrap().contains("2026-12-16"), "gone from the file too");
    }

    #[test]
    fn a_newer_files_counts_are_left_as_they_are() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("box")).unwrap();
        std::fs::write(home.path().join(FILE), r#"{"formatVersion":99,"days":[]}"#).unwrap();
        assert!(count(home.path(), "/work", &[shell("ls *")], jiff::civil::date(2026, 12, 24)).is_err());
        assert_eq!(std::fs::read_to_string(home.path().join(FILE)).unwrap(), r#"{"formatVersion":99,"days":[]}"#);
    }
}
