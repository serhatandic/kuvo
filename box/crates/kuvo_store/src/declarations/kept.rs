//! Every kind of file Kuvo keeps in its home, and every table of its databases: how it grows, how
//! large one is and what ends it. A test build refuses to write a file, or open a database with a
//! table, that has no entry here, and one larger than its entry says; a scenario fails on a file
//! left without one. A released Kuvo refuses nothing: the size is what we hold ourselves to, never
//! a limit for the person. A list stays small as what's over leaves it, and what still runs, waits
//! or is wanted never goes to make room. `docs/architecture/kept-files.md` is written from this list.
//!
//! A list with an entry per conversation, message, item or day goes in a table, a row for each: a
//! file that holds one whole writes all of it at each change, and gets no entry.

use std::{
    io,
    path::{Path, PathBuf},
};

mod places;
pub use places::KEPT;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grows {
    /// It's written whole at each change: its own fields, or a list with a small limit.
    Whole,
    /// A new file for each thing, written once or by its own fields.
    Each,
    /// Lines are added to it, and it's begun again or folded at its largest.
    Lines,
    /// A database, a row for each thing.
    Rows(&'static [Table]),
    /// What another program writes, or files of the person's: no size of Kuvo's holds for it.
    Theirs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Table {
    pub name: &'static str,
    pub ends: &'static str,
}

pub const fn table(name: &'static str, ends: &'static str) -> Table {
    Table { name, ends }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Kept {
    /// Where in the home: `*` is a part of one name, `{a,b}` one of these, `**` any folders, and
    /// a `/` at the end everything in there.
    pub place: &'static str,
    pub grows: Grows,
    /// The most bytes one of them has.
    pub most: u64,
    pub ends: &'static str,
}

const KB: u64 = 1024;

const fn kept(place: &'static str, grows: Grows, most: u64, ends: &'static str) -> Kept {
    Kept { place, grows, most, ends }
}
const fn whole(place: &'static str, kb: u64, ends: &'static str) -> Kept {
    kept(place, Grows::Whole, kb * KB, ends)
}
const fn each(place: &'static str, kb: u64, ends: &'static str) -> Kept {
    kept(place, Grows::Each, kb * KB, ends)
}
const fn lines(place: &'static str, kb: u64, ends: &'static str) -> Kept {
    kept(place, Grows::Lines, kb * KB, ends)
}
const fn rows(place: &'static str, tables: &'static [Table], ends: &'static str) -> Kept {
    kept(place, Grows::Rows(tables), u64::MAX, ends)
}
const fn theirs(place: &'static str, ends: &'static str) -> Kept {
    kept(place, Grows::Theirs, u64::MAX, ends)
}

impl Kept {
    pub fn may_be_written_whole(&self) -> bool {
        !matches!(self.grows, Grows::Lines | Grows::Rows(_))
    }

    /// How exactly its place names a file: the letters that aren't a wildcard.
    fn exact(&self) -> usize {
        self.place.bytes().filter(|byte| *byte != b'*').count()
    }
}

/// The entry of a file, by its path in the home with `/` between names: the one that says it most
/// exactly.
pub fn of(file: &str) -> Option<&'static Kept> {
    // SQLite's own files beside a database are the database's.
    let named = ["-wal", "-shm", "-journal"].iter().find_map(|end| file.strip_suffix(end)).unwrap_or(file);
    let names: Vec<&str> = named.split('/').collect();
    KEPT.iter()
        .filter(|kept| {
            let place: Vec<&str> = kept.place.split('/').collect();
            within(&place, &names)
        })
        .max_by_key(|kept| kept.exact())
}

fn within(place: &[&str], names: &[&str]) -> bool {
    match place {
        [] => names.is_empty(),
        // (What's in a folder: something is.)
        [""] => !names.is_empty(),
        ["**", rest @ ..] => (0..=names.len()).any(|skip| within(rest, &names[skip..])),
        [first, rest @ ..] => names.split_first().is_some_and(|(name, names)| like(first, name) && within(rest, names)),
    }
}

/// Whether `name` is `wanted`, whose `*` is any letters and `{a,b}` one of these.
fn like(wanted: &str, name: &str) -> bool {
    let Some(at) = wanted.find(['*', '{']) else { return wanted == name };
    let Some(name) = name.strip_prefix(&wanted[..at]) else { return false };
    let rest = &wanted[at + 1..];
    if wanted[at..].starts_with('*') {
        return name.char_indices().map(|(at, _)| at).chain([name.len()]).any(|at| like(rest, &name[at..]));
    }
    rest.split_once('}').is_some_and(|(names, after)| names.split(',').any(|one| like(&format!("{one}{after}"), name)))
}

/// Where a Mac's move from 0.7.2 and a fresh start each put a home together.
const STAGES: &[&str] = &["updates/rehome/rust-stage", "updates/rehome/new-stage", "updates/rehome/staging/work"];

/// The home a file is in and its path there: the folder with the layout's version, or one of a
/// test's own that's laid out like a home. None: it's somewhere else, as a project's files are.
fn place(file: &Path) -> Option<(PathBuf, String, bool)> {
    // (What Kuvo marks in a repository's own folder goes with that, wherever it is.)
    if file.components().any(|name| name.as_os_str() == ".git") { return None; }
    let above = || file.ancestors().skip(1);
    let real = above().find(|folder| {
        let mark = folder.join(crate::layout::FILE);
        folder.file_name().is_some_and(|name| name == ".kuvo-code") || mark == file || mark.is_file()
    });
    if let Some(home) = real {
        let name = in_home(home, file)?;
        // (The move puts one together in here, piece by piece.)
        if let Some((made, inside)) = STAGES.iter().find_map(|stage| Some((stage, name.strip_prefix(stage)?.strip_prefix('/')?))) {
            return Some((home.join(made), inside.to_owned(), true));
        }
        // (Or in one being put together in a folder of it, to take its place.)
        return Some(match name.split_once('/') {
            Some((folder, inside)) if !top(folder) && of(inside).is_some() => (home.join(folder), inside.to_owned(), true),
            _ => (home.to_owned(), name, true),
        });
    }
    above().filter(|folder| folder.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".tmp"))).find_map(|made| {
        let name = in_home(made, file)?;
        // (Or it has the home in a folder, or is only its `run`.)
        if of(&name).is_none() {
            if let Some((folder, inside)) = name.split_once('/') && of(inside).is_some() {
                return Some((made.join(folder), inside.to_owned(), false));
            }
            if of(&format!("run/{name}")).is_some() {
                return Some((made.to_owned(), format!("run/{name}"), false));
            }
        }
        name.split('/').next().is_some_and(top).then(|| (made.to_owned(), name.clone(), false))
    })
}

