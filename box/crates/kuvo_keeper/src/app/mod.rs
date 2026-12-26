//! Kuvo's app, installed on Windows or Linux, updated by the same updater as its computer's box, from the
//! same signed release (`docs/architecture/updates-unstoppable.md`, "The installed app").
//!
//! It works beside the box's update and never in its way: the box is prepared, switched and confirmed as
//! it is where there's no app, and only then is the app switched to the same release. So the app is never
//! newer than its box, and what fails here holds up nothing there.
//!
//! - [`prepare`]: a version downloaded, checked, unpacked and tried, beside the one that's open;
//! - [`desk`]: which version opens, whether it proved itself, and going back;
//! - [`journal`]: what's kept of that, so a power cut leaves it to be finished.
//!
//! How a version is put in place and opened is `kuvo_installed_app`'s. The app says there that it's open,
//! and reads there what opens. The box only passes on how it stands ([`view`]).

mod desk;
mod journal;
mod prepare;

use std::{io, path::PathBuf, sync::Arc, time::Duration};

use desk::Desk;
use kuvo_installed_app::App;
#[cfg(target_os = "linux")]
use kuvo_os::platform::Platform;
use kuvo_os::{
    process::{AdoptedProcess, ProcessIdentity},
    watch,
};
use kuvo_store::{files, home::Home};
use prepare::{Place, prepare};
use serde::{Deserialize, Serialize};
use tokio::{sync::Notify, task::JoinHandle};

use crate::{
    SELECTOR,
    fleet::Fetcher,
    prepare_command::is_scratch,
};

/// How the app's update stands, for the app and for your other computers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct View {
    /// The version that opens; none where no app is installed here.
    pub installed: Option<String>,
    /// The app that's open is older than what opens: it's to restart.
    pub waiting: Option<Waiting>,
    /// Why the app isn't as new as it could be, in a sentence for a person.
    pub said: Option<String>,
    /// Why the version that waits isn't in place though the app restarted for it, in the same way.
    pub held: Option<String>,
    /// The version that didn't open here, and the one the app went back to.
    pub back: Option<Back>,
    /// A version is being made ready.
    pub preparing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub version: String,
    /// Since when (ms).
    pub since: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Back {
    pub from: String,
    pub to: String,
}

impl Back {
    /// As a person is told it.
    pub fn words(&self) -> String {
        // (Two betas of one version: the second is named by what's different.)
        let core = |version: &str| version.split_once('-').map(|(core, _)| core.to_owned());
        let to = match (core(&self.from), self.to.split_once('-')) {
            (Some(from), Some((to, beta))) if from == to => beta,
            _ => &self.to,
        };
        format!("Kuvo {} didn’t open, so you’re back on {to}.", self.from)
    }
}

/// Where the updater says how it stands.
fn view_file(home: &Home) -> PathBuf {
    home.run().join("app-update.json")
}

/// The files whose change may change what [`view`] says.
pub fn says_in(home: &Home) -> Vec<PathBuf> {
    let app = app_of(home).ok().flatten();
    std::iter::once(view_file(home)).chain(app.map(|app| app.open_file())).collect()
}

/// On a Mac, selection precedes both the exchange and the first successful opening.
/// Keep reporting the last proven version during a trial. In between selecting a
/// rollback and restoring its bundle we can't yet say the old version is back.
fn installed_version(app: &App, selected: &str) -> Option<String> {
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    #[cfg(target_os = "macos")]
    if app.is_mac() {
        let at = app.bundle_info()?.version;
        if let Some(previous) = app.previous() {
            return (at == previous || at == selected).then_some(previous);
        }
        return (at == selected).then_some(at);
    }
    Some(selected.to_owned())
}

/// How the app installed here stands, as the updater said last; none where there's no such app.
pub fn view(home: &Home) -> Option<View> {
    let app = app_of(home).ok()??;
    let selected = app.current().filter(|_| app.installed())?;
    let mut view: View = files::read_state(&view_file(home)).ok().flatten().unwrap_or_default();
    // (What the app's own files say is newer.)
    let open = app.open();
    view.waiting = view.waiting.filter(|waiting| waiting.version == selected && open.is_none_or(|(version, _)| version != selected));
    view.installed = Some(installed_version(&app, &selected)?);
    #[cfg(target_os = "macos")]
    {
        view.held = app.held().filter(|_| view.waiting.is_some());
    }
    Some(view)
}

