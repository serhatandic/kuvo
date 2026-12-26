//! Wake-ups and watches as they were kept before the database: a folder for each bot and
//! conversation, a file for each wake-up (named for when it's due, its letters and its repeat), a
//! folder for each watch. 0.7.2 and the betas of 0.8.0 kept them so.
//!
//! They're taken in as Kuvo starts. Until its version is confirmed the files stay as they are, for
//! the version it may go back to, and each start takes them in afresh; then they go to the trash.
//!
//! Each bot's and each conversation's are read on their own: one whose files can't be read keeps them
//! and has none meanwhile, which is said where its own are asked for, and is tried again by itself.
//!
//! COMPAT(2027-06-25): Goes when no version before 0.8.0 is updated from, moved from or restored.

use std::{collections::{BTreeMap, BTreeSet, HashSet}, fs, io, path::{Path, PathBuf}, sync::{LazyLock, Mutex, PoisonError}, time::UNIX_EPOCH};

use super::{Alert, CARRIED, Contents, Database, Place, Reading, Tables, Wake, Watch, from_betas};
use crate::{at_computer::BACK, files, sqlite};
use kuvo_protocol::display_words::WHEN_BACK;

/// `state`'s record of the files: `TRIED` while they're the ones that count, `TAKEN` once they
/// aren't, `AWAY` once they're in the trash too.
const FILES: &str = "files";
const TRIED: &str = "tried";
const TAKEN: &str = "taken";
const AWAY: &str = "away";
/// `state`'s list (JSON) of those whose files couldn't be read yet: by ID, or a whole `ROOTS` folder
/// (`bots/`). They have no place in the database until then.
const UNREAD: &str = "unread";
/// The same of those whose files count no more and couldn't go to the trash yet: they're never read.
const LEFT: &str = "left";
/// When those of them that were cancelled were (JSON, ms by ID). The version before may still come back,
/// and then has them again: what it changed since counts.
const CANCELLED: &str = "cancelled";
/// Where the files are, and whether they're bots'.
const ROOTS: [(&str, bool); 2] = [("bots", true), ("wakes", false)];
/// How long what's in the trash stays there.
pub const TRASH: std::time::Duration = std::time::Duration::from_secs(30 * 86_400);
/// A bot's folder has other things too.
const OF_A_BOT: [&str; 11] =
    ["wakes", "watches", "summaries", "paused", ".retry", ".cancelled", ".occurrences", ".delivering", "inbox", ".taking", ".took"];

/// The files were taken in, by this process: they may be put away.
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct TakenIn(());

/// What a folder has: all that can be kept, and what in it can't be understood, each as it's said.
#[derive(Default)]
struct Found {
    all: Option<Contents>,
    damaged: Vec<String>,
}

impl Found {
    fn say_damaged(&self, id: &str) {
        if !self.damaged.is_empty() {
            say(format!("Some of the older wake-ups and watches of {id} can't be understood, and go to the trash as they are: {}", self.damaged.join(", ")));
        }
    }
}

/// Said once: each is come across again and again.
fn say(line: String) {
    static SAID: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    if !SAID.lock().unwrap_or_else(PoisonError::into_inner).contains(&line) {
        eprintln!("{line}");
        SAID.lock().unwrap_or_else(PoisonError::into_inner).insert(line);
    }
}

fn say_unread(id: &str, error: &io::Error) {
    say(format!("The older wake-ups and watches of {id} can't be read yet, and are tried again: {error}"));
}

