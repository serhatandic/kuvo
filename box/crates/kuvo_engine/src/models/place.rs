//! Where OpenCode is asked for its models. Asked in a folder, it opens the folder's project: its tool
//! servers start and it stays in memory for minutes. Its own folder, which it's asked in without
//! one, says the same, but where the settings that hold differ or a provider lists by project.

use std::path::{Path, PathBuf};

use http::HeaderMap;

use super::Catalog;
use crate::{Engine, api, lifetime::Lease, proxy::DIRECTORY};

const SETTINGS: [&str; 6] = [
    "opencode.json",
    "opencode.jsonc",
    ".opencode/opencode.json",
    ".opencode/opencode.jsonc",
    ".opencode/plugin",
    ".opencode/plugins",
];

/// `directory` where OpenCode has to be asked in it, else its own folder (none named).
pub(super) async fn asked_in<'a>(engine: &Engine, lease: &Lease, directory: &'a str) -> &'a str {
    if directory.is_empty() || !lease.opens(&api::folder_header(directory)).await {
        return "";
    }
    if differs(engine, directory).await {
        return directory;
    }
    match engine.catalogs.get(engine, lease, "", false).await {
        Some(catalog) if !catalog.lists_by_project() => "",
        // (It couldn't say: the folder itself does.)
        _ => directory,
    }
}

async fn differs(engine: &Engine, directory: &str) -> bool {
    let (folder, own) = (PathBuf::from(directory), engine.home.join("workspace"));
    tokio::task::spawn_blocking(move || settings_over(&folder) != settings_over(&own)).await.unwrap_or(true)
}

/// The settings and plugins that hold in `folder`: its own, and those of every folder it's in.
fn settings_over(folder: &Path) -> Vec<PathBuf> {
    let folder = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
    folder
        .ancestors()
        .flat_map(|above| SETTINGS.iter().map(move |name| above.join(name)))
        .filter(|place| place.exists())
        .collect()
}

impl Catalog {
    /// GitLab offers what the project's own group is given, and its default.
    fn lists_by_project(&self) -> bool {
        self.account("gitlab").is_some_and(|account| !account.connections.is_empty())
    }
}

/// The headers to ask for models with, for a request made in the folder `headers` name.
pub(crate) async fn list_headers(engine: &Engine, lease: &Lease, headers: &HeaderMap) -> HeaderMap {
    let folder = headers.get(DIRECTORY).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let folder = percent_encoding::percent_decode_str(folder).decode_utf8_lossy();
    api::folder_header(asked_in(engine, lease, &folder).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_folder_is_asked_only_where_other_settings_hold_than_in_opencodes_own() {
        let root = tempfile::tempdir().unwrap();
        let (home, outside) = (root.path().join("me"), root.path().join("disk/app"));
        let own = home.join(".kuvo-code/workspace");
        let project = home.join("project");
        let inner = project.join("web/src");
        for folder in [&own, &inner, &outside] {
            fs::create_dir_all(folder).unwrap();
        }
        let same = |folder: &Path| settings_over(folder) == settings_over(&own);
        let put = |file: PathBuf| {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "{}").unwrap();
        };
        assert!(same(&inner) && same(&outside));

        // OpenCode's own programs aren't settings; settings over both hold in both, not elsewhere.
        put(home.join(".opencode/bin/opencode"));
        assert!(same(&inner) && same(&outside));
        put(home.join(".opencode/opencode.json"));
        assert!(same(&inner));
        assert!(!same(&outside));

        for settings in ["opencode.json", "opencode.jsonc", ".opencode/opencode.json", ".opencode/plugins/mine.js"] {
            put(project.join(settings));
            assert!(!same(&inner), "{settings}");
            fs::remove_dir_all(project.join(".opencode")).ok();
            fs::remove_file(project.join(settings)).ok();
            assert!(same(&inner));
        }
    }
}
