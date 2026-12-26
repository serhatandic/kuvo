//! What the app says of itself to the updater, in two small files in its own folder. Nothing is between
//! them: a box that's restarting never makes a good app go back.
//!
//! - `open`: the app that's open, once its window is drawn. That's what proves a new version.
//! - `openings`: while a new version proves itself (`previous` is there), that a version began, ended or
//!   restarts. It tells one that doesn't open from one that nobody opened. Written before anything that
//!   could fail: a program that can't draw can still write a line. The updater reads them, decides, and
//!   takes them away; the launcher only reads them.

use std::{
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{App, VERSIONS, version, versions};

const OPENINGS: &str = "openings";
const OPEN: &str = "open";
/// The most that's read of them: they're a few lines.
const MOST: u64 = 64 * 1024;

/// One of the notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// A version's program began, as process `id`, at `at` (ms since 1970).
    Began { version: String, id: u32, at: u64 },
    /// It ended as it should: closed by a person, or by what asked it to.
    Ended { id: u32 },
    /// The app that was open went, to come back as the new version.
    Restarts { at: u64 },
}

impl Note {
    fn line(&self) -> String {
        match self {
            Self::Began { version, id, at } => format!("began {version} {id} {at}\n"),
            Self::Ended { id } => format!("ended {id}\n"),
            Self::Restarts { at } => format!("restarts {at}\n"),
        }
    }

    fn read(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split(' ').collect();
        match words[..] {
            ["began", version, id, at] if version::valid(version) => Some(Self::Began { version: version.into(), id: id.parse().ok()?, at: at.parse().ok()? }),
            ["ended", id] => Some(Self::Ended { id: id.parse().ok()? }),
            ["restarts", at] => Some(Self::Restarts { at: at.parse().ok()? }),
            _ => None,
        }
    }
}