fn top(folder: &str) -> bool {
    KEPT.iter().any(|kept| kept.place.split_once('/').is_some_and(|(top, _)| top == folder))
}

fn in_home(home: &Path, file: &Path) -> Option<String> {
    let names: Option<Vec<_>> = file.strip_prefix(home).ok()?.components().map(|name| name.as_os_str().to_str()).collect();
    names.map(|names| names.join("/"))
}

/// Called by each shared writer with how large the file becomes; none where a whole folder or a
/// file made elsewhere is put in its place. Only our own test builds refuse anything. A released
/// Kuvo writes whatever it's given, however large: it says so once in its log.
pub fn written(file: &Path, bytes: Option<u64>) -> io::Result<()> {
    #[cfg(debug_assertions)]
    if !as_released() {
        return refusals::written(file, bytes);
    }
    if let Some(bytes) = bytes {
        note_larger(file, bytes);
    }
    Ok(())
}

/// Called by each opener of a database once its tables are made. As with `written`, only a test
/// build refuses.
pub fn opened(file: &Path, db: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
    #[cfg(debug_assertions)]
    if !as_released() {
        return refusals::opened(file, db);
    }
    let _ = (file, db);
    Ok(())
}

/// A scenario has a debug build do as a released one here.
#[cfg(debug_assertions)]
fn as_released() -> bool {
    std::env::var_os("KUVO_TEST_KEPT").is_some_and(|kept| kept == "released")
}

/// Files this small aren't looked up: most writes are.
const SMALL: u64 = 64 * KB;

/// Says once in the log that a kind of file is larger than its entry says: the kind and the size,
/// never a name.
fn note_larger(file: &Path, bytes: u64) -> bool {
    static SAID: std::sync::Mutex<std::collections::BTreeSet<&str>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    if bytes <= SMALL {
        return false;
    }
    let larger = place(file).and_then(|(_, name, _)| of(&name)).filter(|kept| bytes > kept.most);
    let new = larger.is_some_and(|kept| SAID.lock().is_ok_and(|mut said| said.insert(kept.place)));
    if let Some(kept) = larger.filter(|_| new) {
        // (`eprintln!` panics where the log can't be written, as on a full disk.)
        let _ = io::Write::write_all(&mut io::stderr(), format!("Kuvo keeps more than it should: {} has {bytes} bytes.\n", kept.place).as_bytes());
    }
    new
}

