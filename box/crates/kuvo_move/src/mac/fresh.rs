//! COMPAT(2027-03-11): Start Fresh, where moving an earlier Kuvo Code's data failed on this Mac: a new home
//! without that data, whose folder is never opened and stays as it is. One mark, on the disk before
//! anything is touched, carries it through: while it's there, every start goes on with this from its
//! first step. What the failed move left here is set aside whole and never read, so nothing that
//! stopped the move can stop this. Goes when moves from those installations do.

use super::{
    preferences, processes,
    publication::{clean_key_tool_lock, destination::Destination, given_back, keychain, now, unfinished, PENDING},
};
use crate::{Disk, Error, app_source, entries, install::HomeFacts, json_at, metadata, status::active_move_lock};
use kuvo_os::platform::Platform;
use kuvo_store::{files, home::Home, layout::{self, Layout}, locks::OwnedLock};
use serde::Serialize;
use serde_json::{Value, json};
use std::{io, path::Path, time::{Duration, SystemTime}};

pub(super) const MARK: &str = "updates/start-fresh";
/// There from the moment a move is done until the Kuvo it made has come up.
const NEVER_UP: &str = "updates/rehome/never-up";
const REHOME: &str = "updates/rehome";
/// There from the moment a move of an earlier Kuvo Code's data is tried until one is done.
const TRIED: &str = "updates/rehome/tried";
/// What else a move that was cut short leaves, also one of a Kuvo that didn't note that it tried.
const LEAVES: [&str; 6] = [
    "updates/rehome/state.json", "updates/rehome/journal.json", "updates/rehome/publication.json",
    "updates/rehome/rust-stage", "updates/rehome/staging", NEVER_UP,
];
/// Written by a Kuvo that answers, each time it starts.
const ANSWERS: &str = "run/serve.answers";
const WAIT: Duration = Duration::from_secs(3);

pub const GOING_ON: &str = "Kuvo is starting fresh on this Mac: opening the app goes on with that.";

/// The question the app asks first, in words to show as they are.
#[derive(Debug, Serialize)]
pub struct Offer {
    title: &'static str,
    says: Vec<String>,
    confirm: &'static str,
}

/// Whether starting fresh was asked for here and isn't done.
pub fn starting_fresh(home: &Home) -> bool {
    let disk = Disk(home.root().to_owned());
    disk.path(MARK).and_then(|path| metadata(&path)).is_ok_and(|mark| mark.is_some())
}

/// Whether a move is done whose Kuvo hasn't come up yet, and since when. One that answered since is in use,
/// whether or not it could take the mark away.
pub fn never_up(home: &Home) -> Option<SystemTime> {
    let disk = Disk(home.root().to_owned());
    let at = |name: &str| disk.path(name).and_then(|path| metadata(&path)).ok()??.modified().ok();
    at(NEVER_UP).filter(|moved| at(ANSWERS).is_none_or(|answered| answered < *moved))
}

/// Whether a move was tried here and isn't done, or its Kuvo never came up.
pub fn tried(home: &Home) -> bool {
    let disk = Disk(home.root().to_owned());
    [TRIED].iter().chain(&LEAVES).any(|name| disk.path(name).and_then(|path| metadata(&path)).is_ok_and(|entry| entry.is_some()))
}

pub fn note_tried(home: &Home) -> Result<(), Error> {
    Ok(files::write_atomic(&Disk(home.root().to_owned()).path(TRIED)?, b"")?)
}

pub fn forget_tried(home: &Home) -> Result<(), Error> {
    Ok(files::remove_file_synced(&Disk(home.root().to_owned()).path(TRIED)?)?)
}

pub(super) fn note_never_up(disk: &Disk) -> Result<(), Error> {
    Ok(files::write_atomic(&disk.path(NEVER_UP)?, b"")?)
}

/// The Kuvo in this home has come up, so it's in use from now on. Refused where it's being left for a new one.
pub fn came_up(home: &Home) -> io::Result<()> {
    if starting_fresh(home) {
        return Err(io::Error::other(GOING_ON));
    }
    files::remove_file_synced(&Disk(home.root().to_owned()).path(NEVER_UP)?)
}

/// What the person is asked before starting fresh, where that's possible: an earlier Kuvo Code's data is
/// here, and no Kuvo in `home` was ever in use. `source`: that app's folder.
pub fn offer(home: &Home, source: &Path, account: &Path) -> Option<Offer> {
    let disk = Disk(home.root().to_owned());
    if starting_fresh(home) || active_move_lock(&disk, false) || !has_data(source) || !unused(home, &disk) {
        return None;
    }
    let folder = shown(source, account);
    let mut later = String::from("Kuvo won’t bring them over later by itself.");
    if saved_machines(source).unwrap_or(false) {
        later.push_str(" The computers you added join again on their own.");
    }
    Some(Offer {
        title: "Start fresh on this Mac?",
        says: vec![
            format!("Kuvo opens empty, without your {}.", listed(&kinds(source))),
            format!("Nothing is deleted: it all stays on this Mac, in {folder}."),
            later,
        ],
        confirm: "Start Fresh",
    })
}

