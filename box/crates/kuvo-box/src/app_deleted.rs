//! Kuvo on a Mac whose app was deleted stops there, as Stop Kuvo on this Mac stops it, and doesn't start
//! at login any more. Nothing is deleted, and nobody is asked: the app, installed and opened again, starts
//! it with all it had. A Mac that was set up without the app never said where one is, and goes on.

use std::{io, path::Path, process::ExitCode, time::{Duration, Instant}};

use kuvo_installed_app::{APP_ID, App, mac::deleted::{Followed, Look, Stands, copies}};
use kuvo_os::process::ProcessIdentity;
use kuvo_setup::leaving::{self, Places};
use kuvo_store::home::Home;

use crate::Outcome;

/// How long an app that isn't there has to come back: updated, or put there again by hand.
const BACK: Duration = Duration::from_secs(60);
/// How long the keeper and the resident have to stop.
const STOPPING: Duration = Duration::from_secs(60);

fn look(app: &App, followed: Option<&Followed>) -> Option<Stands> {
    let own = app.folder().parent()?;
    Some(Look { disks: Path::new("/Volumes"), copies: &copies, own }.at(&app.bundle()?, followed))
}

/// Looks again each time something changes where the app is, and calls `stop` once it was deleted. (It ends
/// this resident, where it isn't in the way of an install that puts the app there again.)
pub async fn follow(app: App, stop: impl Fn() -> io::Result<()>) {
    loop {
        gone(&app, BACK).await;
        if let Err(error) = stop() {
            eprintln!("Kuvo’s app was deleted, but Kuvo couldn’t be stopped here: {error}");
        }
    }
}

/// Waits until the app was deleted, and hasn't come back within `back`.
async fn gone(app: &App, back: Duration) {
    let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    let mut followed: Option<Followed> = None;
    loop {
        let mut watched = vec![app.where_file()];
        if let Some(bundle) = app.bundle() {
            // (Again each time: an update puts another bundle there.)
            if let Some(there) = Followed::of(&bundle) {
                followed = Some(there);
            }
            watched.push(bundle);
        }
        let stands = look(app, followed.as_ref());
        if let Some(Stands::Elsewhere(places)) = &stands {
            watched.extend(places.iter().cloned());
        }
        files.set_files(watched);
        if stands == Some(Stands::Deleted) {
            tokio::time::sleep(back).await;
            if look(app, followed.as_ref()) != Some(Stands::Deleted) {
                continue;
            }
            let Some((open, _)) = app.still_open(followed.as_ref().map_or(APP_ID, Followed::id)) else { return };
            // (Deleted while it's open: once it's closed.)
            let closes = ProcessIdentity::read(open).ok().flatten().and_then(|open| open.watch_exit().ok());
            match closes {
                Some(closes) => tokio::select! {
                    _ = closes => {}
                    _ = files.changed() => {}
                },
                None => files.changed().await,
            }
            continue;
        }
        files.changed().await;
    }
}

/// `kuvo-box app-deleted`: stops Kuvo here, and takes away what starts it at login. It runs outside the
/// resident that asked, which stops with the rest.
pub fn stop(home: &Home) -> Outcome {
    // (An app that's opened meanwhile waits for this, and starts Kuvo then.)
    let Some(_changing) = leaving::changing_on_a_mac(home.root(), Duration::ZERO)? else { return Ok(ExitCode::SUCCESS) };
    let Some(app) = kuvo_keeper::app::app_of(home)? else { return Ok(ExitCode::SUCCESS) };
    if look(&app, None) != Some(Stands::Deleted) {
        return Ok(ExitCode::SUCCESS);
    }
    kuvo_keeper::pause::pause(home)?;
    let places = Places::for_home(home.root())?;
    let until = Instant::now() + STOPPING;
    // (Its mark comes first: without it, nothing has stopped yet.)
    while !home.run().join("paused").exists() || !places.still_running()?.is_empty() {
        if Instant::now() >= until {
            eprintln!("Kuvo’s app was deleted, but Kuvo is still running here.");
            return Ok(ExitCode::FAILURE);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    leaving::remove_startup(home)?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(bundle: &Path) {
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), "<dict><key>CFBundleIdentifier</key><string>run.kuvo.test.deleted</string><key>CFBundleShortVersionString</key><string>0.9.0</string><key>CFBundleExecutable</key><string>Kuvo</string></dict>").unwrap();
    }

    #[tokio::test]
    async fn kuvo_stops_only_once_its_app_was_deleted_and_stayed_away() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        for folder in [".kuvo-code/app", ".Trash", "Applications", "Tools"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let app = App::mac(root.join(".kuvo-code/app"));
        let (bundle, moved, trashed) = (root.join("Applications/Kuvo.app"), root.join("Tools/Agents.app"), root.join(".Trash/Kuvo.app"));
        let (said, mut stopped) = tokio::sync::oneshot::channel();
        const WAIT: Duration = Duration::from_millis(600);
        let follows = tokio::spawn({
            let app = App::mac(app.folder());
            async move {
                gone(&app, WAIT).await;
                said.send(()).unwrap();
            }
        });
        let mut goes_on = async |what: &str| {
            assert!(tokio::time::timeout(WAIT * 3, &mut stopped).await.is_err(), "{what}");
        };
        goes_on("set up without the app").await;
        put(&bundle);
        app.note_bundle(&bundle).unwrap();
        goes_on("the app opened").await;
        fs::rename(&bundle, &moved).unwrap();
        goes_on("moved and renamed").await;
        fs::rename(&moved, &bundle).unwrap();
        fs::rename(&bundle, root.join(".Trash/Kuvo 2.app")).unwrap();
        put(&bundle);
        goes_on("another put there by hand").await;
        fs::rename(&bundle, &moved).unwrap();
        goes_on("moved").await;
        fs::rename(&moved, &trashed).unwrap();
        tokio::time::timeout(Duration::from_secs(20), stopped).await.expect("it never stopped").unwrap();
        follows.await.unwrap();
    }
}
