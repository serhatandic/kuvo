//! COMPAT(2027-03-25): (since 2026-12-25) the files the betas kept each area in, brought in as this
//! version first starts. They stay as they were, for a computer that goes back. Goes before 0.8.0,
//! with the other code that's only for the betas, once every computer that ran one has run the last
//! beta: the files stay then, no longer read. (0.7 had none of them: `kuvo_move` writes to the store.)

use std::{io, path::{Path, PathBuf}};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{AGENT_UPDATES, APPROVAL, BROWSER, CHOICES_BEFORE, NEW_SESSIONS, PINS, SETTINGS, SETUP_CHOICES, UPDATES, WORK, replace, rows};
use crate::{format::ObjectFormat, new_sessions, pins, settings, sqlite};

/// What each area's files said when they were brought in, by the area's name.
const BROUGHT: &str = "brought";
/// A version that reads the settings here ran after its trial: no older one comes back.
const SETTLED: &str = "settled";

type Fields = Map<String, Value>;

struct Area {
    name: &'static str,
    files: &'static [(&'static str, fn(&[u8]) -> io::Result<Fields>)],
}

const FILES: &[Area] = &[
    // (The first says that this computer has its own, also where nothing is chosen.)
    Area {
        name: SETTINGS,
        files: &[
            ("box/kuvo-settings-v1-migrated", |_| Ok(settings::own(Map::new(), false))),
            ("box/kuvo-settings-v1.json", |bytes| Ok(settings::own(settings::checked(object(bytes)?)?, true))),
        ],
    },
    Area { name: NEW_SESSIONS, files: &[("box/new-sessions.json", |bytes| new_sessions::checked(object(bytes)?))] },
    Area { name: APPROVAL, files: &[("box/approval.json", |bytes| new_sessions::checked_approvals(object(bytes)?))] },
    Area { name: WORK, files: &[("box/work.json", object)] },
    Area { name: PINS, files: &[("box/pins.json", |bytes| pins::earlier(serde_json::from_slice(bytes)?))] },
    Area {
        name: AGENT_UPDATES,
        files: &[
            ("box/agents-update-themselves.json", |bytes| Ok(Map::from_iter([("themselves".to_owned(), json!(serde_json::from_slice::<bool>(bytes)?))]))),
            ("agents/early-versions.json", object),
        ],
    },
    Area { name: BROWSER, files: &[("browser/settings.json", object)] },
    // (Still written for the updater: what it says is what was chosen here.)
    Area { name: UPDATES, files: &[(crate::kuvo_updates::FILE, crate::kuvo_updates::earlier)] },
    Area { name: SETUP_CHOICES, files: &[("box/setup-choices.json", |bytes| versioned("Choices for every computer", bytes))] },
    Area {
        name: CHOICES_BEFORE,
        files: &[("box/choices-before.json", |bytes| match versioned("Choices before every computer shared them", bytes)?.remove("choices") {
            Some(Value::Object(choices)) => Ok(choices),
            _ => Ok(Map::new()),
        })],
    },
];

fn versioned(family: &'static str, bytes: &[u8]) -> io::Result<Fields> {
    ObjectFormat::additive(family).decode(serde_json::from_slice(bytes)?).map(|record| record.fields).map_err(io::Error::other)
}

fn object(bytes: &[u8]) -> io::Result<Fields> {
    Ok(serde_json::from_slice(bytes)?)
}

fn area(name: &str) -> Option<&'static Area> {
    FILES.iter().find(|area| area.name == name)
}

/// What a home's files say of an area, and what tells that from anything else they could say.
fn said(home: &Path, area: &Area) -> io::Result<(Fields, Value)> {
    let (mut fields, mut all, mut any) = (Map::new(), Sha256::new(), false);
    for (name, read) in area.files {
        let file = home.join(name);
        let failed = |error: io::Error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", file.display()));
        if let Some(bytes) = crate::files::read(&file).map_err(failed)? {
            fields.extend(read(&bytes).map_err(failed)?);
            all.update(name);
            all.update(&bytes);
            any = true;
        }
    }
    Ok((fields, if any { hex::encode(all.finalize()).into() } else { Value::Null }))
}

