//! Kuvo's own secret places in its folder (`~/.kuvo-code`): what Kuvo's browser never opens (by
//! `file://`, through a link or a redirect, or to upload), whatever a conversation may read
//! otherwise (#5588). One list, here; compared on the real path, so a link to one is the same.
//!
//! Everything else people and bots open under the folder stays open: bots' workspaces and what
//! they make, projects and worktrees, attachments, the Library, the browser's downloads, and the
//! agents' own temporary files (`run/agents/tmp`).
use std::path::{Path, PathBuf};

/// Folders kept for Kuvo alone, from the folder's top.
const FOLDERS: &[&str] = &[
    // The vault: its items and, on Linux and a Mac without Kuvo Helper, its key.
    "box/vault",
    // The box's running state: the app's loopback password (`serve.json`), the link's keys
    // (`setup.db`, `link.json`, `host.json`, `socket.key`), the agents' tool-relay and holder keys, the
    // engine's password.
    "run",
    // The desktop app's pairing identity and, on Linux, its device key.
    "desktop",
    // Integrations' sign-ins, and the keys kept for integrations, bots and older settings (what
    // Remove Kuvo clears with the agents' sign-ins).
    "integrations",
    "box/keys",
    "box/bot-keys",
    "keys",
    // Antigravity's sign-ins, in its own profile; Claude Code's tokens for accounts Kuvo added.
    "agents/antigravity/profile",
    "agents/claude/tokens",
    // OpenCode's old databases, and the sign-ins kept of them.
    "data/opencode-migration",
    // The browser's own profile (its cookies and the sites you're signed in to), and its home.
    "browser/profile",
    "browser/home",
];

/// What's open inside a folder above, from the folder's top.
const OPEN_INSIDE: &[&str] = &["run/agents/tmp"];

/// The coding agents' sign-in files Kuvo keeps for the accounts it added, anywhere in their folders
/// (`agents/<agent>`), by name (or the start of it): the same names Remove Kuvo clears.
pub const AGENT_SIGN_IN_FILES: &[&str] = &[".credentials.json", "auth.json", "acp_token.json", "oauth-token.json"];

/// The agents whose folders hold [`AGENT_SIGN_IN_FILES`].
pub const AGENTS_WITH_SIGN_INS: &[&str] = &["claude", "codex", "grok", "cursor", "antigravity"];

/// The engine's sign-ins (its providers' keys and MCP servers'), in its data folder.
const ENGINE_SIGN_IN_FILES: &[&str] = &["auth.json", "mcp-auth.json"];

/// Everything in the folder `home` that has or may have a sign-in or a key, to delete before the rest
/// where all of it goes: whole folders, more than the browser is kept out of.
pub fn first_to_erase(home: &Path) -> Vec<PathBuf> {
    // (`backup` has the backups' recovery key, `config` what engines and integrations were set up with.
    // The engine's own files are its sign-ins and databases; the worktrees beside them are folders.)
    let engine = std::fs::read_dir(home.join("data/opencode")).into_iter().flatten().flatten();
    let engine = engine.filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir())).map(|entry| entry.path());
    let folders = FOLDERS.iter().chain(&["backup", "config"]).map(|folder| home.join(folder));
    let agents = AGENTS_WITH_SIGN_INS.iter().map(|agent| home.join("agents").join(agent));
    folders.chain(agents).chain(engine).collect()
}

/// Whether `name` is `file`, or a draft or copy of it Kuvo writes beside it (`auth.json.tmp`).
pub fn starts_with_file(name: &str, file: &str) -> bool {
    name.strip_prefix(file).is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('-'))
}

/// Where `path` really is: links followed as far as it exists, and the rest as written.
pub fn real_path(path: &Path) -> Option<PathBuf> {
    let mut place = path;
    let mut parts = Vec::new();
    loop {
        if let Ok(mut real) = place.canonicalize() {
            for part in parts.iter().rev() {
                real.push(part);
            }
            return Some(real);
        }
        parts.push(place.file_name()?);
        place = place.parent()?;
    }
}

/// Kuvo's secret places in the folder `home`.
#[derive(Clone, Debug)]
pub struct SecretPlaces {
    home: Option<PathBuf>,
}

impl SecretPlaces {
    pub fn of(home: &Path) -> Self {
        Self { home: home.canonicalize().ok() }
    }

    /// Whether `path` (where it really is) is one of Kuvo's secret places. A path that can't be
    /// placed at all is one, to be safe. Places are told apart by what they are on the disk too, so
    /// a link, or another spelling of the same folder (`/System/Volumes/Data/…` on a Mac), is the
    /// same place.
    pub fn holds(&self, path: &Path) -> bool {
        let Some(home) = self.home.as_ref() else { return false };
        let Some(real) = real_path(path) else { return true };
        if let Ok(inside) = real.strip_prefix(home) {
            return Self::holds_inside(inside);
        }
        self.holds_by_identity(home, path, &real)
    }