/// Takes in the files of the home at `home`, all that can be read, unless they were before. They
/// count until `settle`.
pub fn take_in(home: &Path, now_ms: i64) -> Result<TakenIn, sqlite::Error> {
    if !tried(home)? {
        return Ok(TakenIn(()));
    }
    let (mut taken, mut unread) = (Vec::new(), BTreeSet::new());
    let (mut left, before) = Database::of(home).read(|tables| Ok::<_, sqlite::Error>((listed_in(tables, LEFT)?, cancelled(tables)?)))?;
    // (What's `left` on trial was cancelled.)
    left.retain(|id| !changed_since(&home.join("wakes").join(id), before.get(id).copied().unwrap_or_default()));
    let mut hold_back = |id: String, error: &io::Error| {
        say_unread(&id, error);
        unread.insert(id);
    };
    for (root, bot) in ROOTS {
        let folder = home.join(root);
        let ids = listed(&folder).unwrap_or_else(|error| {
            hold_back(whole(root), &error);
            Vec::new()
        });
        for id in ids.into_iter().filter(|id| !left.contains(id)) {
            match look(&folder.join(&id), &id, bot) {
                Ok(found) => {
                    found.say_damaged(&id);
                    taken.extend(found.all);
                }
                Err(error) => hold_back(id, &error),
            }
        }
    }
    Database::of(home).write(|tables| {
        for place in tables.places()? {
            tables.remove_place(&place.id)?;
        }
        // (Cancelled while they were read: they stay so.)
        for (id, _) in cancelled(tables)?.into_iter().filter(|(id, at)| before.get(id) != Some(at)) {
            taken.retain(|all| all.place.id != id);
            unread.remove(&id);
            left.insert(id);
        }
        taken.iter().try_for_each(|all| tables.put_all(all))?;
        tables.forget_sent(now_ms - TRASH.as_millis() as i64)?;
        change(tables, UNREAD, |now| *now = unread)?;
        change(tables, LEFT, |now| *now = left)?;
        tables.put_state(FILES, TRIED)
    })?;
    Ok(TakenIn(()))
}

/// How `UNREAD` names all of a `ROOTS` folder.
fn whole(root: &str) -> String {
    format!("{root}/")
}

fn listed_in(tables: &Tables<'_>, list: &str) -> Result<BTreeSet<String>, sqlite::Error> {
    Ok(tables.state(list)?.map(|kept| serde_json::from_str(&kept)).transpose().map_err(io::Error::from)?.unwrap_or_default())
}

/// Changes a list, where that changes anything.
fn change(tables: &Tables<'_>, list: &str, change: impl FnOnce(&mut BTreeSet<String>)) -> Result<(), sqlite::Error> {
    let before = listed_in(tables, list)?;
    let mut now = before.clone();
    change(&mut now);
    if now == before { Ok(()) } else { tables.put_state(list, &serde_json::to_string(&now).map_err(io::Error::from)?) }
}

/// What's kept for `id` is all there is: what's in its older files is no longer waited for.
pub fn superseded(tables: &Tables<'_>, id: &str) -> Result<(), sqlite::Error> {
    change(tables, UNREAD, |unread| { unread.remove(id); })
}

/// The files of `id` that couldn't be read yet are never taken in: they only go to the trash, once
/// they can. (What it had was cancelled, and what's still in them as this is called.)
pub fn let_be(tables: &Tables<'_>, id: &str) -> Result<(), sqlite::Error> {
    if known_of(tables, id).is_ok() && !listed_in(tables, LEFT)?.contains(id) {
        return Ok(());
    }
    superseded(tables, id)?;
    let mut cancelled = cancelled(tables)?;
    cancelled.insert(id.to_owned(), crate::now_ms());
    tables.put_state(CANCELLED, &serde_json::to_string(&cancelled).map_err(io::Error::from)?)?;
    change(tables, LEFT, |left| { left.insert(id.to_owned()); })
}

fn cancelled(tables: &Tables<'_>) -> Result<BTreeMap<String, i64>, sqlite::Error> {
    Ok(tables.state(CANCELLED)?.map(|kept| serde_json::from_str(&kept)).transpose().map_err(io::Error::from)?.unwrap_or_default())
}

/// Whether any was set, changed or taken away in `folder` since `at` (ms).
fn changed_since(folder: &Path, at: i64) -> bool {
    ["wakes", "watches", "inbox/wakes", "inbox/watches"].iter().any(|part| written(&folder.join(part)) > at)
}