/// What a test build refused, a line each, in the home.
pub const REFUSED: &str = "refused-writes.txt";

#[cfg(debug_assertions)]
mod refusals {
    use super::*;

    /// A scenario finds the refusal in the home; a test of its own stops at it.
    fn refuse(home: &Path, a_real_one: bool, why: String) -> io::Error {
        let why = format!("{why} (kuvo_store/src/declarations/kept/places.rs)");
        assert!(a_real_one, "{why}");
        eprintln!("{why}");
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(home.join(REFUSED))
            .and_then(|mut file| io::Write::write_all(&mut file, format!("{why}\n").as_bytes()));
        io::Error::other(why)
    }

    pub fn written(file: &Path, bytes: Option<u64>) -> io::Result<()> {
        let Some((home, name, real)) = place(file) else { return Ok(()) };
        match (of(&name), bytes) {
            // (A folder is known by what's in it.)
            (None, None) => Ok(()),
            (None, Some(_)) => Err(refuse(&home, real, format!("{name} has no entry in what Kuvo keeps"))),
            (Some(kept), Some(bytes)) if bytes > kept.most => {
                Err(refuse(&home, real, format!("{name} would be {bytes} bytes, more than the {} its entry says", kept.most)))
            }
            _ => Ok(()),
        }
    }

    pub fn opened(file: &Path, db: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
        let Some((home, name, real)) = place(file) else { return Ok(()) };
        let refused = |why| Err(rusqlite::Error::ToSqlConversionFailure(refuse(&home, real, why).into()));
        let Some(Kept { grows: Grows::Rows(tables), .. }) = of(&name) else {
            return refused(format!("{name} has no entry as a database in what Kuvo keeps"));
        };
        let mut made = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?;
        for table in made.query_map([], |row| row.get::<_, String>(0))? {
            let table = table?;
            if !tables.iter().any(|known| like(known.name, &table)) {
                return refused(format!("the table {table} of {name} has no entry in what Kuvo keeps"));
            }
        }
        Ok(())
    }
}

/// `docs/architecture/kept-files.md`, as this list says it.
pub fn page() -> String {
    let size = |bytes: u64| match bytes {
        u64::MAX => "—".to_owned(),
        bytes if bytes >= KB * KB => format!("{} MB", bytes / KB / KB),
        bytes => format!("{} KB", bytes / KB),
    };
    let mut page = "# What Kuvo keeps\n\nEvery kind of file in Kuvo’s home, how it grows, how large one gets and what ends it. \
        Written from `box/crates/kuvo_store/src/declarations/kept/places.rs` by `KUVO_WRITE_KEPT_PAGE=1 scripts/cargo-box.sh test -p kuvo_store --test kept the_page`: \
        change it there. `*` is a part of one name, `{a,b}` one of these, `**` any folders, and a `/` at the end everything in there. \
        What each file holds, and which versions read it, is in [Storage and message version inventory](stored-formats.md).\n\n\
        Our test builds refuse a file or a table that isn’t here, or one past its size. A released Kuvo never does: nothing fails, waits or is dropped for its size.\n\n\
        | Place | Written | Largest | What ends it |\n| --- | --- | --- | --- |\n".to_owned();
    for kept in KEPT {
        let written = match kept.grows {
            Grows::Whole => "whole",
            Grows::Each => "one each",
            Grows::Lines => "by lines",
            Grows::Rows(_) => "by rows",
            Grows::Theirs => "by others",
        };
        page += &format!("| `{}` | {written} | {} | {} |\n", kept.place, size(kept.most), kept.ends);
    }
    page += "\n## Tables\n\n| Database | Table | What ends a row |\n| --- | --- | --- |\n";
    for kept in KEPT {
        let Grows::Rows(tables) = kept.grows else { continue };
        for table in tables {
            page += &format!("| `{}` | `{}` | {} |\n", kept.place, table.name, table.ends);
        }
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_past_its_size_is_said_once_and_by_its_kind() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("run/background-commands/bg_mine.json");
        let most = of("run/background-commands/bg_mine.json").unwrap().most;
        assert!(!note_larger(&file, most));
        assert!(note_larger(&file, most + 1));
        assert!(!note_larger(&home.path().join("run/background-commands/bg_other.json"), most + 2));
    }
}