/// COMPAT(2027-03-11): An app from before it said so itself told the box that it's open: said for it. Whether it's the app
/// that's installed here.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub fn opened(home: &Home, version: &str, id: u32) -> io::Result<bool> {
    let Some(app) = app_of(home)? else { return Ok(false) };
    let ours = process_of(&app, id, version)?.is_some();
    if ours {
        app.note_open(version, id)?;
    }
    Ok(ours)
}

/// Process `id`, where it runs `version`'s program of `app`; an error where that can't be told.
fn process_of(app: &App, id: u32, version: &str) -> io::Result<Option<ProcessIdentity>> {
    let Some(own) = app.program(version) else { return Ok(None) };
    let own = own.canonicalize()?;
    AdoptedProcess::identify(id, |program| desk::same(program, &own))
}

/// This updater's program, told from the one before it or after it.
fn this_updater() -> String {
    let file = std::env::current_exe().and_then(std::fs::metadata);
    file.and_then(|file| Ok((file.len(), file.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis()))).map_or_else(|_| String::new(), |(size, at)| format!("{size}-{at}"))
}

/// How long things take; a test's home has its own.
#[derive(Clone, Copy, Debug)]
struct Timing {
    /// How long a version has to open and say so.
    proves: Duration,
    /// The wait after a first try at making one ready; each later one is twice as long, up to an hour.
    retries: Duration,
    /// How long after the updater began nothing big is begun.
    settles: Duration,
}

impl Timing {
    fn here(scratch: bool) -> Self {
        let given = |name: &str, otherwise: u64| Duration::from_millis(scratch.then(|| std::env::var(name).ok()?.parse().ok()).flatten().unwrap_or(otherwise));
        Self { proves: given("KUVO_TEST_APP_PROVES", 120_000), retries: given("KUVO_TEST_APP_RETRIES", 60_000), settles: given("KUVO_TEST_APP_SETTLES", 15_000) }
    }
}

/// The app this home's Kuvo updates, there or not; none on a computer that has none of its own: a Linux
/// inside Windows. A Mac's is where it last said it opened from (`kuvo_installed_app::mac`).
pub fn app_of(home: &Home) -> io::Result<Option<App>> {
    let account = home.root().parent().ok_or_else(|| io::Error::other("Kuvo’s home has no folder"))?;
    if is_scratch(home)? {
        // (Never the account's own app: a test's or a demo's home in the account's folder has none, and one
        // that's given is in the folder a test's home is in.)
        let real = |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        if real(account) == real(&kuvo_os::platform::Account::current()?.home) {
            return Ok(None);
        }
        let given = |name: &str| std::env::var_os(name).map(std::path::PathBuf::from);
        let inside = |folder: &std::path::PathBuf| folder.starts_with(account) && folder.components().all(|part| part != std::path::Component::ParentDir);
        #[cfg(target_os = "macos")]
        if let Some(folder) = given("KUVO_TEST_MAC_APP_FOLDER").filter(inside) {
            return Ok(Some(if std::env::var_os("KUVO_TEST_MAC_SIMULATE_ADMIN").is_some() { App::mac_fixture(folder) } else { App::mac(folder) }));
        }
        if let Some(folder) = given("KUVO_TEST_APP_FOLDER").filter(inside) {
            return Ok(Some(App::at(folder)));
        }
        #[cfg(target_os = "linux")]
        return Ok((Platform::current() == Platform::Linux).then(|| App::in_home(account)));
        #[cfg(not(target_os = "linux"))]
        return Ok(None);
    }
    #[cfg(windows)]
    return App::of_this_account().map(Some);
    #[cfg(target_os = "linux")]
    return Ok((Platform::current() == Platform::Linux && crate::fleet::checked_home(home, account)).then(|| App::in_home(account)));
    #[cfg(target_os = "macos")]
    Ok(crate::fleet::checked_home(home, account).then(|| App::mac(home.root().join(MAC_FOLDER))))
}

/// The app's folder of a Mac, in Kuvo's home (`kuvo_installed_app::mac`).
pub const MAC_FOLDER: &str = "app";

