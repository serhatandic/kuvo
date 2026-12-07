//! `kuvo-code://` links opened by this app, registered for your account only, as an app installed
//! for one user registers its links (`HKEY_CURRENT_USER\Software\Classes\kuvo-code`). The setup
//! program registers them (`kuvo --register-links`), for the launcher, so a new version changes
//! nothing; an installed app also does as it opens, where nothing opens them or what did is gone
//! (only for the account's own home, never a test's). `kuvo --unregister-links` takes them out
//! (leaving another copy's), and so does removing Kuvo. Linux's is the `x-scheme-handler/kuvo-code`
//! line of the desktop entry `install.sh` writes; macOS reads the app's own.

use std::io;
use std::path::{Path, PathBuf};

use crate::{App, registry};

/// The registry key links are registered under, in your account's classes.
pub const KEY: &str = r"Software\Classes\kuvo-code";

const SCHEME: &str = "kuvo-code:";

/// What opens a link, for the app at `executable`: the launcher where it's installed, which opens
/// whichever version is current; a copy run from anywhere else, itself.
pub fn opener(executable: &Path) -> PathBuf {
    App::around(executable).map_or_else(|| executable.to_owned(), |app| app.launcher())
}

/// The command a link runs: this program, given the link.
pub fn command(program: &Path) -> String {
    format!("\"{}\" \"%1\"", program.display())
}

/// What a program of Kuvo's was asked to do, from the arguments after its name: where it was opened
/// for a link, that link alone. A link comes from anywhere, and one with a `"` in it, from a program
/// that doesn't escape it, would otherwise bring arguments of its own (`--uninstall`).
pub fn given(arguments: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut arguments: Vec<String> = arguments.into_iter().collect();
    let is_link = |argument: &str| argument.get(..SCHEME.len()).is_some_and(|start| start.eq_ignore_ascii_case(SCHEME));
    if arguments.first().is_some_and(|first| is_link(first)) {
        arguments.truncate(1);
    }
    arguments
}

/// Registers the app at `executable` as what opens `kuvo-code://` links for your account.
pub fn register(executable: &Path) -> io::Result<()> {
    let opener = opener(executable);
    registry::set(KEY, "", "URL:Kuvo")?;
    registry::set(KEY, "URL Protocol", "")?;
    registry::set(&format!(r"{KEY}\DefaultIcon"), "", &format!("\"{}\",0", opener.display()))?;
    registry::set(&format!(r"{KEY}\shell\open\command"), "", &command(&opener))
}

/// What opens `kuvo-code://` links for your account now: its command, none where none does.
pub fn registered() -> Option<String> {
    registry::get(&format!(r"{KEY}\shell\open\command"), "")
}

/// The program a registered `command` names (`"C:\…\Kuvo.exe" "%1"`).
pub fn program_of(command: &str) -> Option<&Path> {
    match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next(),
        None => command.split_whitespace().next(),
    }
    .filter(|program| !program.is_empty())
    .map(Path::new)
}

/// Whether a registered `command` still names a program that's there.
pub fn opens_a_program(command: &str) -> bool {
    program_of(command).is_some_and(Path::is_file)
}

/// Takes the registration out where it's `executable`'s; another copy's stays. Whether it was.
pub fn unregister(executable: &Path) -> io::Result<bool> {
    let ours = command(&opener(executable));
    if registered().is_none_or(|said| !said.eq_ignore_ascii_case(&ours)) {
        return Ok(false);
    }
    registry::delete_tree(KEY)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app moved or deleted leaves a registration naming a program that's gone: the next
    /// installed app to open registers itself in its place (#5081).
    #[test]
    fn a_registration_naming_a_program_thats_gone_is_seen_as_gone() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("Kuvo app").join("kuvo.exe");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, b"MZ").unwrap();
        assert!(opens_a_program(&command(&program)));
        std::fs::remove_file(&program).unwrap();
        assert!(!opens_a_program(&command(&program)));
        assert!(!opens_a_program(""));
    }

    /// A link is only ever opened, whatever was smuggled in after it.
    #[test]
    fn a_link_never_brings_arguments_of_its_own() {
        let given = |words: &[&str]| super::given(words.iter().map(|word| (*word).to_owned()));
        assert_eq!(given(&["kuvo-code://x", "--uninstall", "--quiet", "--all-data", ""]), ["kuvo-code://x"]);
        assert_eq!(given(&["KUVO-CODE://open?session=ses_1", "--uninstall"]), ["KUVO-CODE://open?session=ses_1"]);
        assert_eq!(given(&["--uninstall", "--quiet"]), ["--uninstall", "--quiet"]);
        assert!(given(&[]).is_empty());
    }

    /// A link opens the launcher, so it still opens Kuvo once another version is the current one.
    #[test]
    fn an_installed_apps_links_open_its_launcher() {
        let folder = tempfile::tempdir().unwrap();
        let app = App::in_local_data(folder.path());
        let program = app.version_folder("0.8.0").join(crate::PROGRAM);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, b"MZ").unwrap();
        assert_eq!(opener(&program), program, "no launcher: a copy run on its own");
        std::fs::write(app.launcher(), b"MZ").unwrap();
        assert_eq!(opener(&program), app.launcher());
    }
}