pub(super) fn read(home: &Path, name: &str) -> io::Result<Fields> {
    area(name).map_or(Ok(Map::new()), |area| said(home, area).map(|(fields, _)| fields))
}

/// The one of an area's files that can't be read.
pub(super) fn unread(home: &Path, name: &str) -> PathBuf {
    let files = area(name).map(|area| area.files).unwrap_or_default();
    let broken = files.iter().find(|(name, read)| !matches!(crate::files::read(&home.join(name)).map(|bytes| bytes.map(|bytes| read(&bytes))), Ok(None | Some(Ok(_)))));
    home.join(broken.map_or(super::FILE, |(name, _)| name))
}

fn mark(db: &Connection, name: &str) -> Result<Option<Value>, sqlite::Error> {
    let kept: Option<String> = db.prepare_cached("SELECT json FROM setting WHERE area = ?1 AND name = ?2")?.query_row([BROUGHT, name], |row| row.get(0)).optional()?;
    Ok(kept.map(|json| serde_json::from_str(&json).unwrap_or_default()))
}

fn note(db: &Connection, name: &str, value: &Value) -> Result<(), sqlite::Error> {
    db.execute("INSERT OR REPLACE INTO setting (area, name, json) VALUES (?1, ?2, ?3)", [BROUGHT, name, &value.to_string()])?;
    Ok(())
}

/// Whether an area is still read from its files: they couldn't be read when they were to be brought in.
pub(super) fn waits(db: &Connection, name: &str) -> Result<bool, sqlite::Error> {
    Ok(area(name).is_some() && mark(db, name)?.is_none())
}

pub(super) fn settled(db: &Connection) -> Result<bool, sqlite::Error> {
    Ok(mark(db, SETTLED)?.is_some())
}

/// Brings an area in, unless it was.
pub(super) fn bring(db: &Connection, home: &Path, name: &str) -> Result<(), sqlite::Error> {
    if waits(db, name)? && let Some(area) = area(name) {
        let (fields, files) = said(home, area)?;
        replace(db, name, &rows(db, name)?, &fields)?;
        note(db, name, &files)?;
    }
    Ok(())
}

/// Notes what Kuvo wrote for its updater: whatever else is found there is from an earlier version again,
/// also where that says what it said at first.
pub(super) fn written_out(db: &Connection, home: &Path) -> Result<(), sqlite::Error> {
    if !settled(db)? && !waits(db, UPDATES)? && let Some(area) = area(UPDATES) {
        note(db, UPDATES, &said(home, area)?.1)?;
    }
    Ok(())
}

/// Brings every area in that wasn't yet. While this version is tried, also one whose files were
/// written since: this computer went back to an earlier one, and what was chosen there counts.
pub(super) fn bring_all(db: &Connection, home: &Path) -> Result<(), sqlite::Error> {
    if settled(db)? {
        return Ok(());
    }
    let on_trial = crate::kuvo_updates::on_trial(home);
    for area in FILES {
        if !on_trial && !waits(db, area.name)? {
            continue;
        }
        if area.name == UPDATES && !waits(db, UPDATES)? && crate::kuvo_updates::is_written_out(home) {
            written_out(db, home)?;
            continue;
        }
        match said(home, area) {
            Ok((_, files)) if mark(db, area.name)? == Some(files.clone()) => {}
            said => {
                db.execute("DELETE FROM setting WHERE area = ?1 AND name = ?2", [BROUGHT, area.name])?;
                match said {
                    Ok(_) => bring(db, home, area.name)?,
                    Err(error) => eprintln!("Kuvo could not read what was chosen here: {error}"),
                }
            }
        }
    }
    settle(db, home)
}

/// Notes every area as brought in, with nothing taken from its files as they are now.
pub(super) fn pass_over(db: &Connection, home: &Path) -> Result<(), sqlite::Error> {
    for area in FILES {
        note(db, area.name, &said(home, area).map(|(_, files)| files).unwrap_or_default())?;
    }
    settle(db, home)
}

pub(super) fn settle(db: &Connection, home: &Path) -> Result<(), sqlite::Error> {
    if !crate::kuvo_updates::on_trial(home) && !settled(db)? {
        note(db, SETTLED, &json!(true))?;
    }
    Ok(())
}
