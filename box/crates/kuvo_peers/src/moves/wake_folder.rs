//! A bot’s folder, and the wake-ups and watches of a bot or chat, held by the move that owns them.
//! They're kept in this computer's one database, and go along in the folder.

use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use kuvo_store::{
    files,
    wakes::{Contents, Database, Place, from_files},
};
use serde_json::Value;

use super::{Journal, Kind, journals, move_id};
use crate::reach::Millis;

/// While the version before may come back, it finds its own files as they were.
const UPDATED: &str = "Kuvo was just updated, and moves nothing until it’s sure that the new version works. Try again in two minutes.";

/// A bot's folder, or the one a chat's wake-ups go along in.
pub(super) fn at(run: &Path, kind: Kind, thing: &str) -> io::Result<PathBuf> {
    if !super::driver::movable_id(kind, thing) {
        return Err(invalid());
    }
    Ok(home(run).join(if kind == Kind::Bot { "bots" } else { "wakes" }).join(thing))
}

fn home(run: &Path) -> &Path {
    run.parent().expect("resident has a home")
}

fn database(run: &Path) -> Arc<Database> {
    Database::of(home(run))
}

fn kept(run: &Path, id: &str) -> io::Result<Option<Place>> {
    // (Moved without them, they'd be lost.)
    database(run).read(|tables| from_files::known_of(tables, id).and_then(|()| tables.place(id))).map_err(unread)
}

fn unread(error: kuvo_store::sqlite::Error) -> io::Error {
    io::Error::other(format!("Kuvo couldn’t read this computer’s wake-ups: {error}"))
}

/// Whether this version still has to show that it works.
fn on_trial(run: &Path) -> io::Result<bool> {
    from_files::tried(home(run)).map_err(io::Error::other)
}

pub(super) fn release_orphans(run: &Path) -> io::Result<()> {
    let known: HashSet<_> = journals(run)
        .map_err(io::Error::other)?
        .into_iter()
        .map(|row| row.thing)
        .collect();
    let places = database(run).read(|tables| tables.places()).map_err(io::Error::other)?;
    for place in places {
        if place.hold.as_deref().and_then(owner) == Some("moving") && !known.contains(&place.id) {
            put(run, &Place { hold: None, ..place })?;
        }
    }
    Ok(())
}

fn put(run: &Path, place: &Place) -> io::Result<()> {
    database(run).write(|tables| tables.put_place(place)).map_err(io::Error::other)
}

pub(super) fn original(run: &Path, row: &Journal) -> io::Result<Option<PathBuf>> {
    let Some(folder) = row.extra.get("folder").and_then(Value::as_str) else {
        return Ok(None);
    };
    let expected = at(run, row.kind.unwrap_or(Kind::Chat), &row.thing)?;
    if Path::new(folder) == expected {
        Ok(Some(expected))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The move names a different wake-up folder.",
        ))
    }
}

/// The same database transaction holds (or releases) all wake-ups. The old holds
/// are durable before the first edit, so a restart can repeat either operation.
pub(super) fn hold_trip(run: &Path, row: &mut Journal) -> io::Result<()> {
    if on_trial(run)? { return Err(io::Error::other(UPDATED)); }
    if !row.extra.contains_key("wakeHolds") {
        let mut holds = serde_json::Map::new();
        for id in &row.sessions {
            if let Some(place) = kept(run, id)? {
                if place.hold.as_deref().and_then(owner).is_some() {
                    return Err(io::Error::other(super::driver::MOVING));
                }
                holds.insert(id.clone(), serde_json::json!(place.hold));
            }
        }
        row.extra.insert("wakeHolds".into(), holds.into());
        row.save(run)?;
    }
    trip_wakes(run, row, WakeAction::Hold)
}

enum WakeAction { Hold, Release, Forget }

fn trip_wakes(run: &Path, row: &Journal, action: WakeAction) -> io::Result<()> {
    let Some(holds) = row.extra.get("wakeHolds").and_then(Value::as_object) else { return Ok(()) };
    database(run).write(|tables| {
        for (id, held) in holds {
            let Some(mut place) = tables.place(id)? else { continue };
            let ours = place.hold.as_deref().and_then(owner) == Some(&row.id);
            match action {
                WakeAction::Hold => place.hold = Some(marker(row)),
                WakeAction::Release if ours => place.hold = held.as_str().map(str::to_owned),
                WakeAction::Forget if ours => { tables.remove_place(id)?; continue; }
                _ => continue,
            }
            tables.put_place(&place)?;
        }
        Ok(())
    }).map_err(unread)
}

