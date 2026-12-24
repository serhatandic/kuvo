//! Keep releases available to running programs and peer transfers until they let go.

use std::{
    fs,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use kuvo_store::{files, home::Home, locks};

use crate::{Release, fleet};

const RETIRED: &str = ".retired-";
/// How long a sweep waits for the selection, as the keeper does for its own rounds.
const SELECTING: Duration = Duration::from_secs(5);

fn lease_path(home: &Path, release: &Release) -> io::Result<PathBuf> {
    let dir = home.join("run/release-leases");
    files::create_private_dirs(&dir)?;
    let release_dir = release.folder(home);
    let name = release_dir
        .file_name()
        .expect("a release has a directory name");
    Ok(dir.join(name))
}

pub(crate) fn share(home: &Path, release: &Release) -> io::Result<locks::FileLock> {
    locks::try_shared_file_lock(&lease_path(home, release)?)
}

pub(crate) fn exclusive(home: &Path, release: &Release) -> io::Result<locks::FileLock> {
    locks::try_file_lock(&lease_path(home, release)?)
}

/// Protect this program's published release until it exits.
pub fn lease_running_release(home: &Path) -> io::Result<Option<locks::FileLock>> {
    let versions = match home.join("versions").canonicalize() {
        Ok(versions) => versions,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let program = std::env::current_exe()?.canonicalize()?;
    let Ok(relative) = program.strip_prefix(&versions) else {
        return Ok(None);
    };
    let Some(name) = relative
        .components()
        .next()
        .and_then(|part| part.as_os_str().to_str())
    else {
        return Ok(None);
    };
    let expired = || io::Error::new(io::ErrorKind::NotFound, "This Kuvo release was retired.");
    if name.starts_with(RETIRED) {
        return Err(expired());
    }
    let Ok(release) = format!("versions/{name}/bin").parse::<Release>() else {
        return Ok(None);
    };
    let guard = share(home, &release)?;
    if !release.executable(home).is_file() {
        return Err(expired());
    }
    Ok(Some(guard))
}

pub(crate) fn sweep(home: &Home, staged: &Release) -> io::Result<()> {
    sweep_waiting(home, staged, || {
        std::thread::sleep(Duration::from_millis(20));
    })
}

/// The keeper takes the selection for a moment in each of its rounds. A sweep that meets one waits
/// for it (`wait`, between tries): given up, unused releases would stay until the next staging.
fn sweep_waiting(home: &Home, staged: &Release, mut wait: impl FnMut()) -> io::Result<()> {
    let versions = home.root().join("versions");
    let mut retired = Vec::new();
    {
        let until = Instant::now() + SELECTING;
        let selection = loop {
            match crate::lease::Lease::take(home, crate::lease::SELECTION) {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    wait();
                }
                result => break result?,
            }
        };
        if home.run().join("previous").try_exists()? {
            return Ok(());
        }
        let (_, current) = fleet::installed(home)?;
        if current.as_ref() == Some(staged) {
            return Ok(());
        }
        for entry in fs::read_dir(&versions)? {
            selection.pulse()?;
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with(RETIRED) {
                retired.push(entry.path());
                continue;
            }
            let Ok(release) = format!("versions/{name}/bin").parse::<Release>() else {
                continue;
            };
            if &release == staged || current.as_ref() == Some(&release) {
                continue;
            }
            match retire(home.root(), &versions, &release) {
                Ok(path) => retired.push(path),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => eprintln!("Retiring Kuvo release {name}: {error}"),
            }
        }
    }

    for path in retired {
        if let Err(error) = files::remove_tree_synced(&path) {
            eprintln!("Removing retired Kuvo release: {error}");
        }
    }
    Ok(())
}

fn retire(home: &Path, versions: &Path, release: &Release) -> io::Result<PathBuf> {
    let _exclusive = exclusive(home, release)?;
    let retired = tempfile::Builder::new()
        .prefix(RETIRED)
        .tempdir_in(versions)?
        .keep();
    files::replace_synced(&release.folder(home), &retired.join("release"))?;
    Ok(retired)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lease::{Lease, SELECTION};

    fn home(scratch: &tempfile::TempDir) -> Home {
        let home = Home::new(scratch.path().join("home")).unwrap();
        files::create_private_dirs(&home.run()).unwrap();
        home
    }

    fn release(home: &Home, name: &str) -> Release {
        let release: Release = format!("versions/{name}/bin").parse().unwrap();
        let program = release.executable(home.root());
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(program, b"program").unwrap();
        release
    }

    /// Sweeps while the keeper has the selection. Once the sweep has been refused it, `change` is
    /// made under that selection, which then lets go. The sweep may be refused more than once while
    /// the selection is being released, so `change` belongs to that one round and runs once.
    fn sweep_during_a_round(home: &Home, staged: &Release, change: impl FnOnce()) {
        let mut round = Some(Lease::take(home, SELECTION).unwrap());
        let mut change = Some(change);
        let mut refused = 0;
        let mut changed = 0;
        sweep_waiting(home, staged, || {
            refused += 1;
            if let Some(round) = round.take() {
                if let Some(change) = change.take() {
                    changed += 1;
                    change();
                }
                drop(round);
            }
        })
        .unwrap();
        assert!(refused >= 1, "the sweep met the keeper's round");
        assert_eq!(
            changed, 1,
            "the sweep was refused while the round held the selection"
        );
    }

    #[test]
    fn a_sweep_that_meets_the_keepers_round_still_retires_what_nothing_runs() {
        let scratch = tempfile::tempdir().unwrap();
        let home = home(&scratch);
        let unused = release(&home, "0.7.1-111111111111");
        let used = release(&home, "0.7.2-222222222222");
        let current = release(&home, "0.8.0-beta.1-000000000000");
        let staged = release(&home, "0.8.0-333333333333");
        current.write(&home.root().join(crate::SELECTOR)).unwrap();
        let kept = |release: &Release| release.executable(home.root()).is_file();

        let running = share(home.root(), &used).unwrap();
        sweep_during_a_round(&home, &staged, || {});
        assert!(!kept(&unused), "a superseded release has been retired");
        assert!(kept(&used), "a running holder protects its own release");

        drop(running);
        sweep_during_a_round(&home, &staged, || {});
        assert!(!kept(&used), "its release goes once the holder has exited");
        assert!(kept(&current) && kept(&staged));
    }

    #[test]
    fn a_sweep_goes_by_the_selection_made_while_it_waited() {
        let scratch = tempfile::tempdir().unwrap();
        let home = home(&scratch);
        let unused = release(&home, "0.7.1-111111111111");
        let before = release(&home, "0.8.0-beta.1-000000000000");
        let next = release(&home, "0.8.0-beta.2-222222222222");
        let staged = release(&home, "0.8.0-333333333333");
        let selector = home.root().join(crate::SELECTOR);
        let previous = home.run().join("previous");
        before.write(&selector).unwrap();
        let kept = |release: &Release| release.executable(home.root()).is_file();

        sweep_during_a_round(&home, &staged, || {
            before.write(&previous).unwrap();
            next.write(&selector).unwrap();
        });
        for release in [&unused, &before, &next, &staged] {
            assert!(kept(release), "{release} stays while a release is on trial");
        }

        let running = share(home.root(), &before).unwrap();
        sweep_during_a_round(&home, &staged, || {
            files::remove_file_synced(&previous).unwrap();
        });
        assert!(!kept(&unused), "the trial was confirmed while the sweep waited");
        assert!(kept(&before), "a running holder protects its own release");
        assert!(kept(&next) && kept(&staged));

        drop(running);
        sweep_during_a_round(&home, &staged, || {});
        assert!(!kept(&before), "its release goes once the holder has exited");
        assert!(kept(&next) && kept(&staged));
    }
}