/// All that a home's older files have.
fn found(home: &Path) -> io::Result<Vec<Contents>> {
    let mut found = Vec::new();
    for (root, bot) in ROOTS {
        for id in listed(&home.join(root))? {
            found.extend(read(&home.join(root).join(&id), &id, bot)?);
        }
    }
    Ok(found)
}

/// What a home keeps, as it was last saved: by its files, where those are the ones that count. An
/// error where some can't be read: that isn't that there are none.
pub fn saved(home: &Path) -> Result<Vec<Contents>, sqlite::Error> {
    let kept = Database::saved(home, |tables| {
        if counted(tables)? {
            return Ok::<_, sqlite::Error>(None);
        }
        all_known(tables)?;
        tables.places()?.iter().filter_map(|place| tables.all(&place.id).transpose()).collect::<Result<Vec<_>, _>>().map(Some)
    })?;
    Ok(kept.flatten().map_or_else(|| found(home), Ok)?)
}

/// This version stays: from now on only the database counts.
pub fn settle(home: &Path, now_ms: i64, _: &TakenIn) -> Result<(), sqlite::Error> {
    if tried(home)? {
        Database::of(home).write(|tables| tables.put_state(FILES, TAKEN))?;
    }
    cleared(home, now_ms).map(drop)
}

/// Whether the files that no longer count are in the trash, but for those that can't go there yet
/// (`LEFT`).
fn cleared(home: &Path, now_ms: i64) -> Result<bool, sqlite::Error> {
    let database = Database::of(home);
    if database.read(|tables| tables.state(FILES))?.as_deref() == Some(AWAY) {
        return Ok(true);
    }
    let left = match put_away(home, now_ms) {
        Ok(left) => left,
        Err(error) => {
            say(format!("The older files of the wake-ups couldn't go to the trash yet: {error}"));
            return Ok(false);
        }
    };
    database.write(|tables| {
        // (Also those cancelled meanwhile.)
        change(tables, LEFT, |now| now.extend(left))?;
        tables.put_state(FILES, AWAY)
    })?;
    Ok(true)
}

/// Whether the files may still be the ones that count.
pub fn tried(home: &Path) -> Result<bool, sqlite::Error> {
    Database::of(home).read(counted)
}

fn counted(tables: &Tables<'_>) -> Result<bool, sqlite::Error> {
    Ok(!matches!(tables.state(FILES)?.as_deref(), Some(TAKEN | AWAY)))
}

/// The conversation `id` isn't archived any more: nor is it in the files, while those count or
/// couldn't be read yet.
pub(super) fn let_go(tables: &Tables<'_>, home: &Path, id: &str) -> Result<(), sqlite::Error> {
    let paused = home.join("wakes").join(id).join("paused");
    if (counted(tables)? || listed_in(tables, UNREAD)?.contains(id)) && Path::new(id).file_name() == Some(id.as_ref())
        && files::read(&paused)?.is_some_and(|hold| matches!(hold.trim_ascii(), b"archived" | b""))
    {
        files::remove_file_synced(&paused)?;
    }
    Ok(())
}

/// An error until they were taken in: nothing is known of them, which isn't that there are none.
pub fn known(tables: &Tables<'_>) -> Result<(), sqlite::Error> {
    if tables.state(FILES)?.is_none() { Err(not_read()) } else { Ok(()) }
}

/// The same for those of the bot or conversation `id`.
pub fn known_of(tables: &Tables<'_>, id: &str) -> Result<(), sqlite::Error> {
    known(tables)?;
    let unread = listed_in(tables, UNREAD)?;
    let root = ROOTS[usize::from(id.starts_with("ses_"))].0;
    if unread.contains(id) || unread.contains(&whole(root)) { Err(not_read()) } else { Ok(()) }
}

