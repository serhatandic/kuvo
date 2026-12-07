//! General's "Open code and text in": the editors people use for code that are on this computer,
//! and opening a file of this computer in the one picked (else in the system's text editor: the
//! Mac's default one, Notepad on Windows). Only a file on this computer opens: Files leaves the
//! button out for another computer's.

use std::path::Path;

use gpui::App;
use gpui::AppContext as _;

/// Editors people use for code, by bundle identifier, as General offers them when they're here
/// (as 0.7 did).
pub const KNOWN: &[&str] = &[
    "com.microsoft.VSCode",
    "com.todesktop.230313mzl4w4u92",
    "com.exafunction.windsurf",
    "dev.zed.Zed",
    "com.apple.dt.Xcode",
    "com.sublimetext.4",
    "com.panic.Nova",
    "com.barebones.bbedit",
    "com.jetbrains.intellij",
    "com.jetbrains.WebStorm",
    "com.jetbrains.pycharm",
    "com.vscodium",
    "com.apple.TextEdit",
];

/// An editor on this Mac: its bundle identifier and its name, as its app is named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editor {
    pub id: String,
    pub name: String,
}

/// The known editors on this computer, in [`KNOWN`]'s order.
pub fn installed() -> Vec<Editor> {
    #[cfg(target_os = "macos")]
    return KNOWN.iter().filter_map(|id| find(id)).collect();
    #[cfg(not(target_os = "macos"))]
    elsewhere::KNOWN.iter().filter_map(|(id, ..)| find(id)).collect()
}

/// The editor with this bundle identifier (on Windows and Linux, its name in [`KNOWN`]), where
/// it's on this computer.
pub fn find(id: &str) -> Option<Editor> {
    #[cfg(target_os = "macos")]
    {
        let app = super::mac::app_with_id(id)?;
        Some(Editor { id: id.to_owned(), name: app.file_stem()?.to_string_lossy().into_owned() })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let (_, name, _) = elsewhere::KNOWN.iter().find(|(known, ..)| *known == id)?;
        elsewhere::program(id)?;
        Some(Editor { id: id.to_owned(), name: (*name).to_owned() })
    }
}

/// The editor picked in General, where it's still on this Mac.
pub fn picked(cx: &App) -> Option<Editor> {
    find(&super::now(cx).general.editor?)
}