/// Keeps this home's app up to date for as long as it's polled; `checks`: a person asked to look now. It
/// never ends by itself, and where there's no such app it does nothing.
pub(crate) async fn run(home: &Home, keys: &[String], fetcher: &Fetcher, checks: &Notify) {
    match app_of(home).and_then(|app| Ok(app.map(|app| (app, is_scratch(home)))))  {
        Ok(Some((app, Ok(scratch)))) => {
            let place = Arc::new(Place { scratch, home: home.clone(), app, keys: keys.to_vec(), fetcher: fetcher.clone() });
            follow(place, Timing::here(scratch), checks).await;
        }
        Ok(None) => {}
        Ok(Some((_, Err(error)))) | Err(error) => eprintln!("Kuvo’s app isn’t updated from here: {error}"),
    }
    std::future::pending().await
}

async fn follow(place: Arc<Place>, timing: Timing, checks: &Notify) {
    let mut files = watch::FileSet::new(watch::WatchHub::default());
    let (home, app) = (&place.home, &place.app);
    files.set_files(vec![
        app.folder().join("where"),
        app.folder().join("sparkle"),
        app.folder().join("current"),
        app.open_file(),
        app.openings_file(),
        home.root().join(SELECTOR),
        home.bin(),
        home.run().join("previous"),
        home.run().join("fleet-ready.json"),
        home.run().join("keeper-feed.json"),
    ]);
    let settled = tokio::time::Instant::now() + timing.settles;
    let there = place.clone();
    let Ok(mut desk) = tokio::task::spawn_blocking(move || Desk::new(there, timing)).await else { return };
    let mut now = false;
    let mut said = None;
    let mut finished: Option<(Arc<prepare::Target>, Result<(), prepare::Problem>)> = None;
    let mut preparing: Option<(Arc<prepare::Target>, Preparing)> = None;
    loop {
        let (busy, asks_now, came_out) = (preparing.is_some(), std::mem::take(&mut now), finished.take());
        // (On a thread that may wait: the disk may be slow, and the app's lock held.)
        let looked = tokio::task::spawn_blocking(move || {
            if let Some((target, done)) = came_out {
                desk.prepared(&target, done);
            }
            let round = desk.round(asks_now, busy);
            (desk, round)
        })
        .await;
        let round;
        (desk, round) = match looked {
            Ok(looked) => looked,
            Err(error) => {
                eprintln!("Kuvo’s app isn’t updated until Kuvo starts again: {error}");
                return;
            }
        };
        if said.as_ref() != Some(&round.view) {
            match serde_json::to_vec(&round.view).map_err(io::Error::from).and_then(|bytes| files::write_secret(&view_file(home), &bytes)) {
                Ok(()) => said = Some(round.view),
                Err(error) => eprintln!("Saying how Kuvo’s app stands: {error}"),
            }
        }
        if let Some(target) = round.prepare {
            let (place, wanted) = (place.clone(), target.clone());
            preparing = Some((target, Preparing(tokio::spawn(async move {
                tokio::time::sleep_until(settled).await;
                prepare(&place, &wanted).await
            }))));
        }
        tokio::select! {
            () = files.changed() => {}
            () = checks.notified() => now = true,
            () = async { match round.next { Some(next) => tokio::time::sleep(next).await, None => std::future::pending().await } } => {}
            done = async { match &mut preparing { Some((_, work)) => (&mut work.0).await, None => std::future::pending().await } } => {
                if let Some((target, _)) = preparing.take() {
                    finished = Some((target, done.unwrap_or_else(|error| Err(io::Error::other(error).into()))));
                }
            }
        }
    }
}

/// Making a version ready, stopped with the updater.
struct Preparing(JoinHandle<Result<(), prepare::Problem>>);

impl Drop for Preparing {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::Back;

    #[test]
    fn going_back_is_said_in_one_sentence() {
        let words = |from: &str, to: &str| Back { from: from.into(), to: to.into() }.words();
        assert_eq!(words("0.8.0-beta.63", "0.8.0-beta.62"), "Kuvo 0.8.0-beta.63 didn’t open, so you’re back on beta.62.");
        assert_eq!(words("0.8.0", "0.8.0-beta.62"), "Kuvo 0.8.0 didn’t open, so you’re back on 0.8.0-beta.62.");
        assert_eq!(words("0.8.1", "0.8.0"), "Kuvo 0.8.1 didn’t open, so you’re back on 0.8.0.");
    }
}