/// The same for whose a bot's conversation is: an error while the bots can't be listed.
pub fn bots_known(tables: &Tables<'_>) -> Result<(), sqlite::Error> {
    known(tables)?;
    if listed_in(tables, UNREAD)?.contains(&whole(ROOTS[0].0)) { Err(not_read()) } else { Ok(()) }
}

/// The same for everyone's.
pub fn all_known(tables: &Tables<'_>) -> Result<(), sqlite::Error> {
    known(tables)?;
    if listed_in(tables, UNREAD)?.is_empty() { Ok(()) } else { Err(not_read()) }
}

fn not_read() -> sqlite::Error {
    io::Error::other("the files of the version before can't be read yet. That's tried again by itself.").into()
}

/// What folders brought with them (`Contents::carried`): a bot's as it was just made or put back from
/// the trash, or an older home's that was moved here. And what couldn't be read before. `leaves`: a bot
/// not looked at now. False where some couldn't be taken in yet.
pub fn take_carried(home: &Path, leaves: impl Fn(&str) -> bool) -> Result<bool, sqlite::Error> {
    // (On trial, those of a bot made meanwhile are shown, and stay for the version before.)
    let stay = tried(home)?;
    let away = stay || cleared(home, crate::now_ms())?;
    let database = Database::of(home);
    let (mut held, left) = database.read(|tables| Ok::<_, sqlite::Error>((listed_in(tables, UNREAD)?, listed_in(tables, LEFT)?)))?;
    let mut all = away;
    for (root, bot) in ROOTS {
        let folder = home.join(root);
        let ids = match listed(&folder) {
            Ok(ids) => ids,
            Err(error) => {
                say_unread(&whole(root), &error);
                all = false;
                if !held.contains(&whole(root)) {
                    database.write(|tables| change(tables, UNREAD, |unread| { unread.insert(whole(root)); }))?;
                }
                continue;
            }
        };
        if held.contains(&whole(root)) {
            // From now on each is on its own.
            held = database.write(|tables| {
                let left = listed_in(tables, LEFT)?;
                change(tables, UNREAD, |unread| {
                    unread.remove(&whole(root));
                    unread.extend(ids.iter().filter(|id| !left.contains(*id) && (!bot || brings(&folder.join(id)))).cloned());
                })?;
                listed_in(tables, UNREAD)
            })?;
        }
        let its = |id: &str| !id.ends_with('/') && id.starts_with("ses_") != bot;
        let gone = |id: &String| its(id) && !ids.contains(id);
        if held.iter().chain(&left).any(gone) {
            database.write(|tables| {
                change(tables, UNREAD, |unread| unread.retain(|id| !gone(id)))?;
                change(tables, LEFT, |left| left.retain(|id| !gone(id)))
            })?;
        }
        for id in ids {
            let from = folder.join(&id);
            if left.contains(&id) {
                if !stay && !database.read(|tables| tables.place(&id))?.is_some_and(|place| place.moving()) {
                    let there = set_aside(home, &from, &id, bot).is_err();
                    all &= !there;
                    if !there {
                        database.write(|tables| change(tables, LEFT, |left| { left.remove(&id); }))?;
                    }
                }
                continue;
            }
            let held = held.contains(&id);
            // (Until the files that were taken in are away, others there may be theirs.)
            let brought = away && if bot { brings(&from) } else { !stay && id.starts_with("ses_") };
            if !held && !brought {
                continue;
            }
            if bot && leaves(&id) {
                all &= !held;
                continue;
            }
            if let Err(error) = take_one(home, &from, &id, Taking { bot, stay, held }) {
                say_unread(&id, &error.into());
                all = false;
                if !held {
                    database.write(|tables| change(tables, UNREAD, |unread| { unread.insert(id); }))?;
                }
            }
        }
    }
    Ok(all)
}