fn shown(source: &Path, account: &Path) -> String {
    source.strip_prefix(account).map_or_else(|_| source.display().to_string(), |inside| format!("~/{}", inside.display()))
}

/// Where an earlier Kuvo Code's data still is on this Mac, in words, for what deletes it as well.
pub fn earlier_data(source: &Path, account: &Path) -> Option<String> {
    (metadata(source).is_ok_and(|entry| entry.is_some()) && has_data(source)).then(|| shown(source, account))
}

/// (A folder that can't be read has data: that's what stopped its move.)
fn has_data(source: &Path) -> bool {
    match metadata(source) {
        Ok(None) => false,
        Err(_) => true,
        Ok(Some(_)) => !matches!(app_source(source), Ok(None)),
    }
}

/// Whether nothing in this home was ever used: a move that isn't done put it there, or one whose Kuvo never
/// came up, or nobody did.
fn unused(home: &Home, disk: &Disk) -> bool {
    if never_up(home).is_some() {
        return true;
    }
    // A finished move whose Kuvo came up is in use, however damaged its old records are now.
    let done = json_at::<Value>(&disk.0.join("updates/rehome/state.json")).map(|state| state.is_some_and(|state| state["state"] == "done"));
    match (layout::inspect(home), done) {
        (Ok(Layout::Current) | Err(_), _) | (_, Ok(true)) | (Ok(Layout::Older { .. } | Layout::Interrupted { .. }), Err(_)) => return false,
        (Ok(_), _) => {}
    }
    if !matches!(unfinished(home), Ok(None)) {
        return true;
    }
    HomeFacts::read(disk).is_ok_and(|facts| !facts.is("mac") && matches!(facts.machine_owned(disk, Platform::Mac), Ok(false)))
}

const KINDS: [&str; 5] = ["sessions", "bots", "group chats", "projects", "settings"];

/// What this person has, of what the move brings along. All of it where that can't be told.
fn kinds(source: &Path) -> Vec<&'static str> {
    let some = |name: &str| -> Result<bool, Error> { Ok(json_at::<Vec<Value>>(&source.join(name))?.is_some_and(|list| !list.is_empty())) };
    let read = || -> Result<Vec<&'static str>, Error> {
        if app_source(source)? != Some(crate::install::Verdict::App07) {
            return Ok(KINDS.into());
        }
        let sessions = entries(&source.join("opencode/data/opencode"))?.iter().any(|entry| entry.file_name().to_string_lossy().ends_with(".db"));
        let prefs = preferences::read(source)?;
        let projects = ["projectFolders", "projectSettings"].iter().any(|key| match prefs.get(*key) {
            Some(Value::Array(list)) => !list.is_empty(),
            Some(Value::Object(list)) => !list.is_empty(),
            other => other.is_some(),
        });
        let has = [sessions, some("bots.json")?, some("groups.json")?, projects, true];
        Ok(KINDS.into_iter().zip(has).filter_map(|(kind, has)| has.then_some(kind)).collect())
    };
    read().unwrap_or_else(|_| KINDS.into())
}

