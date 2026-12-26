//! COMPAT(2027-03-11): Early betas (0.8.0-beta.38, from the private feed) kept the Mac's Kuvo Helper at
//! `helper/Kuvo Helper.app`, apart from their releases. The one left there is signed with Kuvo's
//! development certificate, and macOS can still find it by its ID and hold today's Helper to that
//! signature (docs/architecture/mac-permissions.md). Goes when no supported upgrade starts from those betas.

use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
};

use kuvo_store::{files, home::Home};

const BUNDLE: &str = "Kuvo Helper.app";
/// Kuvo's own Helper: its ID and its team, whichever of the team's certificates signed it.
const OURS: &str = r#"identifier "run.kuvo.code.box" and anchor apple generic and certificate leaf[subject.OU] = "C8Y523R7T5""#;
/// What it's called while it goes: by this name it's no app to macOS, however far a deletion came.
const GOING: &str = "going";

/// What became of the old Helper.
#[derive(Debug, PartialEq, Eq)]
pub enum Old {
    /// There is none (the usual case), or this isn't the account's own Kuvo.
    None,
    Gone,
    /// It stays as it is, and why.
    Stays(&'static str),
}

/// Takes away the old Helper of the account this runs in, once today's has started and has the keys.
/// Only that one path is ever looked at.
pub fn retire_old_helper(home: &Home, account: &Path) -> io::Result<Old> {
    if !super::publication::is_account_home(home, account)? {
        return Ok(Old::None);
    }
    retire(home, OURS)
}

fn retire(home: &Home, ours: &str) -> io::Result<Old> {
    let folder = home.root().join("helper");
    if !is_folder(&folder)? {
        return Ok(Old::None);
    }
    let going = folder.join(GOING);
    if is_folder(&going)? {
        files::remove_tree_synced(&going)?;
    }
    let bundle = folder.join(BUNDLE);
    if !is_folder(&bundle)? {
        let _ = fs::remove_dir(&folder);
        return Ok(Old::None);
    }
    if in_a_release(home, &bundle)? {
        return Ok(Old::Stays("a release that's kept here still runs it"));
    }
    if kuvo_os::process::program_running_in(&bundle) {
        return Ok(Old::Stays("it runs"));
    }
    if !signed(&bundle, ours)? {
        return Ok(Old::Stays("it isn't signed as Kuvo's"));
    }
    fs::rename(&bundle, &going)?;
    files::remove_tree_synced(&going)?;
    let _ = fs::remove_dir(&folder);
    Ok(Old::Gone)
}

/// A folder itself, never a link to one.
fn is_folder(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(entry) => Ok(entry.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether the release that runs, or one kept to go back to, has its Helper there (as a link: the
/// betas that kept it apart had one in each release).
fn in_a_release(home: &Home, bundle: &Path) -> io::Result<bool> {
    let bundle = bundle.canonicalize()?;
    let leads_there = |bin: &Path| match bin.join(BUNDLE).canonicalize() {
        Ok(helper) => Ok(helper.starts_with(&bundle)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    if leads_there(&home.bin())? {
        return Ok(true);
    }
    let versions = match fs::read_dir(home.root().join("versions")) {
        Ok(versions) => versions,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for version in versions {
        let version = version?;
        // (Finder leaves a file of its own in a folder it showed.)
        if version.file_type()?.is_dir() && leads_there(&version.path().join("bin"))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn signed(bundle: &Path, requirement: &str) -> io::Result<bool> {
    Ok(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", &format!("-R={requirement}")])
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, path::PathBuf};

    /// Any program of this ID, as these are signed ad hoc.
    const TEST: &str = r#"identifier "run.kuvo.code.oldhelper-test.box""#;

    fn bundle(at: &Path, id: &str) {
        fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
        fs::copy("/bin/sleep", at.join("Contents/MacOS/Kuvo Helper")).unwrap();
        fs::write(at.join("Contents/Info.plist"), format!("<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{id}</string><key>CFBundleExecutable</key><string>Kuvo Helper</string></dict></plist>")).unwrap();
        assert!(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "--identifier", id]).arg(at).stderr(Stdio::null()).status().unwrap().success());
    }

    /// A Kuvo that runs a release, with the one before it to go back to, and the old Helper beside them.
    fn kuvo(id: &str) -> (tempfile::TempDir, Home, PathBuf) {
        let account = tempfile::tempdir().unwrap();
        let root = account.path().join(".kuvo-code");
        for version in ["0.8.0-beta.104-aaaaaaaaaaaa", "0.8.0-beta.105-bbbbbbbbbbbb"] {
            bundle(&root.join("versions").join(version).join("bin").join(BUNDLE), "run.kuvo.code.oldhelper-test.box");
        }
        symlink("versions/0.8.0-beta.105-bbbbbbbbbbbb/bin", root.join("bin")).unwrap();
        // (As Finder leaves one in a folder it showed.)
        fs::write(root.join("versions/.DS_Store"), "").unwrap();
        let old = root.join("helper").join(BUNDLE);
        bundle(&old, id);
        (account, Home::new(root).unwrap(), old)
    }

    #[test]
    fn an_old_helper_of_kuvos_goes_and_the_releases_keep_theirs() {
        let (_account, home, old) = kuvo("run.kuvo.code.oldhelper-test.box");
        assert_eq!(retire(&home, TEST).unwrap(), Old::Gone);
        assert!(!old.exists() && !home.root().join("helper").exists());
        for version in ["0.8.0-beta.104-aaaaaaaaaaaa", "0.8.0-beta.105-bbbbbbbbbbbb"] {
            assert!(home.root().join("versions").join(version).join("bin").join(BUNDLE).join("Contents/MacOS/Kuvo Helper").is_file(), "{version}");
        }
        assert_eq!(retire(&home, TEST).unwrap(), Old::None, "and nothing is left to do");
        // One that was going as the Mac went off goes on.
        fs::create_dir_all(home.root().join("helper").join(GOING).join("Contents")).unwrap();
        assert_eq!(retire(&home, TEST).unwrap(), Old::None);
        assert!(!home.root().join("helper").exists());
    }

    #[test]
    fn one_that_isnt_kuvos_stays() {
        let (_account, home, old) = kuvo("run.kuvo.code.oldhelper-test.other");
        assert!(matches!(retire(&home, TEST).unwrap(), Old::Stays(_)));
        // The right ID alone isn't Kuvo's: anything can be signed with it.
        fs::remove_dir_all(&old).unwrap();
        bundle(&old, "run.kuvo.code.box");
        assert!(matches!(retire(&home, OURS).unwrap(), Old::Stays(_)));
        assert!(old.is_dir());
        // Nor one that was changed since it was signed.
        fs::remove_dir_all(&old).unwrap();
        bundle(&old, "run.kuvo.code.oldhelper-test.box");
        fs::write(old.join("Contents/Info.plist"), "<plist version=\"1.0\"><dict/></plist>").unwrap();
        assert!(matches!(retire(&home, TEST).unwrap(), Old::Stays(_)));
        assert!(old.is_dir());
    }

    #[test]
    fn one_a_kept_release_leads_to_stays() {
        for version in ["0.8.0-beta.104-aaaaaaaaaaaa", "0.8.0-beta.105-bbbbbbbbbbbb"] {
            let (_account, home, old) = kuvo("run.kuvo.code.oldhelper-test.box");
            let its = home.root().join("versions").join(version).join("bin").join(BUNDLE);
            fs::remove_dir_all(&its).unwrap();
            symlink(Path::new("../../../helper").join(BUNDLE), &its).unwrap();
            assert!(matches!(retire(&home, TEST).unwrap(), Old::Stays(_)), "{version}");
            assert!(old.is_dir(), "{version}");
        }
    }

    #[test]
    fn one_that_runs_stays() {
        let (_account, home, old) = kuvo("run.kuvo.code.oldhelper-test.box");
        let mut running = Command::new(old.canonicalize().unwrap().join("Contents/MacOS/Kuvo Helper")).arg("60").spawn().unwrap();
        let stays = retire(&home, TEST);
        running.kill().unwrap();
        running.wait().unwrap();
        assert!(matches!(stays.unwrap(), Old::Stays(_)));
        assert!(old.is_dir());
        assert_eq!(retire(&home, TEST).unwrap(), Old::Gone);
    }

    #[test]
    fn a_link_is_never_followed() {
        for linked in ["helper", "helper/Kuvo Helper.app"] {
            let (account, home, _) = kuvo("run.kuvo.code.oldhelper-test.box");
            let elsewhere = account.path().join("elsewhere");
            let path = home.root().join(linked);
            fs::rename(&path, &elsewhere).unwrap();
            symlink(&elsewhere, &path).unwrap();
            assert_eq!(retire(&home, TEST).unwrap(), Old::None, "{linked}");
            assert!(elsewhere.is_dir() && fs::read_dir(&elsewhere).unwrap().next().is_some(), "{linked}");
        }
    }

    #[test]
    fn only_the_accounts_own_kuvo_is_looked_at() {
        let (_account, home, old) = kuvo("run.kuvo.code.oldhelper-test.box");
        let another = tempfile::tempdir().unwrap();
        fs::create_dir(another.path().join(".kuvo-code")).unwrap();
        assert_eq!(retire_old_helper(&home, another.path()).unwrap(), Old::None);
        assert!(old.is_dir());
    }
}