/// Takes in what the folder of the bot `id` brought, before anything else is kept for it: an error
/// where that can't be yet.
pub fn take_brought(home: &Path, id: &str) -> Result<(), sqlite::Error> {
    let (database, folder) = (Database::of(home), home.join("bots").join(id));
    // (What's `left` counts no more.)
    let there = || database.read(|tables| Ok::<_, sqlite::Error>(tables.place(id)?.is_some() || listed_in(tables, LEFT)?.contains(id)));
    if there()? || !brings(&folder) {
        return Ok(());
    }
    take_carried(home, |other| other != id)?;
    // (On trial they stay where they are, for the version before.)
    let read = || database.read(|tables| Ok::<_, sqlite::Error>(counted(tables)? && known_of(tables, id).is_ok()));
    if there()? || !brings(&folder) || read()? {
        return Ok(());
    }
    Err(not_read())
}

/// (What can't be looked at may be some.)
fn brings(folder: &Path) -> bool {
    [CARRIED].iter().chain(&OF_A_BOT).any(|part| !matches!(present(fs::symlink_metadata(folder.join(part))), Ok(None)))
}

#[derive(Clone, Copy)]
struct Taking {
    bot: bool,
    /// The files stay, for the version before.
    stay: bool,
    /// They couldn't be read before.
    held: bool,
}

fn take_one(home: &Path, folder: &Path, id: &str, how: Taking) -> Result<(), sqlite::Error> {
    let database = Database::of(home);
    // (One that has a place already: left by a move that was given up as Kuvo ended.)
    let mut place = database.read(|tables| tables.place(id))?;
    let mut keep = how.held || place.is_some();
    if how.held || place.is_none() {
        let found = match Contents::saved_in(folder, id) {
            Ok(Some(all)) => Found { all: Some(all), ..Found::default() },
            Ok(None) => look(folder, id, how.bot)?,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => Found { damaged: vec![CARRIED.into()], ..Found::default() },
            Err(error) => return Err(error.into()),
        };
        found.say_damaged(id);
        keep |= !found.damaged.is_empty();
        if how.held || found.all.is_some() {
            place = database.write(|tables| {
                let place = tables.place(id)?;
                // (Another may have taken them in meanwhile, and their files with them; or they were
                // cancelled.)
                let waits = !how.held || listed_in(tables, UNREAD)?.contains(id);
                match (&place, &found.all) {
                    (None, Some(all)) if waits => tables.put_all(all)?,
                    // (Set since, while these couldn't be read: they're all its own.)
                    (Some(place), Some(all)) if waits && how.held => add(tables, place, all)?,
                    _ => {}
                }
                superseded(tables, id)?;
                Ok::<_, sqlite::Error>(place)
            })?;
        }
    }
    if how.stay || place.is_some_and(|place| place.moving()) {
        return Ok(());
    }
    let gone = match (keep, how.bot) {
        (true, bot) => set_aside(home, folder, id, bot),
        (false, true) => Contents::leave(folder),
        (false, false) => files::remove_tree_synced(folder),
    };
    if let Err(error) = gone {
        say(format!("The older files of the wake-ups of {id} couldn't go to the trash yet: {error}"));
        database.write(|tables| change(tables, LEFT, |left| { left.insert(id.to_owned()); }))?;
    }
    Ok(())
}

/// What `all` has that `place` doesn't.
fn add(tables: &Tables<'_>, place: &Place, all: &Contents) -> Result<(), sqlite::Error> {
    let id = &all.place.id;
    if place.hold.is_none() && all.place.hold.is_some() {
        tables.put_place(&Place { hold: all.place.hold.clone(), ..place.clone() })?;
    }
    let mut there = BTreeSet::new();
    for letters in all.wakes.iter().map(|wake| &wake.letters).chain(all.watches.iter().map(|watch| &watch.letters)).chain(all.sent.iter().map(|sent| &sent.letters)) {
        if tables.named(id, letters)? {
            there.insert(letters);
        }
    }
    all.wakes.iter().filter(|wake| !there.contains(&wake.letters)).try_for_each(|wake| tables.put_wake(id, wake))?;
    all.watches.iter().filter(|watch| !there.contains(&watch.letters)).try_for_each(|watch| tables.put_watch(id, watch))?;
    all.sent.iter().filter(|sent| !there.contains(&sent.letters)).try_for_each(|sent| tables.put_sent(id, sent))
}