pub(super) fn pack_trip(run: &Path, row: &Journal) -> io::Result<Vec<Contents>> {
    database(run).read(|tables| {
        let mut wakes = Vec::new();
        for id in &row.sessions {
            if let Some(mut all) = tables.all(id)? {
                all.place.hold = row.extra["wakeHolds"][id].as_str().map(str::to_owned);
                wakes.push(all.for_another_computer());
            }
        }
        Ok(wakes)
    }).map_err(unread)
}

pub(super) fn place_trip(run: &Path, row: &mut Journal, dir: &Path, wakes: &Value) -> io::Result<()> {
    let mut wakes: Vec<Contents> = serde_json::from_value(wakes.clone())?;
    let mut holds = serde_json::Map::new();
    for all in &mut wakes {
        let id = all.place.id.clone();
        if !row.sessions.contains(&id) || holds.contains_key(&id) { return Err(invalid()); }
        holds.insert(id.clone(), serde_json::json!(all.place.hold));
        all.place = Place {
            id: id.clone(), session: Some(id), directory: dir.to_str().ok_or_else(invalid)?.into(),
            hold: Some(marker(row)), retry: None,
        };
    }
    row.extra.insert("wakeHolds".into(), holds.into());
    row.save(run)?;
    database(run).write(|tables| {
        for all in wakes {
            tables.remove_place(&all.place.id)?;
            from_files::superseded(tables, &all.place.id)?;
            tables.put_all(&all.for_another_computer())?;
        }
        Ok(())
    }).map_err(unread)
}

pub(super) fn hold(run: &Path, row: &mut Journal, now: Millis) -> io::Result<()> {
    let _bot_ownership = if row.kind == Some(Kind::Bot) {
        if !super::driver::movable_id(Kind::Bot, &row.thing) {
            return Err(invalid());
        }
        let claims = run.join("bots-deleting");
        let lock = kuvo_store::locks::OwnedLock::acquire(
            &claims.join(format!("{}.lock", row.thing)), std::time::Duration::from_secs(10))?;
        if claims.join(format!("{}.json", row.thing)).try_exists()? {
            return Err(io::Error::other("The bot is being deleted."));
        }
        Some(lock)
    } else {
        None
    };

    if on_trial(run)? {
        return Err(io::Error::other(UPDATED));
    }
    let folder =
        original(run, row)?.unwrap_or(at(run, row.kind.unwrap_or(Kind::Chat), &row.thing)?);
    if row.kind == Some(Kind::Bot) && !metadata(&folder)?.is_some_and(|folder| folder.is_dir()) {
        return Err(invalid());
    }
    if row.kind == Some(Kind::Bot) {
        from_files::take_brought(home(run), &row.thing).map_err(unread)?;
    }
    let place = match kept(run, &row.thing)? {
        Some(place) => place,
        None if row.kind == Some(Kind::Bot) => Place { id: row.thing.clone(), ..Place::default() },
        None => return Ok(()),
    };
    let paused = place.hold.clone();
    let held = paused.as_deref().and_then(owner);
    if held.is_some_and(|held| {
        held != row.id && !(held == "moving" && row.extra.contains_key("holdSince"))
    }) {
        return Err(io::Error::other(super::driver::MOVING));
    }
    if row.extra.get("pauseRecorded") != Some(&Value::Bool(true)) && held.is_none() {
        row.extra
            .insert("wasPaused".into(), paused.is_some().into());
        if let Some(paused) = paused {
            row.extra.insert("pausedAs".into(), paused.into());
        }
    }
    row.extra
        .insert("folder".into(), folder.to_str().ok_or_else(invalid)?.into());
    row.extra.insert("pauseRecorded".into(), true.into());
    row.extra.insert("holdSince".into(), now.into());
    row.save(run)?;
    put(run, &Place { hold: Some(marker(row)), ..place })
}

