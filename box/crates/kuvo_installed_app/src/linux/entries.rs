//! What the desktop knows of the app: its menu entry, which also opens `kuvo-code://` links, its
//! picture, and the `kuvo` command. All of them name the launcher, never a version.

use std::{
    fs, io,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    process::{Command as Run, Stdio},
};

use super::install::write_in_place;
use crate::{APP_ID, App, NAME};

/// Where they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entries {
    /// The account's data folder (`$XDG_DATA_HOME`, or `~/.local/share`).
    data: PathBuf,
    /// The account's programs (`~/.local/bin`).
    bin: PathBuf,
}

/// The `kuvo` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// It opens the app.
    Ours(PathBuf),
    /// Another program is there by that name, and stays.
    Another(PathBuf),
}

impl Entries {
    /// `data`: what `$XDG_DATA_HOME` says, which counts only as a full path.
    pub fn new(home: &Path, data: Option<&Path>) -> Self {
        Self {
            data: data.filter(|data| data.is_absolute()).map_or_else(|| home.join(".local/share"), Path::to_owned),
            bin: home.join(".local/bin"),
        }
    }

    /// The same under another data folder, where that's a full path.
    pub(super) fn under(&self, data: &Path) -> Self {
        Self { data: if data.is_absolute() { data.to_owned() } else { self.data.clone() }, bin: self.bin.clone() }
    }

    /// The data folder they're under, as the app notes it.
    pub fn data(&self) -> &Path {
        &self.data
    }

    pub fn menu(&self) -> PathBuf {
        self.data.join("applications").join(format!("{APP_ID}.desktop"))
    }

    pub fn picture(&self) -> PathBuf {
        self.data.join("icons/hicolor/512x512/apps").join(format!("{APP_ID}.png"))
    }

    pub fn command(&self) -> PathBuf {
        self.bin.join("kuvo")
    }

    /// Whether the `kuvo` command opens `app`.
    fn opens(&self, app: &App) -> bool {
        let here = |program: &Path| program.parent().and_then(|folder| folder.canonicalize().ok());
        // COMPAT(2027-03-11): (An older install wrote the home folder as the account has it, maybe through a link.)
        // Goes when all supported peers, clients and rollback releases use the replacement.
        fs::read_link(self.command()).is_ok_and(|program| {
            program == app.launcher() || program.is_absolute() && program.file_name() == app.launcher().file_name() && here(&program).is_some_and(|folder| Some(folder) == here(&app.launcher()))
        })
    }

    /// Takes the menu entry and its picture away, and tells the desktop.
    pub(super) fn forget_menu(&self) {
        for path in [self.menu(), self.picture()] {
            let _ = fs::remove_file(path);
        }
        self.refresh();
    }

    /// Writes them for `app`. Another program's `kuvo` stays, and the app is opened from its menu.
    pub(super) fn write(&self, app: &App, picture: &Path) -> io::Result<Command> {
        for folder in [Some(self.bin.as_path()), self.menu().parent(), self.picture().parent()].into_iter().flatten() {
            fs::create_dir_all(folder)?;
        }
        write_in_place(&self.picture(), &fs::read(picture)?, 0o644)?;
        write_in_place(&self.menu(), menu_entry(&app.launcher())?.as_bytes(), 0o644)?;
        let command = self.command();
        if self.opens(app) {
            return Ok(Command::Ours(command));
        }
        match std::os::unix::fs::symlink(app.launcher(), &command) {
            Ok(()) => Ok(Command::Ours(command)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(Command::Another(command)),
            Err(error) => Err(error),
        }
    }

    /// Takes them away; another program's `kuvo` stays. What couldn't be done, in words.
    pub(super) fn remove(&self, app: &App) -> Vec<String> {
        let mut problems = Vec::new();
        for path in [Some(self.menu()), Some(self.picture()), self.opens(app).then(|| self.command())].into_iter().flatten() {
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != io::ErrorKind::NotFound
            {
                problems.push(format!("{} stays: {error}", path.display()));
            }
        }
        problems
    }

    /// Tells the desktop what opens links now. (One without this tool reads the entries itself.)
    pub(super) fn refresh(&self) {
        let folder = self.data.join("applications");
        if folder.is_dir() {
            let _ = Run::new("update-desktop-database").arg(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

fn menu_entry(launcher: &Path) -> io::Result<String> {
    let exec = exec_path(launcher)?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName={NAME}\nExec={exec} %u\nIcon={APP_ID}\nTerminal=false\nCategories=Development;\nMimeType=x-scheme-handler/kuvo-code;\n"
    ))
}

/// A program's path as a menu entry's `Exec` says it: quoted only where it needs to be, as `xdg-open`
/// (where no desktop opens links itself) takes the quotes for part of the program's name.
fn exec_path(program: &Path) -> io::Result<String> {
    let path = std::str::from_utf8(program.as_os_str().as_bytes())
        .ok()
        .filter(|path| !path.contains(|each: char| each.is_control()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "your home folder’s name has characters a menu entry can’t hold"))?;
    if path.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_./+-".contains(&byte)) {
        return Ok(path.to_owned());
    }
    // (Escaped twice: once for `Exec`'s own quotes, once for a string in an entry.)
    let mut quoted = String::from("\"");
    for each in path.chars() {
        match each {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(each);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(each),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_quoted_only_where_an_entry_needs_it() {
        let exec = |path: &str| exec_path(Path::new(path)).unwrap();
        assert_eq!(exec("/home/sam/.local/share/kuvo/kuvo"), "/home/sam/.local/share/kuvo/kuvo");
        assert_eq!(exec("/home/sam li/kuvo"), "\"/home/sam li/kuvo\"");
        assert_eq!(exec(r#"/h/a"b$c`d%e\f/kuvo"#), r#""/h/a\\"b\\$c\\`d%%e\\\\f/kuvo""#);
        assert!(exec_path(Path::new("/home/sam\nExec=evil/kuvo")).is_err());
    }
}