/// The files `folder` has of them go to the trash as they are.
fn set_aside(home: &Path, folder: &Path, id: &str, bot: bool) -> io::Result<()> {
    let trash = (crate::now_ms()..).map(|at| trash(home, at)).find(|trash| fs::symlink_metadata(trash).is_err()).expect("a time without any");
    if !bot {
        return away(folder, &trash.join("wakes").join(id));
    }
    [CARRIED].iter().chain(&OF_A_BOT).try_for_each(|part| match present(fs::symlink_metadata(folder.join(part)))? {
        Some(_) => away(&folder.join(part), &trash.join("bots").join(id).join(part)),
        None => Ok(()),
    })
}

fn trash(home: &Path, at: i64) -> PathBuf {
    home.join("trash").join(format!("wakes-{at}"))
}

fn away(from: &Path, to: &Path) -> io::Result<()> {
    files::create_private_dirs(files::parent(to)?)?;
    files::replace_synced(from, to).inspect_err(|_| {
        // (It's tried again and again: no empty folder stays of each time.)
        for folder in to.ancestors().skip(1).take_while(|folder| !folder.ends_with("trash")) {
            if fs::remove_dir(folder).is_err() {
                break;
            }
        }
    })
}

pub(super) fn remove(folder: &Path) -> io::Result<()> {
    OF_A_BOT.iter().try_for_each(|part| {
        let part = folder.join(part);
        match kind(&part)? {
            Some(kind) if kind.is_dir() => files::remove_tree_synced(&part),
            Some(_) => files::remove_file_synced(&part),
            None => Ok(()),
        }
    })
}

fn put_away(home: &Path, now_ms: i64) -> io::Result<BTreeSet<String>> {
    let trash = trash(home, now_ms);
    let mut stuck = BTreeSet::new();
    let (taken, unread, left) = Database::of(home)
        .read(|tables| Ok::<_, sqlite::Error>((tables.places()?, listed_in(tables, UNREAD)?, listed_in(tables, LEFT)?)))?;
    for (root, bot) in ROOTS {
        if unread.contains(&whole(root)) {
            continue;
        }
        for id in listed(&home.join(root))? {
            // (A bot that came since brings its own: `take_carried`.)
            if unread.contains(&id) || bot && !left.contains(&id) && !taken.iter().any(|place| place.id == id) {
                continue;
            }
            let (folder, to) = (home.join(root).join(&id), trash.join(root).join(&id));
            let went = if bot {
                OF_A_BOT.iter().filter(|part| fs::symlink_metadata(folder.join(part)).is_ok())
                    .try_for_each(|part| away(&folder.join(part), &to.join(part)))
            } else {
                away(&folder, &to)
            };
            if let Err(error) = went {
                say(format!("The older files of the wake-ups of {id} couldn't go to the trash yet: {error}"));
                stuck.insert(id);
            }
        }
    }
    Ok(stuck)
}

/// What's at `path`, links followed; none where nothing is.
fn kind(path: &Path) -> io::Result<Option<fs::FileType>> {
    present(fs::metadata(path)).map(|found| found.map(|found| found.file_type()))
}

/// (A path through what isn't a folder leads to nothing either.)
pub(super) fn present<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The folders of a folder, dot-files left out, sorted, with those that can't be looked at.
fn listed(folder: &Path) -> io::Result<Vec<String>> {
    let mut folders = names(folder)?;
    folders.retain(|name| kind(&folder.join(name)).map_or(true, |kind| kind.is_some_and(|kind| kind.is_dir())));
    Ok(folders)
}