/// Opens a file of this computer to read and edit: in `editor` (by its bundle identifier) where
/// there's one, else in the Mac's default text editor. Never in the app a file's type names, which
/// for a file an agent wrote could run it (a `.command` runs in Terminal).
pub fn open(path: &Path, editor: Option<&str>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let (editor, path) = (editor.map(str::to_owned), path.to_owned());
        // (`open` hands it to Launch Services and returns: waited for off the UI’s thread. The path
        // is absolute, so never read as an option.)
        cx.background_spawn(async move {
            let mut open = std::process::Command::new("/usr/bin/open");
            match editor {
                Some(id) => open.arg("-b").arg(id),
                None => open.arg("-t"),
            };
            let _ = open.arg(path).status();
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let (editor, path) = (editor.and_then(elsewhere::program), path.to_owned());
        cx.background_spawn(async move {
            // (Its own thread waits for it, so nothing's left behind when it closes.)
            let started = match editor.or_else(elsewhere::default_editor) {
                Some(program) => std::process::Command::new(program).arg(&path).spawn(),
                // Linux with none of the known editors: the desktop's own for plain text
                // (`text/plain`), never the app the file's type names, which could run it.
                None => elsewhere::text_editor_command(&path).map_or_else(|| Err(std::io::ErrorKind::NotFound.into()), |mut command| command.spawn()),
            };
            if let Ok(mut child) = started {
                std::thread::spawn(move || child.wait());
            }
        })
        .detach();
    }
}

/// Windows' and Linux's editors: each by a name of its own (where a Mac has a bundle ID), the
/// name it's shown by, and where its program is.
#[cfg(not(target_os = "macos"))]
mod elsewhere {
    use std::path::PathBuf;

    /// The editors General offers when they're here, in its order: an ID, the name shown, and its
    /// program (Windows: under the folders apps install in; Linux: a command on PATH).
    pub const KNOWN: &[(&str, &str, &[&str])] = if cfg!(windows) {
        &[
            ("vscode", "Visual Studio Code", &[r"%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe", r"%ProgramFiles%\Microsoft VS Code\Code.exe"]),
            ("cursor", "Cursor", &[r"%LOCALAPPDATA%\Programs\cursor\Cursor.exe"]),
            ("windsurf", "Windsurf", &[r"%LOCALAPPDATA%\Programs\Windsurf\Windsurf.exe"]),
            ("zed", "Zed", &[r"%LOCALAPPDATA%\Programs\Zed\Zed.exe"]),
            ("sublime", "Sublime Text", &[r"%ProgramFiles%\Sublime Text\sublime_text.exe"]),
            ("notepad++", "Notepad++", &[r"%ProgramFiles%\Notepad++\notepad++.exe"]),
            ("vscodium", "VSCodium", &[r"%LOCALAPPDATA%\Programs\VSCodium\VSCodium.exe", r"%ProgramFiles%\VSCodium\VSCodium.exe"]),
            ("notepad", "Notepad", &[r"%SystemRoot%\System32\notepad.exe"]),
        ]
    } else {
        &[
            ("vscode", "Visual Studio Code", &["code"]),
            ("cursor", "Cursor", &["cursor"]),
            ("windsurf", "Windsurf", &["windsurf"]),
            ("zed", "Zed", &["zeditor", "zed"]),
            ("sublime", "Sublime Text", &["subl"]),
            ("vscodium", "VSCodium", &["codium"]),
            ("kate", "Kate", &["kate"]),
            ("gnome-text-editor", "Text Editor", &["gnome-text-editor"]),
            ("gedit", "gedit", &["gedit"]),
        ]
    };

    /// The editor `id`'s program, where it's on this computer.
    pub fn program(id: &str) -> Option<PathBuf> {
        let (_, _, places) = KNOWN.iter().find(|(known, ..)| *known == id)?;
        places.iter().find_map(|place| found(place))
    }

    /// Where no editor is picked: Notepad on Windows; on Linux the first known one that's here.
    pub fn default_editor() -> Option<PathBuf> {
        if cfg!(windows) { program("notepad") } else { KNOWN.iter().find_map(|(id, ..)| program(id)) }
    }

    /// Linux: the desktop's app for plain text (`xdg-mime query default text/plain`), launched by
    /// its desktop entry with `path` (`gio launch`); none where either isn't there.
    pub fn text_editor_command(path: &std::path::Path) -> Option<std::process::Command> {
        if cfg!(windows) {
            return None;
        }
        let said = std::process::Command::new(found("xdg-mime")?).args(["query", "default", "text/plain"]).output().ok()?;
        let entry = String::from_utf8(said.stdout).ok()?.trim().to_owned();
        if entry.is_empty() || entry.contains('/') {
            return None;
        }
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
        let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        let file = data.into_iter().chain(dirs.split(':').map(PathBuf::from)).map(|dir| dir.join("applications").join(&entry)).find(|file| file.is_file())?;
        let mut command = std::process::Command::new(found("gio")?);
        command.arg("launch").arg(file).arg(path);
        Some(command)
    }

    #[cfg(windows)]
    fn found(place: &str) -> Option<PathBuf> {
        // (`%NAME%` at its start is that folder of Windows'.)
        let (name, rest) = place.strip_prefix('%')?.split_once('%')?;
        let path = PathBuf::from(std::env::var_os(name)?).join(rest.trim_start_matches('\\'));
        path.is_file().then_some(path)
    }

    #[cfg(not(windows))]
    fn found(command: &str) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt as _;
        let paths = std::env::var_os("PATH")?;
        // (Only a folder that's a full path: never one relative to wherever the app was started.)
        std::env::split_paths(&paths).filter(|folder| folder.is_absolute()).map(|folder| folder.join(command)).find(|path| path.is_file() && path.metadata().is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0))
    }
}
