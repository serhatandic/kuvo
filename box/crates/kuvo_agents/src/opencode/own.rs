//! The person's own MCP servers in a project that has some of the same names
//! (`project_starts::own_servers`): written down for its folder, where Kuvo's plugin in OpenCode finds
//! them (`withheld`).

use std::{fs, io, path::Path, time::{Duration, SystemTime}};

use serde_json::Value;

use crate::project_starts::{own_servers, answers::View};

/// Beside the plugin.
pub(super) const FOLDER: &str = "run/agents/opencode-own-servers";
/// Each is said anew before its folder is opened: what's older than this as the server starts is of none.
const KEPT: Duration = Duration::from_secs(3600);

/// Before `directory` is opened on the server that has projects' settings. `env`: that server's.
pub(super) fn hand_over(home: &Path, directory: &Path, view: &View, env: &kuvo_os::platform::Environment) -> io::Result<()> {
    let own = own_servers::opencode(&view.found, || {
        // (As the server is started: theirs are where OpenCode's own are.)
        let env = crate::login_path::opencode_environment(env.clone());
        kuvo_store::opencode::native_sign_in_environment(home, env).map(|env| kuvo_store::settings::native_opencode_files(&env)).unwrap_or_default()
    });
    let folder = home.join(FOLDER);
    if own.is_empty() && !super::held::handed_over(&folder, directory) {
        return Ok(());
    }
    super::held::write_for(&folder, directory, &Value::Object(own))
}

/// As the server starts, no folder is open there.
pub(super) fn forget(home: &Path) {
    let old = |file: &fs::DirEntry| file.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| SystemTime::now().duration_since(at).is_ok_and(|age| age > KEPT));
    for file in fs::read_dir(home.join(FOLDER)).into_iter().flatten().flatten().filter(old) {
        let _ = fs::remove_file(file.path());
    }
}
