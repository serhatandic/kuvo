//! Where this very app is installed, as it tells the box on its own computer (`kuvo/box/app`'s
//! `desktop`): the menu bar's Open Kuvo opens it there, and on a Mac the copy of Kuvo Helper it
//! carries is what macOS lists (docs/architecture/mac-permissions.md).

use std::path::{Path, PathBuf};

use gpui::{App, Global};
use kuvo_box::BoxClient;

/// The bundle this app runs from.
#[derive(Clone, Debug)]
pub struct ThisApp(pub PathBuf);

impl Global for ThisApp {}

impl ThisApp {
    /// This one's, or none for a program in no bundle (`cargo run`). (A test names one of its own.)
    pub fn get(cx: &App) -> Option<ThisApp> {
        cx.try_global::<ThisApp>().cloned().or_else(|| std::env::current_exe().ok().and_then(|executable| bundle_of(&executable)).map(ThisApp))
    }

    /// Tells the box, and waits until it has it. (One from before it took this refuses, and goes on as
    /// it did.)
    pub fn register(&self, client: &BoxClient) {
        if let Err(error) = client.register_desktop(&self.0.to_string_lossy(), crate::updates::version()) {
            eprintln!("Kuvo on this computer wasn't told where its app is: {error}");
        }
    }
}

/// The app bundle `executable` runs from (`<bundle>.app/Contents/MacOS/<executable>`).
fn bundle_of(executable: &Path) -> Option<PathBuf> {
    let contents = executable.parent().filter(|folder| folder.file_name().is_some_and(|name| name == "MacOS"))?.parent()?;
    let bundle = contents.parent()?;
    (contents.file_name()? == "Contents" && bundle.extension()? == "app" && bundle.is_absolute()).then(|| bundle.to_owned())
}