    fn holds_inside(inside: &Path) -> bool {
        if OPEN_INSIDE.iter().any(|open| inside.starts_with(open)) {
            return false;
        }
        if FOLDERS.iter().any(|folder| inside.starts_with(folder)) {
            return true;
        }
        let name = inside.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let mut parts = inside.components();
        match (parts.next().and_then(|c| c.as_os_str().to_str()), parts.next().and_then(|c| c.as_os_str().to_str())) {
            (Some("agents"), Some(agent)) if AGENTS_WITH_SIGN_INS.contains(&agent) => {
                name.starts_with(".auth-") || AGENT_SIGN_IN_FILES.iter().any(|file| starts_with_file(name, file))
            }
            // (Only its own files: the worktrees in its folder are projects.)
            (Some("data"), Some("opencode")) => {
                inside.parent() == Some(Path::new("data/opencode")) && ENGINE_SIGN_IN_FILES.iter().any(|file| starts_with_file(name, file))
            }
            _ => false,
        }
    }

    /// A path outside the folder as written: whether one of its folders is Kuvo's folder itself,
    /// on the disk (then what's under it is placed as above).
    #[cfg(unix)]
    fn holds_by_identity(&self, home: &Path, path: &Path, real: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Ok(kuvo) = std::fs::metadata(home) else { return false };
        for written in [path, real] {
            for folder in written.ancestors().skip(1) {
                if std::fs::metadata(folder).is_ok_and(|meta| meta.dev() == kuvo.dev() && meta.ino() == kuvo.ino()) {
                    let Ok(inside) = written.strip_prefix(folder) else { continue };
                    return Self::holds_inside(inside);
                }
            }
        }
        false
    }

    #[cfg(not(unix))]
    fn holds_by_identity(&self, _: &Path, _: &Path, _: &Path) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kuvos_secret_places_are_held_and_what_people_and_bots_open_is_not() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let places = SecretPlaces::of(home);
        for secret in [
            "box/vault/unlock.key",
            "box/vault/values/v_abcdefghij",
            "run/serve.json",
            crate::link::PATH,
            crate::link::FILE,
            crate::link::RECEIPT,
            "run/setup.db-wal",
            "run/setup.db-shm",
            "run/agents/relay.json",
            "desktop/identity",
            "agents/claude/accounts/a1/.credentials.json",
            "agents/codex/accounts/a1/auth.json",
            "agents/antigravity/profile/Cookies",
            "data/opencode/auth.json",
            "browser/profile/Default/Cookies",
            "browser/home/.config/x",
        ] {
            assert!(places.holds(&home.join(secret)), "{secret} is Kuvo's");
        }
        for open in [
            "bots/bot_scout/work/report.html",
            "data/opencode/worktree/a1/brave-fox/index.html",
            "data/opencode/worktree/a1/brave-fox/auth.json",
            "run/agents/tmp/claude/page.html",
            "browser/downloads/invoice.pdf",
            "attachments/ses_1/picture.png",
            "library/notes.md",
        ] {
            assert!(!places.holds(&home.join(open)), "{open} stays open");
        }
        assert!(!places.holds(Path::new("/elsewhere/file.html")));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_secret_place_is_the_place_itself() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("run")).unwrap();
        std::fs::write(home.path().join("run/serve.json"), "{}").unwrap();
        std::os::unix::fs::symlink(home.path().join("run"), project.path().join("shortcut")).unwrap();
        assert!(SecretPlaces::of(home.path()).holds(&project.path().join("shortcut/serve.json")));
    }

    /// The same folder by another name on the disk: `/System/Volumes/Data/…` on a Mac, which
    /// `canonicalize` keeps as written.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_same_folder_spelled_another_way_is_the_same_place() {
        let home = tempfile::tempdir().unwrap();
        let kuvo = home.path().join(".kuvo-code");
        std::fs::create_dir_all(kuvo.join("run")).unwrap();
        std::fs::write(kuvo.join("run/serve.json"), "{}").unwrap();
        let real = kuvo.canonicalize().unwrap();
        let data = Path::new("/System/Volumes/Data").join(real.strip_prefix("/").unwrap());
        if data.exists() {
            assert!(SecretPlaces::of(&kuvo).holds(&data.join("run/serve.json")), "{}", data.display());
            assert!(!SecretPlaces::of(&kuvo).holds(&data.join("bots/report.html")));
        }
    }
}
