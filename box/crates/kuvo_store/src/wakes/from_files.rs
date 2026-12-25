//! Wake-ups and watches as they were kept before the database: a folder for each bot and
//! conversation, a file for each wake-up (named for when it's due, its letters and its repeat), a
//! folder for each watch. 0.7.2 and the betas of 0.8.0 kept them so.
//!
//! They're taken in as Kuvo starts. Until its version is confirmed the files stay as they are, for
//! the version it may go back to, and each start takes them in afresh; then they go to the trash.
//!
//! COMPAT(2027-06-25): Goes when no version before 0.8.0 is updated from, moved from or restored.

use std::{collections::BTreeSet, fs, io, path::Path, time::UNIX_EPOCH};

use super::{Alert, CARRIED, Contents, Database, Place, Reading, Wake, Watch, from_betas};
use crate::{at_computer::BACK, files, sqlite};
use kuvo_protocol::display_words::WHEN_BACK;

/// `state`'s record of the files: `TRIED` while they're the ones that count, `TAKEN` once they
/// aren't, `AWAY` once they're in the trash too.
const FILES: &str = "files";
const TRIED: &str = "tried";
const TAKEN: &str = "taken";
const AWAY: &str = "away";
/// How long what's in the trash stays there.
pub const TRASH: std::time::Duration = std::time::Duration::from_secs(30 * 86_400);
/// A bot's folder has other things too.
const OF_A_BOT: [&str; 11] =
    ["wakes", "watches", "summaries", "paused", ".retry", ".cancelled", ".occurrences", ".delivering", "inbox", ".taking", ".took"];

/// The files were taken in, by this process: they may be put away.
#[must_use]
pub struct TakenIn(());

/// Takes in the files of the home at `home`, all of them or none, unless they were before. They
/// count until `settle`.
pub fn take_in(home: &Path, now_ms: i64) -> Result<TakenIn, sqlite::Error> {
    if !tried(home)? {
        return Ok(TakenIn(()));
    }
    let mut found = Vec::new();
    for (root, bot) in [("bots", true), ("wakes", false)] {
        for id in listed(&home.join(root))? {
            found.extend(read(&home.join(root).join(&id), &id, bot)?);
        }
    }
    Database::of(home).write(|tables| {
        for place in tables.places()? {
            tables.remove_place(&place.id)?;
        }
        found.iter().try_for_each(|all| tables.put_all(all))?;
        tables.forget_sent(now_ms - TRASH.as_millis() as i64)?;
        tables.put_state(FILES, TRIED)
    })?;
    Ok(TakenIn(()))
}

/// This version stays: from now on only the database counts.
pub fn settle(home: &Path, now_ms: i64, _: &TakenIn) -> Result<(), sqlite::Error> {
    let database = Database::of(home);
    let state = database.read(|tables| tables.state(FILES))?;
    if state.as_deref() == Some(AWAY) {
        return Ok(());
    }
    database.write(|tables| tables.put_state(FILES, TAKEN))?;
    // (What can't go to the trash now goes at the next start.)
    match put_away(home, now_ms) {
        Ok(()) => database.write(|tables| tables.put_state(FILES, AWAY)),
        Err(error) => {
            eprintln!("The older files of the wake-ups couldn't go to the trash yet: {error}");
            Ok(())
        }
    }
}

/// Whether the files may still be the ones that count.
pub fn tried(home: &Path) -> Result<bool, sqlite::Error> {
    Ok(!matches!(Database::of(home).read(|tables| tables.state(FILES))?.as_deref(), Some(TAKEN | AWAY)))
}