/// A folder's entries, dot-files left out, sorted; none where there's no such folder.
pub(super) fn names(folder: &Path) -> io::Result<Vec<String>> {
    if !kind(folder)?.is_some_and(|kind| kind.is_dir()) {
        return Ok(Vec::new());
    }
    let mut names: Vec<_> = files::list_checked(folder)?
        .into_iter().map(|name| name.to_string_lossy().into_owned()).filter(|name| !name.starts_with('.')).collect();
    names.sort();
    Ok(names)
}

/// A file's text without the line ends at its end; none for one that isn't there or is empty.
pub(super) fn text(file: &Path) -> io::Result<Option<String>> {
    if !kind(file)?.is_some_and(|kind| kind.is_file()) {
        return Ok(None);
    }
    let text = fs::read(file).map(|bytes| String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']).to_owned())?;
    Ok(Some(text).filter(|text| !text.is_empty()))
}

pub(super) fn written(file: &Path) -> i64 {
    fs::metadata(file).and_then(|file| file.modified()).ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .and_then(|at| i64::try_from(at.as_millis()).ok())
        .unwrap_or_default()
}

pub(super) fn letters(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// When a wake-up's name says it's due (s; a fraction counts as the second it's in), its letters
/// and its repeat.
pub(super) fn parsed(name: &str) -> Option<(i64, &str, Option<&str>)> {
    let mut parts = name.splitn(3, '-');
    let due: f64 = parts.next()?.parse().ok()?;
    (due.is_finite() && due >= 0.0).then(|| (due as i64, parts.next().unwrap_or_default(), parts.next().filter(|repeat| !repeat.is_empty())))
}

/// All a bot's or a conversation's folder has of them; none where it has nothing to keep.
pub fn read(folder: &Path, id: &str, bot: bool) -> io::Result<Option<Contents>> {
    look(folder, id, bot).map(|found| found.all)
}

/// One that can't be understood, by the letters it's known by.
fn unclear(kind: &str, key: &str) -> String {
    if letters(key) { format!("{kind} {key}") } else { format!("a {kind} without its letters") }
}

fn look(folder: &Path, id: &str, bot: bool) -> io::Result<Found> {
    let hold = files::read(&folder.join("paused"))?.map(|hold| String::from_utf8_lossy(&hold).trim().to_owned());
    // (A conversation held before it had any, as while it moves, has no `session` there yet.)
    let session = text(&folder.join("session"))?.map(|session| session.trim().to_owned())
        .or_else(|| (hold.is_some() && id.starts_with("ses_")).then(|| id.to_owned()));
    if !bot && session.is_none() {
        return Ok(Found::default());
    }
    let to = session.clone().unwrap_or_default();
    let retry = text(&folder.join(".retry"))?.unwrap_or_default();
    let mut retry = retry.split_whitespace().map_while(|number| number.parse().ok());
    let place = Place {
        id: id.to_owned(),
        session: session.filter(|_| !bot),
        directory: if bot { String::new() } else { text(&folder.join("directory"))?.unwrap_or_default() },
        hold,
        retry: retry.next().map(|at| (at, retry.next().unwrap_or(30))),
    };
    let mut all = Contents { place, sent: from_betas::sent(folder, &to)?, ..Contents::default() };
    let (mut known, mut damaged) = (BTreeSet::new(), Vec::new());
    for root in from_betas::roots(folder)? {
        // (A sandbox wrote the others: only real folders and plain files of those.)
        let stage = root != folder;
        let [wakes, watches, summaries] = ["wakes", "watches", "summaries"].map(|part| root.join(part));
        let is_there = |part: &Path| if stage { from_betas::real_folder(part) } else { Ok(true) };
        let read = |file: &Path| if stage { from_betas::plain_text(file) } else { text(file) };
        for name in if is_there(&wakes)? { names(&wakes)? } else { Vec::new() } {
            let file = wakes.join(&name);
            let key = parsed(&name).map_or("", |parsed| parsed.1);
            if letters(key) && (known.contains(key) || from_betas::cancelled(folder, key)?) {
                continue;
            }
            let whole = if stage { from_betas::plain(&file)? && letters(key) && from_betas::plain_name(&name) } else { kind(&file)?.is_some_and(|kind| kind.is_file()) };
            if !whole || parsed(&name).is_none() {
                damaged.push(unclear("wake-up", key));
                continue;
            }
            // (One without letters of its own gets some. It keeps its name, by which it's delivered.)
            let key = if letters(key) { key.to_owned() } else { format!("Old{}", known.len()) };
            let Some(name) = from_betas::still_due(folder, &name, &key)? else { continue };
            let Some((due, _, repeat)) = parsed(&name) else {
                damaged.push(unclear("wake-up", &key));
                continue;
            };
            all.wakes.push(Wake {
                due: (repeat != Some(BACK) || due != WHEN_BACK).then_some(due),
                repeat: repeat.map(str::to_owned),
                note: read(&file)?.unwrap_or_default(),
                summary: match is_there(&summaries)? {
                    true if stage => from_betas::staged_summary(&summaries.join(&key))?,
                    true => text(&summaries.join(&key))?,
                    false => None,
                },
                made: written(&file),
                sending: text(&folder.join(".delivering").join(&name))?,
                letters: key.clone(),
                name,
            });
            known.insert(key);
        }
        for key in if is_there(&watches)? { names(&watches)? } else { Vec::new() } {
            if known.contains(&key) || letters(&key) && from_betas::cancelled(folder, &key)? {
                continue;
            }
            let folder = watches.join(&key);
            let found = match letters(&key) {
                true if stage => from_betas::staged_watch(&folder, &key)?,
                true if kind(&folder)?.is_some_and(|kind| kind.is_dir()) => watch(&folder, &key)?,
                _ => None,
            };
            let Some(watch) = found else {
                damaged.push(unclear("watch", &key));
                continue;
            };
            all.watches.push(watch);
            known.insert(key);
        }
    }
    all.wakes.sort_by(|a, b| (a.due.is_none(), a.due, &a.name).cmp(&(b.due.is_none(), b.due, &b.name)));
    // (A conversation that has none needs no word on being archived: its first one asks.)
    let held = all.place.hold.as_deref().is_some_and(|hold| bot || !["archived", ""].contains(&hold));
    let empty = all.wakes.is_empty() && all.watches.is_empty() && all.sent.is_empty() && !held;
    Ok(Found { all: (!empty).then_some(all), damaged })
}

fn watch(folder: &Path, key: &str) -> io::Result<Option<Watch>> {
    let field = |name: &str| text(&folder.join(name));
    let number = |name: &str| Ok::<_, io::Error>(field(name)?.and_then(|text| text.trim().parse::<i64>().ok()));
    let (Some(every), Some(check)) = (field("every")?, field("check")?) else { return Ok(None) };
    let (mut next, mut seen) = (number("next")?.unwrap_or_default(), number("seen")?);
    let alert = match (from_betas::alert(folder)?, field("pending")?, field("message")?) {
        (Some((alert, after)), ..) => {
            next = after;
            Some(alert)
        }
        (None, Some(sum), Some(message)) => Some(Alert { id: format!("legacy-{next}"), sum, message, observation: None, sending: None }),
        (None, None, None) => None,
        // (Half written: its check runs again at once.)
        _ => {
            (next, seen) = (0, None);
            None
        }
    };
    Ok(Some(Watch {
        letters: key.to_owned(), every: every.trim().to_owned(), check, note: field("note")?.unwrap_or_default(), summary: field("summary")?, next,
        reading: Reading {
            last: field("last")?, previous: field("previous")?, streak: number("streak")?.unwrap_or_default(), seen,
            paused: field("paused")?, alert, ..Reading::default()
        },
    }))
}
