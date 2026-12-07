//! What the app notes as it opens while a new version proves itself (`previous` is there), so the box
//! can tell a version that doesn't open from one that nobody opened. A few lines in the app's folder,
//! written before anything that could fail and without a box: a program that can't draw can still
//! write a line. The box alone reads them, decides, and takes them away.

use std::{
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{App, VERSIONS, version};

const OPENINGS: &str = "openings";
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

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

impl App {
    /// Where they are.
    pub fn openings_file(&self) -> PathBuf {
        self.folder.join(OPENINGS)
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
        assert_eq!(app.version_of(&app.program("0.8.1").unwrap()).as_deref(), Some("0.8.1"));
        assert_eq!(app.version_of(Path::new("/build/v_0.8.1/kuvo")), None);
    }
}
