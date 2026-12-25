//! What an All Data still has to do once Kuvo's folder is moved aside. From there nothing leads back,
//! so nothing stops it: what's secret goes first, what can't be deleted is named, and what was cut
//! short (the computer went off, Kuvo was ended) is finished by whichever Kuvo comes next.

use super::*;

/// In the receipts, what the removal that's under way has to forget outside Kuvo's folder and only the
/// folder named: names and paths, never a key.
const GOING: &str = "removal-going.json";

/// How long what's secret is tried again before the rest gets its turn. (It's tried again with that.)
const FIRST: Duration = Duration::from_secs(5);
/// How long what's in use may keep an install waiting that finishes an earlier removal.
const LATER: Duration = Duration::from_secs(5);
/// How long a program of Kuvo's has to end.
#[cfg(unix)]
const ENDING: Duration = Duration::from_secs(2);

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Going {
    format_version: u8,
    #[serde(flatten)]
    accounts: AddedAccounts,
    repositories: Vec<PathBuf>,
    /// Whether the app's key is in the keyring (Linux).
    pub(super) app_key: bool,
}

impl Going {
    /// What `folders`, Kuvo's or what's left of one, still name, with what was noted of them before.
    pub(super) fn of(places: &Places, folders: &[PathBuf]) -> Self {
        let mut going: Self = Files::new(places.receipts()).read(GOING).ok().flatten().unwrap_or_default();
        going.format_version = 1;
        for folder in folders {
            going.accounts.take_in(AddedAccounts::read(places, folder));
            going.app_key |= folder.join("desktop/identity-keyring").exists();
            for repository in worktree_repositories(folder, &places.home) {
                if !going.repositories.contains(&repository) {
                    going.repositories.push(repository);
                }
            }
        }
        going
    }

    /// (A disk that takes no files doesn't keep Kuvo here: only a removal cut short would miss it.)
    pub(super) fn note(&self, places: &Places) {
        let noted = files::create_private_dirs(&places.receipts()).and_then(|()| Files::new(places.receipts()).write(GOING, self).map_err(io::Error::other));
        if let Err(error) = noted {
            eprintln!("Removing Kuvo: what it still has to forget couldn’t be noted: {error}");
        }
    }

    pub(super) fn forget_note(places: &Places) {
        let _ = files::remove_file_synced(&places.receipts().join(GOING));
    }
}

/// Whether a removal of this account's still has something to do. (Its note is there until it's done.)
pub(super) fn unfinished(receipts: &Path) -> io::Result<bool> {
    Ok(!detached(receipts)?.is_empty() || receipts.join(GOING).exists())
}

/// Does the rest: what's secret in the folders set aside, the keys outside them, then all else.
/// `at_once`: right after it was moved, with no other Kuvo at its place, so all that's named after
/// that place, and beside it, is this one's.
pub(super) fn finish(places: &Places, going: &Going, at_once: bool, held: Duration, report: &mut Report) {
    let receipts = places.receipts();
    let aside = detached(&receipts).unwrap_or_else(|error| {
        report.problems.push(format!("{} stays: {error}", receipts.display()));
        Vec::new()
    });
    #[cfg(unix)]
    end_programs(aside.iter().chain(at_once.then_some(&places.home)));
    let first = Instant::now() + FIRST.min(held);
    for secret in aside.iter().flat_map(|folder| kuvo_store::secret_places::first_to_erase(folder)) {
        // (What stays of these is said once the folder has had its time.)
        let _ = files::erase_tree(&secret, first);
    }
    // (Later, a Kuvo that's there again has keys of the same names.)
    if at_once {
        going.accounts.forget(places, report);
    } else {
        going.accounts.gone_from(&places.home).forget(places, report);
    }
    if at_once || only_the_apps(&places.home).unwrap_or(false) {
        forget_integration_keys(places, report);
        sign_out_vault(places, report);
    }
    if at_once {
        for path in places.mac_folders().into_iter().chain(places.beside()) {
            match remove_any(&path) {
                Ok(true) => report.removed.push(path),
                Ok(false) => {}
                Err(stays) => report.problems.push(stays.to_string()),
            }
        }
        forget_mac_preferences(places, report);
    }
    let until = Instant::now() + held;
    let mut whole = true;
    for folder in &aside {
        if let Err(stays) = files::erase_tree(folder, until) {
            report.problems.push(stays.to_string());
            whole = false;
        }
    }
    // (By its name, as nothing is at the worktree's own place any more.)
    going.repositories.iter().for_each(|repository| prune_worktrees(repository));
    if whole {
        Going::forget_note(places);
        // (Nor does what an earlier one said of what stays hold any more.)
        #[cfg(unix)]
        let _ = files::remove_file_synced(&receipts.join(linux_app::LEFT));
    }
    // (Only where nothing else is in it.)
    let _ = fs::remove_dir(&receipts);
}

