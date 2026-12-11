//! COMPAT(2027-03-11): Read archives retained by pre-schedule installations for legacy repair.
//! Goes when all supported peers, clients and rollback releases use the replacement.

use std::{
    io,
    path::{Path, PathBuf},
};

use kuvo_store::home::Home;
use serde::Deserialize;

use super::{ReleaseRef, read_record};

#[derive(Default, Deserialize)]
struct Offers {
    latest: Option<ReleaseRef>,
    previous: Option<ReleaseRef>,
    running: Option<ReleaseRef>,
}

impl Offers {
    fn load(root: &Path) -> Self {
        read_record(&root.join("offers.json"))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn retained(&self) -> impl Iterator<Item = &ReleaseRef> {
        [&self.latest, &self.previous, &self.running]
            .into_iter()
            .flatten()
    }
}

fn root(home: &Home) -> io::Result<PathBuf> {
    super::update_folder(
        home,
        "app-offers",
        "The app's release folder is not a directory.",
    )
}

fn folder(root: &Path, release: &ReleaseRef) -> io::Result<PathBuf> {
    release.target()?;
    Ok(root.join(format!("{}-{}", release.version, release.sha256)))
}

pub(super) fn folders(home: &Home, version: &str) -> Vec<(PathBuf, Option<super::Release>)> {
    let Ok(root) = root(home) else {
        return Vec::new();
    };
    Offers::load(&root)
        .retained()
        .filter(|release| release.version == version)
        .filter_map(|release| Some((folder(&root, release).ok()?, Some(release.target().ok()?))))
        .collect()
}