/// What bots' folders brought with them (`Contents::carried`): one just made, or put back from the
/// trash. `leaves`: a bot whose folder isn't looked at now. Whether there was any.
pub fn take_carried(home: &Path, leaves: impl Fn(&str) -> bool) -> Result<bool, sqlite::Error> {
    let database = Database::of(home);
    if database.read(|tables| tables.state(FILES))?.as_deref() != Some(AWAY) {
        return Ok(false);
    }
    let mut any = false;
    for id in listed(&home.join("bots"))? {
        let folder = home.join("bots").join(&id);
        if ![CARRIED].iter().chain(&OF_A_BOT).any(|part| fs::symlink_metadata(folder.join(part)).is_ok()) || leaves(&id) {
            continue;
        }
        match database.read(|tables| tables.place(&id))? {
            Some(place) if place.moving() => continue,
            // (Left by a move that was given up as Kuvo ended.)
            Some(_) => {}
            None => {
                if let Some(all) = Contents::carried(&folder, &id)? {
                    database.write(|tables| tables.put_all(&all))?;
                }
            }
        }
        Contents::leave(&folder)?;
        any = true;
    }
    Ok(any)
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

fn put_away(home: &Path, now_ms: i64) -> io::Result<()> {
    let trash = home.join("trash").join(format!("wakes-{now_ms}"));
    let away = |from: &Path, to: &Path| {
        files::create_private_dirs(files::parent(to)?)?;
        files::replace_synced(from, to)
    };
    for id in listed(&home.join("bots"))? {
        let folder = home.join("bots").join(&id);
        for part in OF_A_BOT {
            if fs::symlink_metadata(folder.join(part)).is_ok() {
                away(&folder.join(part), &trash.join("bots").join(&id).join(part))?;
            }
        }
    }
    for id in listed(&home.join("wakes"))? {
        away(&home.join("wakes").join(&id), &trash.join("wakes").join(&id))?;
    }
    Ok(())
}

/// What's at `path`, links followed; none where nothing is.
fn kind(path: &Path) -> io::Result<Option<fs::FileType>> {
    present(fs::metadata(path)).map(|found| found.map(|found| found.file_type()))
}

/// (A path through what isn't a folder leads to nothing either.)
fn present<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The folders of a folder, dot-files left out, sorted.
fn listed(folder: &Path) -> io::Result<Vec<String>> {
    let mut folders = Vec::new();
    for name in names(folder)? {
        if kind(&folder.join(&name))?.is_some_and(|kind| kind.is_dir()) {
            folders.push(name);
        }
    }
    Ok(folders)
}

/// A folder's entries, dot-files left out, sorted; none where there's no such folder.
pub(super) fn names(folder: &Path) -> io::Result<Vec<String>> {
    if !kind(folder)?.is_some_and(|kind| kind.is_dir()) {
        return Ok(Vec::new());
    }
    let mut names: Vec<_> = files::list_checked(folder)?
        .into_iter().filter_map(|name| name.into_string().ok()).filter(|name| !name.starts_with('.')).collect();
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
    let session = text(&folder.join("session"))?.map(|session| session.trim().to_owned());
    if !bot && session.is_none() {
        return Ok(None);
    }
    let to = session.clone().unwrap_or_default();
    let hold = files::read(&folder.join("paused"))?.map(|hold| String::from_utf8_lossy(&hold).trim().to_owned());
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
    let mut known = BTreeSet::new();
    for root in from_betas::roots(folder) {
        for name in names(&root.join("wakes"))? {
            let file = root.join("wakes").join(&name);
            let Some((_, key, _)) = parsed(&name) else { continue };
            let stage = root != folder;
            if !kind(&file)?.is_some_and(|kind| kind.is_file()) || stage && !from_betas::plain(&file) || letters(key) && (known.contains(key) || from_betas::cancelled(folder, key)) {
                continue;
            }
            // (One without letters of its own gets some. It keeps its name, by which it's delivered.)
            let key = if letters(key) { key.to_owned() } else { format!("Old{}", known.len()) };
            let Some(name) = from_betas::still_due(folder, &name, &key)? else { continue };
            let Some((due, _, repeat)) = parsed(&name) else { continue };
            all.wakes.push(Wake {
                due: (repeat != Some(BACK) || due != WHEN_BACK).then_some(due),
                repeat: repeat.map(str::to_owned),
                note: text(&file)?.unwrap_or_default(),
                summary: if stage && !from_betas::plain(&root.join("summaries").join(&key)) { None } else { text(&root.join("summaries").join(&key))? },
                made: written(&file),
                sending: text(&folder.join(".delivering").join(&name))?,
                letters: key.clone(),
                name,
            });
            known.insert(key);
        }
        for key in listed(&root.join("watches"))? {
            if !letters(&key) || known.contains(&key) || from_betas::cancelled(folder, &key) {
                continue;
            }
            if let Some(watch) = watch(&root.join("watches").join(&key), &key)? {
                all.watches.push(watch);
                known.insert(key);
            }
        }
    }
    all.wakes.sort_by(|a, b| (a.due.is_none(), a.due, &a.name).cmp(&(b.due.is_none(), b.due, &b.name)));
    // (A conversation that has none needs no word on being archived: its first one asks.)
    let held = all.place.hold.as_deref().is_some_and(|hold| bot || !["archived", ""].contains(&hold));
    let empty = all.wakes.is_empty() && all.watches.is_empty() && all.sent.is_empty() && !held;
    Ok((!empty).then_some(all))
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
            paused: field("paused")?, alert,
        },
    }))
}