fn listed(kinds: &[&str]) -> String {
    match kinds {
        [] => String::new(),
        [one] => (*one).into(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn saved_machines(source: &Path) -> Result<bool, Error> {
    let prefs = preferences::read(source)?;
    Ok(preferences::has_machines(&prefs))
}

/// Marks this home to be started fresh, on the disk before anything else is touched. `never_up`: a moved Kuvo
/// is here that hadn't come up.
pub fn ask(home: &Home, never_up: bool) -> Result<(), Error> {
    let disk = Disk(home.root().to_owned());
    let mark = disk.path(MARK)?;
    if metadata(&mark)?.is_some() {
        return Ok(());
    }
    let mark_says = json!({"formatVersion":1, "neverUp":never_up});
    Ok(files::write_atomic(&mark, format!("{mark_says}\n").as_bytes())?)
}

/// Whether the moved Kuvo here, which hadn't come up when this was asked, did just before it was marked: then
/// it's theirs, with everything in it. Told once nothing of it runs any more. (What the move left goes aside
/// last, with the mark that it never came up: until then this can be told.)
pub fn came_up_after_all(home: &Home) -> bool {
    let disk = Disk(home.root().to_owned());
    let says = |name: &str| json_at::<Value>(&disk.0.join(name)).ok().flatten().unwrap_or_default();
    says(MARK)["neverUp"] == true && says("updates/rehome/state.json")["state"] == "done" && never_up(home).is_none()
}

/// Whether the failed move's own copies made room, where the disk was too full to begin.
pub fn make_room(home: &Home) -> Result<bool, Error> {
    let disk = Disk(home.root().to_owned());
    if active_move_lock(&disk, false) {
        return Ok(false);
    }
    let made = remove_copies(&disk)?;
    // (They may have been all that showed a move was tried.)
    if made && !tried(home) {
        note_tried(home)?;
    }
    Ok(made)
}

/// Removes what the failed move had copied and not placed, where nothing reads it again: a move tried again
/// makes it anew. One that was placing it needs it to go on or back, until starting fresh is begun.
fn remove_copies(disk: &Disk) -> Result<bool, Error> {
    let placing = metadata(&disk.path(PENDING)?)?.is_some() && metadata(&disk.path(MARK)?)?.is_none();
    let mut any = false;
    for copies in ["updates/rehome/rust-stage", "updates/rehome/new-stage", "updates/rehome/staging"] {
        if placing && copies.ends_with("/staging") {
            continue;
        }
        let copies = disk.path(copies)?;
        if metadata(&copies)?.is_some() {
            files::remove_tree_synced(&copies)?;
            any = true;
        }
    }
    Ok(any)
}

/// Sets everything here aside, with what the failed move left, after putting back what that changed elsewhere
/// (as far as it can). Nothing of the Kuvo here runs any more. `real`: whether it's this account's own.
/// `done` is told each step that's on the disk.
pub fn set_aside(run: &super::Run<'_>, source: &Path, real: bool, mut done: impl FnMut()) -> Result<(), Error> {
    let (home, account) = (run.home, run.account);
    let disk = Disk(home.root().to_owned());
    let helper = run.release.join(keychain::HELPER).join(keychain::HELPER_PROGRAM);
    let _layout = match layout::lock_for_move(home, WAIT) {
        // (Left by one that was killed: another program has its process number since.)
        Err(error) if error.kind() == io::ErrorKind::WouldBlock && !active_move_lock(&disk, false) => {
            files::remove_tree_synced(&disk.path(layout::LOCK)?)?;
            layout::lock_for_move(home, WAIT)?
        }
        lock => lock?,
    };
    let lock = disk.path("updates/rehome/lock")?;
    let handover = OwnedLock::acquire_rehome(&lock, WAIT);
    match handover {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock && active_move_lock(&disk, false) => return Err(error.into()),
        // (What's left of its lock can't be read: it goes aside with the rest.)
        _ => {}
    }
    if let Some(id) = source.file_name().and_then(|id| id.to_str())
        && let Err(error) = processes::quiesce(source, run.bundle, id, real)
    {
        eprintln!("Starting fresh beside what still runs of the earlier Kuvo Code: {error}");
    }
    given_back::put_back(home, account, run.system_account, source, &helper)?;
    done();
    let began = now();
    let kept = Destination::fresh(&disk, began)?.take(&disk, began, |_| done())?;
    // (Its unfinished copies are only that: they'd fill the disk for nothing.)
    if let Err(error) = remove_copies(&disk) {
        eprintln!("Starting fresh: the move's copies go aside with the rest: {error}");
    }
    let rehome = disk.path(REHOME)?;
    if metadata(&rehome)?.is_some() {
        let kept = kept.map_or_else(|| Destination::kept(&disk, began), Ok)?;
        files::create_private_dirs(&kept)?;
        files::place_mac_entry(&rehome, &kept.join("rehome"))?;
        done();
    }
    drop(handover);
    // (The copies of this Mac's keys: the new Kuvo has its own.)
    keychain::for_fresh(&helper, "clear", home.root(), account);
    clean_key_tool_lock(&disk)?;
    done();
    Ok(())
}

/// What the new home is told of the computers the earlier Kuvo Code had added, which it reaches again as a
/// moved one does. Where that list can't be read, they're added again by hand.
pub fn bring_machines(home: &Home, source: &Path) {
    let disk = Disk(home.root().to_owned());
    let bring = || -> Result<(), Error> {
        let prefs = preferences::read(source)?;
        if preferences::has_machines(&prefs) {
            preferences::machines(&disk, &prefs)?;
        }
        Ok(())
    };
    if let Err(error) = bring() {
        eprintln!("Starting fresh: the computers added earlier can't be read: {error}");
    }
}

/// The new home is whole: it's started as any other from now on.
pub fn done(home: &Home) -> Result<(), Error> {
    Ok(files::remove_file_synced(&Disk(home.root().to_owned()).path(MARK)?)?)
}
