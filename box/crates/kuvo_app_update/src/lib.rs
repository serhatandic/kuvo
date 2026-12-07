//! Kuvo's app, installed on Windows or Linux, updated together with its computer's own Kuvo
//! (`docs/architecture/updates-unstoppable.md`, "The installed app").
//!
//! It runs in the box, which is always the newest release's, so what's wrong with it in one release the
//! next puts right. It works beside the box's own update and never in its way: the keeper prepares,
//! switches and confirms the box as it does where there's no app, and only then is the app switched to
//! the same release. So the app is never newer than its box, and what fails here holds up nothing there.
//!
//! - [`prepare`]: a version downloaded, checked, unpacked and tried, beside the one that's open;
//! - [`desk`]: which version opens, whether it proved itself, and going back;
//! - [`journal`]: what's kept of that, so a power cut leaves it to be finished.

mod desk;
mod journal;
mod prepare;

use std::{io, sync::Arc, time::Duration};

use desk::Desk;
use kuvo_installed_app::App;
use kuvo_keeper::{SELECTOR, fleet, prepare_command::is_scratch};
#[cfg(target_os = "linux")]
use kuvo_os::platform::Platform;
use kuvo_os::watch;
use kuvo_store::home::Home;
pub use prepare::{ASKED, Lacks};
use prepare::{Place, prepare};
use tokio::{
    sync::{Notify, mpsc, oneshot, watch as latest},
    task::JoinHandle,
};

/// How the app's update stands, for the app and for your other computers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// The version that opens; none where no app is installed here.
    pub installed: Option<String>,
    /// The app that's open is older than what opens: it's to restart.
    pub waiting: Option<Waiting>,
    /// Why the app isn't as new as it could be, in a sentence for a person.
    pub said: Option<String>,
    /// A version is being made ready.
    pub preparing: bool,
    /// It was looked at since the box began: until then nothing here is known.
    pub looked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub version: String,
    /// Since when (ms).
    pub since: i64,
}

/// How long things take; a test's home has its own.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How long a version has to open and say so.
    pub proves: Duration,
    /// The wait after a first try at making one ready; each later one is twice as long, up to an hour.
    pub retries: Duration,
    /// How long after the box began nothing big is begun.
    pub settles: Duration,
}

impl Timing {
    fn here(scratch: bool) -> Self {
        let given = |name: &str, otherwise: u64| Duration::from_millis(scratch.then(|| std::env::var(name).ok()?.parse().ok()).flatten().unwrap_or(otherwise));
        Self { proves: given("KUVO_TEST_APP_PROVES", 120_000), retries: given("KUVO_TEST_APP_RETRIES", 60_000), settles: given("KUVO_TEST_APP_SETTLES", 15_000) }
    }
}