/// Ends what runs from Kuvo's own places in `folders` and outlived it: it would write its files again.
/// (Never a person's program in a worktree, nor this one and who waits for it.)
#[cfg(unix)]
fn end_programs<'a>(folders: impl Iterator<Item = &'a PathBuf>) {
    use kuvo_os::process::{AdoptedProcess, process_table};
    let places: Vec<PathBuf> = folders.flat_map(|folder| PROGRAMS.map(|programs| folder.join(programs))).collect();
    let kuvos = |program: &Path| places.iter().any(|place| program.starts_with(place)) && program.file_name().is_none_or(|name| name != "kuvo-box");
    let mut running: Vec<AdoptedProcess> = process_table()
        .unwrap_or_default()
        .into_iter()
        .filter(|process| process.pid != std::process::id())
        .filter(|process| process.identity.executable_path().is_ok_and(|program| program.is_some_and(|program| kuvos(&program))))
        .filter_map(|process| AdoptedProcess::open_identity(&process.identity).ok().flatten())
        .collect();
    for process in &running {
        let _ = process.terminate();
    }
    let until = Instant::now() + ENDING;
    for process in &mut running {
        if let Err(error) = process.stop(until.saturating_duration_since(Instant::now())) {
            eprintln!("Removing Kuvo: a program of its own runs on: {error}");
        }
    }
}

impl Places {
    /// Finishes an All Data that was cut short here, by any process of any version, where there is
    /// one. A Kuvo that's set up here meanwhile keeps all that's its own. For who holds off other
    /// installs and removals already.
    pub fn finish_left(&self) -> io::Result<Report> {
        let mut report = Report { choice: Some(Choice::All), ..Report::default() };
        if self.unfinished()? {
            let left = detached(&self.receipts())?;
            finish(self, &Going::of(self, &left), false, self.held, &mut report);
        }
        Ok(report)
    }
}

/// The same for the Kuvo that's in `home` or is about to be, where nothing is being installed or
/// removed now.
pub fn finish_left(home: &Path) -> io::Result<()> {
    let Some(places) = left_at(home)? else { return Ok(()) };
    #[cfg(unix)]
    let Some(_changing) = places.lock(Duration::ZERO)? else { return Ok(()) };
    #[cfg(windows)]
    let _changing = match places.app.as_ref().map(|app| app.lock(Duration::ZERO)).transpose()? {
        Some(None) => return Ok(()),
        lock => lock,
    };
    tell(&places)
}

/// The same for an install that holds off others itself.
pub fn finish_left_held(home: &Path) -> io::Result<()> {
    left_at(home)?.map_or(Ok(()), |places| tell(&places))
}

/// This account's places, where `home` is its Kuvo's and an earlier removal left something to do.
fn left_at(home: &Path) -> io::Result<Option<Places>> {
    let mut places = Places::for_account()?;
    places.held = LATER;
    let own = home.file_name() == places.home.file_name() && home.parent().is_some_and(|account| account.canonicalize().is_ok_and(|account| account == places.account));
    Ok(if own && places.unfinished()? { Some(places) } else { None })
}

fn tell(places: &Places) -> io::Result<()> {
    for problem in places.finish_left()?.problems {
        eprintln!("Finishing an earlier removal: {problem}");
    }
    Ok(())
}