/// Its wake-ups and watches go in its folder, as they are now.
pub(super) fn carry(run: &Path, row: &Journal) -> io::Result<()> {
    let Some(folder) = original(run, row)? else { return Ok(()) };
    let all = database(run).read(|tables| tables.all(&row.thing)).map_err(io::Error::other)?;
    Contents::leave(&folder)?;
    all.map_or(Ok(()), |all| all.for_another_computer().save(&folder))
}

/// They live on the other computer now, and here in the trash with its folder.
pub(super) fn forget(run: &Path, row: &Journal) -> io::Result<()> {
    if row.extra.contains_key("trip") { return trip_wakes(run, row, WakeAction::Forget); }
    if original(run, row)?.is_none() {
        return Ok(());
    }
    database(run).write(|tables| tables.remove_place(&row.thing)).map_err(io::Error::other)
}

pub(super) fn place(run: &Path, row: &mut Journal, staged: &Path, chats: &Path) -> io::Result<()> {
    let place = at(run, row.kind.unwrap_or(Kind::Chat), &row.thing)?;
    let bot = row.kind == Some(Kind::Bot);
    if bot && metadata(&place)?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Its wake-up folder is on this computer already.",
        ));
    }
    if on_trial(run)? {
        return Err(io::Error::other(UPDATED));
    }
    let mut all = Contents::carried(staged, &row.thing)?.unwrap_or_default();
    all.place = Place {
        id: row.thing.clone(),
        session: (!bot).then(|| row.thing.clone()),
        directory: if bot { String::new() } else { chats.to_str().ok_or_else(invalid)?.to_owned() },
        hold: Some(marker(row)),
        retry: None,
    };
    row.extra.insert("placed".into(), true.into());
    row.save(run)?;
    database(run).write(|tables| {
        // (Left of one that was here and is gone.)
        tables.remove_place(&row.thing)?;
        from_files::superseded(tables, &row.thing)?;
        tables.put_all(&all)
    }).map_err(io::Error::other)?;
    if !bot {
        return Ok(());
    }
    files::create_private_dirs(place.parent().ok_or_else(invalid)?)?;
    files::replace_synced(staged, &place)
}

pub(super) fn release(run: &Path, row: &Journal) -> io::Result<()> {
    if row.extra.contains_key("trip") { return trip_wakes(run, row, WakeAction::Release); }
    if !row.extra.contains_key("folder") && row.extra.get("placed") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    let Some(place) = kept(run, &row.thing)? else { return Ok(()) };
    match place.hold.as_deref().and_then(owner) {
        Some(held) if held == row.id => {}
        Some("moving") if row.extra.get("pauseRecorded") != Some(&Value::Bool(true)) => {
            if journals(run)
                .map_err(io::Error::other)?
                .iter()
                .any(|other| other.id != row.id && other.thing == row.thing && other.live())
            {
                return Ok(());
            }
        }
        _ => return Ok(()),
    }
    let hold = (row.extra.get("wasPaused") == Some(&Value::Bool(true)))
        .then(|| row.extra.get("pausedAs").and_then(Value::as_str).unwrap_or("paused").to_owned());
    let folder = at(run, row.kind.unwrap_or(Kind::Chat), &row.thing)?;
    // (First: what can't be removed there keeps none of them held, and goes to the trash later.)
    put(run, &Place { hold: hold.clone(), ..place })?;
    if on_trial(run)? {
        // (Its own files count again should the version before come back.)
        let paused = folder.join("paused");
        match &hold {
            Some(hold) => files::write_atomic_through(&paused, hold.as_bytes(), &folder)?,
            None => files::remove_file_synced(&paused)?,
        }
    } else if row.kind == Some(Kind::Bot) {
        Contents::leave(&folder)?;
    } else {
        files::remove_tree_synced(&folder)?;
    }
    Ok(())
}