/// The app this home's Kuvo updates, there or not; none on a computer that has none of its own: a Mac,
/// whose app updates itself, and a Linux inside Windows.
pub fn app_of(home: &Home) -> io::Result<Option<App>> {
    let account = home.root().parent().ok_or_else(|| io::Error::other("Kuvo’s home has no folder"))?;
    if is_scratch(home)? {
        // (Never the account's own app: a test's or a demo's home in the account's folder has none, and one
        // that's given is in the folder a test's home is in.)
        let real = |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        if real(account) == real(&kuvo_os::platform::Account::current()?.home) {
            return Ok(None);
        }
        let given = std::env::var_os("KUVO_TEST_APP_FOLDER").map(std::path::PathBuf::from);
        let inside = |folder: &std::path::PathBuf| folder.starts_with(account) && folder.components().all(|part| part != std::path::Component::ParentDir);
        if let Some(folder) = given.filter(inside) {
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
    return Ok((Platform::current() == Platform::Linux && fleet::checked_home(home, account)).then(|| App::in_home(account)));
    #[cfg(target_os = "macos")]
    Ok(None)
}

enum Asked {
    Opened { version: String, id: u32, heard: oneshot::Sender<bool> },
    Check,
}

/// How long an answer waits for a box that just began to look at the app.
const LOOKS_FIRST: Duration = Duration::from_secs(5);

/// The app's updates on this computer, at work for as long as this is held.
pub struct Updates {
    asks: mpsc::Sender<Asked>,
    serves: Arc<Notify>,
    view: latest::Receiver<View>,
    task: JoinHandle<()>,
}

impl Drop for Updates {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Updates {
    /// Begins them for `home`'s app; none where this computer has no such app. `lacks` says what a
    /// program lacks on this computer. Nothing of it waits: the box goes on starting.
    pub fn start(home: &Home, lacks: Arc<Lacks>) -> io::Result<Option<Self>> {
        let Some(app) = app_of(home)? else { return Ok(None) };
        let scratch = is_scratch(home)?;
        let place = Arc::new(Place { scratch, home: home.clone(), app, keys: fleet::trusted_keys(home), lacks });
        let timing = Timing::here(scratch);
        let (asks, asked) = mpsc::channel(8);
        let (says, view) = latest::channel(View::default());
        let serves = Arc::new(Notify::new());
        let begins = serves.clone();
        let task = tokio::spawn(async move {
            begins.notified().await;
            run(place, timing, asked, says).await;
        });
        Ok(Some(Self { asks, serves, view, task }))
    }

    /// The box answers from here on. Nothing is looked at before: an app that can't tell the box that it's
    /// open isn't one that doesn't open.
    pub fn serves(&self) {
        self.serves.notify_one();
    }

    /// The app says it's open: its version and process. Whether it's this computer's installed app.
    pub async fn opened(&self, version: String, id: u32) -> bool {
        let (heard, hears) = oneshot::channel();
        self.asks.send(Asked::Opened { version, id, heard }).await.is_ok() && hears.await.unwrap_or(false)
    }

    /// A person asked to look for an update now.
    pub fn check(&self) {
        let _ = self.asks.try_send(Asked::Check);
    }

    pub fn view(&self) -> latest::Receiver<View> {
        self.view.clone()
    }

    /// How it stands. A box that just began looks first: that's waited for a moment, not for good.
    pub async fn now(&self) -> View {
        let mut view = self.view.clone();
        let _ = tokio::time::timeout(LOOKS_FIRST, view.wait_for(|view| view.looked)).await;
        view.borrow().clone()
    }
}

async fn run(place: Arc<Place>, timing: Timing, mut asked: mpsc::Receiver<Asked>, says: latest::Sender<View>) {
    let mut files = watch::FileSet::new(watch::WatchHub::default());
    let (home, app) = (&place.home, &place.app);
    files.set_files(vec![
        app.folder().join("current"),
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
    let mut opened: Option<(String, u32, oneshot::Sender<bool>)> = None;
    let mut finished: Option<(Arc<prepare::Target>, Result<(), prepare::Problem>)> = None;
    let mut preparing: Option<(Arc<prepare::Target>, Preparing)> = None;
    loop {
        let (busy, asks_now, says_opened, came_out) = (preparing.is_some(), std::mem::take(&mut now), opened.take(), finished.take());
        // (On a thread that may wait: the disk may be slow, and the app's lock held.)
        let looked = tokio::task::spawn_blocking(move || {
            if let Some((target, done)) = came_out {
                desk.prepared(&target, done);
            }
            let taken = says_opened.map(|(version, id, heard)| (heard, desk.opened(version, id)));
            let round = desk.round(asks_now, busy);
            (desk, round, taken)
        })
        .await;
        let (mut round, taken);
        (desk, round, taken) = match looked {
            Ok(looked) => looked,
            Err(error) => {
                eprintln!("Kuvo’s app isn’t updated until Kuvo starts again: {error}");
                return;
            }
        };
        round.view.looked = true;
        says.send_if_modified(|view| *view != round.view && { *view = round.view.clone(); true });
        // (Answered once what it changes is said too.)
        if let Some((heard, taken)) = taken {
            let _ = heard.send(taken);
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
            () = async { match round.next { Some(next) => tokio::time::sleep(next).await, None => std::future::pending().await } } => {}
            done = async { match &mut preparing { Some((_, work)) => (&mut work.0).await, None => std::future::pending().await } } => {
                if let Some((target, _)) = preparing.take() {
                    finished = Some((target, done.unwrap_or_else(|error| Err(io::Error::other(error).into()))));
                }
            }
            ask = asked.recv() => match ask {
                Some(Asked::Opened { version, id, heard }) => opened = Some((version, id, heard)),
                Some(Asked::Check) => now = true,
                None => return,
            },
        }
    }
}

/// Making a version ready, stopped with the box.
struct Preparing(JoinHandle<Result<(), prepare::Problem>>);

impl Drop for Preparing {
    fn drop(&mut self) {
        self.0.abort();
    }
}