pub(crate) fn now() -> u64 {
    // The installed app is independent of kuvo_store.
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

impl App {
    /// Where they are.
    pub fn openings_file(&self) -> PathBuf {
        self.folder.join(OPENINGS)
    }

    /// Where the app that's open says so.
    pub fn open_file(&self) -> PathBuf {
        self.folder.join(OPEN)
    }

    /// Process `id`, of `version`, is open: its window is drawn.
    pub fn note_open(&self, version: &str, id: u32) -> io::Result<()> {
        let new = self.folder.join(format!("{OPEN}.{id}"));
        fs::write(&new, format!("{version} {id}\n"))?;
        versions::patiently(|| fs::rename(&new, self.open_file())).inspect_err(|_| drop(fs::remove_file(&new)))
    }

    /// The app that said last that it's open: its version and process, which may be gone by now.
    pub fn open(&self) -> Option<(String, u32)> {
        let text = fs::read_to_string(self.open_file()).ok()?;
        let (version, id) = text.trim().split_once(' ')?;
        Some((version::valid(version).then(|| version.to_owned())?, id.parse().ok()?))
    }

    /// The version `program` is, where it's one of this app's.
    pub fn version_of(&self, program: &Path) -> Option<String> {
        let name = program.parent()?.file_name()?.to_str()?;
        let version = name.strip_prefix("v_")?;
        (program.parent()?.parent()?.file_name()?.eq_ignore_ascii_case(VERSIONS) && version::valid(version)).then(|| version.to_owned())
    }

    /// This process begins as `version`. Noted only while a version proves itself.
    pub fn note_began(&self, version: &str) -> io::Result<()> {
        self.note(&Note::Began { version: version.to_owned(), id: std::process::id(), at: now() })
    }

    /// This process ends as it should.
    pub fn note_ended(&self) -> io::Result<()> {
        self.note(&Note::Ended { id: std::process::id() })
    }

    /// The open app goes now, to come back as the version that's selected.
    pub fn note_restarts(&self) -> io::Result<()> {
        self.note(&Note::Restarts { at: now() })
    }

    fn note(&self, note: &Note) -> io::Result<()> {
        if self.previous().is_none() {
            return Ok(());
        }
        fs::File::options().create(true).append(true).open(self.openings_file())?.write_all(note.line().as_bytes())
    }

    /// The notes, in their order. (A line that can't be read is none.)
    pub fn openings(&self) -> Vec<Note> {
        use std::io::Read as _;
        let mut text = String::new();
        let read = fs::File::open(self.openings_file()).and_then(|file| file.take(MOST).read_to_string(&mut text));
        if read.is_err() {
            return Vec::new();
        }
        text.lines().filter_map(Note::read).collect()
    }

    /// Whether the version that proves itself ended twice without having opened. The launcher opens the one
    /// before it then, also where no updater runs that would go back.
    pub(crate) fn crashes(&self) -> bool {
        let (Some(current), Some(_)) = (self.current(), self.previous()) else { return false };
        if self.open().is_some_and(|(version, _)| version == current) {
            return false;
        }
        let notes = self.openings();
        let gone = |note: &Note| matches!(note, Note::Began { version, id, .. } if *version == current && !notes.contains(&Note::Ended { id: *id }) && !self.runs(*id));
        notes.iter().filter(|note| gone(note)).count() >= 2
    }

    /// Whether the app that began last ended as it should, where it began at `since` (ms since 1970) or later:
    /// a person closed it.
    pub(crate) fn closed_since(&self, since: u64) -> bool {
        let notes = self.openings();
        let last = notes.iter().rev().find_map(|note| match note {
            Note::Began { id, at, .. } if *at >= since => Some(*id),
            _ => None,
        });
        last.is_some_and(|id| notes.contains(&Note::Ended { id }))
    }

    #[cfg(windows)]
    fn runs(&self, id: u32) -> bool {
        self.running().is_ok_and(|running| running.contains(&id))
    }

    #[cfg(unix)]
    fn runs(&self, id: u32) -> bool {
        // SAFETY: signal 0 only asks whether the process is there.
        libc::pid_t::try_from(id).is_ok_and(|id| id > 0 && unsafe { libc::kill(id, 0) } == 0)
    }

    /// Takes them away, once it's decided.
    pub fn forget_openings(&self) -> io::Result<()> {
        match fs::remove_file(self.openings_file()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PROGRAM;

    #[test]
    fn an_opening_is_noted_only_while_a_version_proves_itself() {
        let folder = tempfile::tempdir().unwrap();
        let app = App::at(folder.path().join("kuvo"));
        for version in ["0.8.0", "0.8.1"] {
            fs::create_dir_all(app.version_folder(version)).unwrap();
            fs::write(app.version_folder(version).join(PROGRAM), "").unwrap();
        }
        app.select("0.8.0", None).unwrap();
        app.note_began("0.8.0").unwrap();
        assert_eq!(app.openings(), [], "nothing proves itself");
        app.select("0.8.1", Some("0.8.0")).unwrap();
        app.note_restarts().unwrap();
        app.note_began("0.8.1").unwrap();
        app.note_ended().unwrap();
        let id = std::process::id();
        assert!(matches!(&app.openings()[..], [Note::Restarts { .. }, Note::Began { version, id: began, .. }, Note::Ended { id: ended }] if version == "0.8.1" && *began == id && *ended == id));
        fs::write(app.openings_file(), "began ../evil 1 2\nbegan 0.8.1 x 2\n\nended\nended 7\n").unwrap();
        assert_eq!(app.openings(), [Note::Ended { id: 7 }]);
        app.forget_openings().unwrap();
        app.forget_openings().unwrap();
        assert_eq!(app.openings(), []);
        assert_eq!(app.open(), None);
        app.note_open("0.8.1", 7).unwrap();
        app.note_open("0.8.1", 8).unwrap();
        assert_eq!(app.open(), Some(("0.8.1".into(), 8)));
        fs::write(app.open_file(), "../evil 7\n").unwrap();
        assert_eq!(app.open(), None);
        assert_eq!(app.version_of(&app.program("0.8.1").unwrap()).as_deref(), Some("0.8.1"));
        assert_eq!(app.version_of(Path::new("/build/v_0.8.1/kuvo")), None);
    }
}