pub(super) fn discard(run: &Path, row: &Journal) -> io::Result<()> {
    if row.extra.contains_key("trip") { return trip_wakes(run, row, WakeAction::Forget); }
    if row.extra.get("placed") != Some(&Value::Bool(true))
        || kept(run, &row.thing)?.and_then(|place| place.hold).as_deref().and_then(owner) != Some(row.id.as_str())
    {
        return Ok(());
    }
    let folder = at(run, row.kind.unwrap_or(Kind::Chat), &row.thing)?;
    if row.kind == Some(Kind::Bot) && metadata(&folder)?.is_some() {
        // A changed source can replace more than one held generation.
        // Never rename over an earlier discarded folder.
        let mut trash = home(run).join("trash").join(&row.id);
        if let Some(generation) = row.bundle.generation {
            trash.push(format!("copy-{generation}"));
        }
        files::create_private_dirs(&trash)?;
        files::replace_synced(&folder, &trash.join(&row.thing))?;
    }
    database(run).write(|tables| tables.remove_place(&row.thing)).map_err(io::Error::other)
}

fn metadata(path: &Path) -> io::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn owner(value: &str) -> Option<&str> {
    let value = value.trim();
    if value == "moving" {
        Some(value)
    } else {
        value
            .strip_prefix("moving:")
            .filter(|id| move_id(id).is_some_and(|suffix| suffix.len() <= 40))
    }
}

fn marker(row: &Journal) -> String {
    format!("moving:{}", row.id)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "The move names an invalid wake-up folder.",
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A move given up lets them go on, also where the folder of the version before can't be removed.
    #[test]
    fn wake_ups_go_on_after_a_failed_move_though_their_old_folder_cant_go() {
        let home = tempfile::tempdir().unwrap();
        let (run, folder) = (home.path().join("run"), home.path().join("wakes/ses_a"));
        std::fs::create_dir_all(folder.join("wakes")).unwrap();
        std::fs::write(folder.join("session"), "ses_a").unwrap();
        std::fs::write(folder.join("wakes/1800000700-Its"), "Its own").unwrap();
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let taken = from_files::take_in(home.path(), 1).unwrap();
        mode(0o500);
        if std::fs::write(folder.join("root"), "").is_ok() {
            return;
        }
        from_files::settle(home.path(), 1, &taken).unwrap();
        let mut row: Journal = serde_json::from_value(serde_json::json!({
            "id": "mov_a", "thing": "ses_a", "peer": "peer", "role": "from", "stage": "holding", "sessions": ["ses_a"], "started": 1, "kind": "chat",
        })).unwrap();
        let place = || database(&run).read(|tables| tables.place("ses_a")).unwrap().unwrap();
        hold(&run, &mut row, 1).unwrap();
        assert!(place().hold.is_some());
        let (carried, released) = (carry(&run, &row), release(&run, &row));
        let after = place();
        mode(0o700);
        assert!(carried.is_err() && released.is_err());
        assert_eq!(after.hold, None);
    }

    /// What the person allowed a watch's check, and why it waits, is this computer's alone.
    #[test]
    fn what_a_watch_was_allowed_stays_here() {
        use kuvo_store::wakes::{Reading, Waits, Watch};

        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let reading = Reading { last: Some("sum".into()), consent: Some("yes".into()), waits: Some(Waits::Refused), ..Default::default() };
        let watch = Watch { letters: "Its".into(), every: "5m".into(), check: "echo same".into(), note: "Look".into(), summary: None, next: 1_800_000_700, reading };
        let place = Place { id: "ses_a".into(), session: Some("ses_a".into()), directory: "/tmp".into(), ..Default::default() };
        let all = Contents { place, watches: vec![watch.clone()], ..Default::default() };
        database(&run).write(|tables| tables.put_all(&all)).unwrap();
        let row: Journal = serde_json::from_value(serde_json::json!({
            "id": "mov_a", "thing": "ses_a", "peer": "peer", "role": "from", "stage": "holding", "sessions": ["ses_a"], "started": 1, "kind": "chat",
            "folder": home.path().join("wakes/ses_a"),
        })).unwrap();
        carry(&run, &row).unwrap();
        let there = Contents::carried(&original(&run, &row).unwrap().unwrap(), "ses_a").unwrap().unwrap();
        assert_eq!(there.watches, [Watch { reading: Reading { last: Some("sum".into()), ..Default::default() }, ..watch.clone() }]);
        assert_eq!(database(&run).read(|tables| tables.all("ses_a")).unwrap().unwrap().watches, [watch]);
    }
}
