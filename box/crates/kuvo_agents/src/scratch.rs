//! The coding agents' temporary files (`run/agents/tmp`): what each session or start left there goes
//! once nothing in it has changed for two weeks.
//!
//! Only what's known for what it is goes, and whole: a Claude Code session's folder
//! (`claude/claude-<user>/<project>/<session>`), the loose files it leaves beside them, and the
//! folder of one start of Antigravity (`antigravity/att_<id>`). One an agent that still runs has as
//! its own stays however old it is, and so does one a saved session works in, one with a Git
//! repository in it (its work may be nowhere else), and anything that can't be read through.

use std::{
    collections::HashSet,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use kuvo_store::home::Home;

use crate::{claude::is_uuid, hold::Directory, session_store::SessionStore};

/// How long nothing in it has changed.
const KEPT_FOR: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// The name one is given as it goes: a removal cut short is finished by the next, and no agent
/// finds half a folder.
const GOING: &str = ".going-";

/// What must stay.
#[derive(Default)]
struct InUse {
    /// The folders agents that run have as theirs, and those saved sessions work in, as the system
    /// names them: what they're in stays.
    folders: Vec<PathBuf>,
    /// The Claude Code sessions that run.
    sessions: HashSet<String>,
    /// A Claude Code runs that doesn't say which session is its own.
    unnamed_claude: bool,
}

impl InUse {
    fn keeps(&self, name: &str, path: &Path) -> bool {
        self.sessions.contains(name)
            || fs::canonicalize(path).map_or(true, |path| self.folders.iter().any(|folder| folder.starts_with(&path)))
    }
}

/// Lets go of what's old. Does nothing where it can't be told which agents run, or where saved
/// sessions work.
pub async fn sweep(home: &Home, sessions: &SessionStore) -> io::Result<()> {
    let (home, sessions) = (home.clone(), sessions.clone());
    // (Asked anew for each that goes: an agent may start again during the sweep.)
    kuvo_os::threads::own_thread("agent-scratch", move || {
        crate::saved_outputs::sweep(&crate::saved_outputs::root(home.root()));
        let runtime = tokio::runtime::Handle::current();
        clear(&home.run().join("agents/tmp"), SystemTime::now(), || runtime.block_on(in_use(&home, &sessions)))
    })
    .await?
}

async fn in_use(home: &Home, sessions: &SessionStore) -> io::Result<InUse> {
    let mut used = InUse::default();
    let mut folders: Vec<PathBuf> =
        sessions.every_header().await?.iter().filter_map(|header| header.directory().map(PathBuf::from)).collect();
    for record in Directory::for_home(home).retention_records().await? {
        let said = |name: &str| record.meta.get(name).and_then(serde_json::Value::as_str);
        folders.extend(said("temporary").map(PathBuf::from));
        folders.extend(record.cwd.clone());
        if !record.meta.contains_key("claudeAdapter") {
            continue;
        }
        match said("claudeSession") {
            Some(session) => _ = used.sessions.insert(session.to_owned()),
            None => used.unnamed_claude = true,
        }
        // (After `/clear` it goes on under another id than the one it was started with.)
        if let (Some(session), Some(provider)) = (said("session"), said("provider"))
            && let Some(state) = sessions.saved_state(session, provider).await?
            && let Some(current) = state.get("claudeSession").and_then(serde_json::Value::as_str)
        {
            used.sessions.insert(current.to_owned());
        }
    }
    used.folders = folders.into_iter().map(|folder| fs::canonicalize(&folder).unwrap_or(folder)).collect();
    Ok(used)
}

fn clear(folder: &Path, now: SystemTime, mut used: impl FnMut() -> io::Result<InUse>) -> io::Result<()> {
    for (name, path) in entries(&folder.join("antigravity")) {
        if (name.starts_with("att_") && old(&path, now) && !used()?.keeps(&name, &path)) || name.starts_with(GOING) {
            let_go(&name, &path);
        }
    }
    let mut free = |name: &str, path: &Path| used().map(|used| !used.unnamed_claude && !used.keeps(name, path));
    for (name, path) in entries(&folder.join("claude")) {
        let of_user = name == "claude"
            || name.strip_prefix("claude-").is_some_and(|user| !user.is_empty() && user.bytes().all(|b| b.is_ascii_digit()));
        let loose = name.starts_with("claude-") && (name.ends_with("-cwd") || name.ends_with(".zip"));
        if of_user {
            for (_, project) in entries(&path) {
                for (name, session) in entries(&project) {
                    if (is_uuid(&name) && old(&session, now) && free(&name, &session)?) || name.starts_with(GOING) {
                        let_go(&name, &session);
                    }
                }
                // (Only an empty one goes: a session's folder may be made in it any time.)
                if fs::symlink_metadata(&project).is_ok_and(|meta| meta.is_dir()) && old(&project, now) {
                    let _ = fs::remove_dir(&project);
                }
            }
        } else if loose
            && fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
            && old(&path, now)
            && free(&name, &path)?
        {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

fn let_go(name: &str, path: &Path) {
    let going = if name.starts_with(GOING) {
        path.to_owned()
    } else {
        let going = path.with_file_name(format!("{GOING}{name}"));
        // (On Windows one with an open file in it can't be renamed: it stays.)
        if fs::rename(path, &going).is_err() {
            return;
        }
        going
    };
    if let Err(error) = kuvo_os::files::remove_tree(&going) {
        eprintln!("An agent's old temporary files aren't all removed yet: {error}");
    }
}

/// The folders and files in a folder, by name: none where it's a link or can't be read.
fn entries(folder: &Path) -> Vec<(String, PathBuf)> {
    if !fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect()
}

/// Whether nothing at or under `path` has changed for `KEPT_FOR`: false where that can't be told,
/// or something in it is neither a file, a folder nor a link (a socket, say), or is a Git
/// repository's.
fn old(path: &Path, now: SystemTime) -> bool {
    if path.file_name().is_some_and(|name| name == ".git") {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else { return false };
    let aged = |at: Option<SystemTime>| at.and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > KEPT_FOR);
    if !aged(meta.modified().ok()) || !aged(arrived(&meta)) {
        return false;
    }
    if !meta.is_dir() {
        return meta.is_file() || meta.is_symlink();
    }
    fs::read_dir(path).is_ok_and(|mut inside| inside.all(|entry| entry.is_ok_and(|entry| old(&entry.path(), now))))
}

/// When it came to be here: a file unpacked or copied can say it was modified long before.
#[cfg(unix)]
fn arrived(meta: &Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(meta.ctime()).ok()?))
}

#[cfg(not(unix))]
fn arrived(meta: &Metadata) -> Option<SystemTime> {
    meta.created().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// A temporary folder where everything was made fifteen days before `now`.
    struct Fixture {
        folder: tempfile::TempDir,
        now: SystemTime,
    }

    impl Fixture {
        fn new() -> Self {
            Self { folder: tempfile::tempdir().unwrap(), now: SystemTime::now() + 15 * DAY }
        }
        fn file(&self, name: &str) -> PathBuf {
            let path = self.folder.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, name).unwrap();
            path
        }
        fn changed(&self, path: &Path, ago: Duration) {
            fs::File::options().write(true).open(path).unwrap().set_modified(self.now - ago).unwrap();
        }
        fn clear(&self, used: impl Fn() -> InUse) {
            clear(self.folder.path(), self.now, || Ok(used())).unwrap();
        }
        fn has(&self, name: &str) -> bool {
            self.folder.path().join(name).exists()
        }
    }

    #[test]
    fn what_a_session_left_goes_whole_two_weeks_after_its_last_change() {
        let made = Fixture::new();
        made.file("claude/claude-501/-app/00000000-0000-4000-8000-000000000001/tasks/one.output");
        made.file("claude/claude-501/-app/00000000-0000-4000-8000-000000000001/scratchpad/deep/notes.md");
        made.file("claude/claude-501/-gone/00000000-0000-4000-8000-000000000002/tasks/one.output");
        // One file changed lately keeps its whole session.
        made.file("claude/claude-501/-app/00000000-0000-4000-8000-000000000003/scratchpad/first.md");
        let late = made.file("claude/claude-501/-app/00000000-0000-4000-8000-000000000003/tasks/two.output");
        made.changed(&late, 13 * DAY);
        made.file("claude/claude-1a2b-cwd");
        made.file("claude/claude-skill-1-abc.zip");
        made.file("antigravity/att_00/unpacked/agy");
        // A removal an earlier pass was cut short in.
        made.file("antigravity/.going-att_01/agy");
        // What isn't known for what it is.
        let others = ["claude/catalog-settings.json", "claude/my-build/out.log", "claude/cc-socks/note", "claude/claude-501/bundled-skills/2.1.9/skill.md", "codex/file", "loose.txt"];
        for other in others {
            made.file(other);
        }

        made.clear(InUse::default);

        for gone in ["claude/claude-501/-app/00000000-0000-4000-8000-000000000001", "claude/claude-501/-gone/00000000-0000-4000-8000-000000000002", "claude/claude-1a2b-cwd",
            "claude/claude-skill-1-abc.zip", "antigravity/att_00", "antigravity/.going-att_01"] {
            assert!(!made.has(gone), "{gone} is still there");
        }
        assert_eq!(fs::read_dir(made.folder.path().join("claude/claude-501/-app")).unwrap().count(), 1);
        assert!(made.has("claude/claude-501/-app/00000000-0000-4000-8000-000000000003/scratchpad/first.md") && late.exists());
        for other in others {
            assert!(made.has(other), "{other} went");
        }
        // A project's folder goes with the pass after its last session went.
        fs::create_dir_all(made.folder.path().join("claude/claude-501/-empty")).unwrap();
        made.clear(InUse::default);
        assert!(!made.has("claude/claude-501/-empty"));
    }

    #[test]
    fn what_a_running_agent_uses_stays_however_old() {
        let made = Fixture::new();
        for name in ["claude/claude-501/-app/00000000-0000-4000-8000-000000000004/tasks/a", "claude/claude-501/-app/00000000-0000-4000-8000-000000000005/tasks/a", "antigravity/att_00/agy", "antigravity/att_01/agy"] {
            made.file(name);
        }
        let used = |unnamed_claude| {
            let folder = fs::canonicalize(made.folder.path().join("antigravity/att_00")).unwrap();
            InUse { folders: vec![folder], sessions: ["00000000-0000-4000-8000-000000000004".to_owned()].into(), unnamed_claude }
        };
        // A Claude Code that doesn't say its session: none of its sessions' folders go.
        made.clear(|| used(true));
        assert!(made.has("claude/claude-501/-app/00000000-0000-4000-8000-000000000005") && !made.has("antigravity/att_01"));
        made.clear(|| used(false));
        assert!(made.has("claude/claude-501/-app/00000000-0000-4000-8000-000000000004/tasks/a") && made.has("antigravity/att_00/agy"));
        assert!(!made.has("claude/claude-501/-app/00000000-0000-4000-8000-000000000005"));
    }

    #[test]
    fn a_folder_someone_works_in_stays_and_so_does_one_with_a_repository() {
        let made = Fixture::new();
        let session = |n: u8| format!("claude/claude-501/-app/00000000-0000-4000-8000-00000000000{n}");
        made.file(&format!("{}/scratchpad/site/index.html", session(1)));
        made.file(&format!("{}/scratchpad/clone/.git/HEAD", session(2)));
        made.file(&format!("{}/scratchpad/worktree/.git", session(3)));
        made.file(&format!("{}/scratchpad/notes.md", session(4)));
        let site = fs::canonicalize(made.folder.path().join(session(1)).join("scratchpad/site")).unwrap();
        made.clear(|| InUse { folders: vec![site.clone()], ..InUse::default() });
        assert_eq!([1, 2, 3, 4].map(|n| made.has(&session(n))), [true, true, true, false]);
    }

    /// The saved sessions' own folders are asked for, from the store the box keeps them in.
    #[tokio::test]
    async fn a_saved_session_that_rests_keeps_the_folder_it_works_in() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let works_in = folder.path().join("run/agents/tmp/claude/claude-501/-app/x/scratchpad/site");
        fs::create_dir_all(&works_in).unwrap();
        let saved = folder.path().join("agents/sessions/ses_rests");
        fs::create_dir_all(&saved).unwrap();
        fs::write(saved.join("session.json"), serde_json::json!({"id":"ses_rests","location":{"directory":works_in}}).to_string()).unwrap();
        let used = in_use(&home, &SessionStore::new(folder.path().join("agents/sessions"))).await.unwrap();
        assert!(used.keeps("x", works_in.parent().unwrap().parent().unwrap()));
        assert!(!used.keeps("y", folder.path().join("agents/sessions/ses_rests").as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_and_a_socket_keeps_its_folder() {
        let made = Fixture::new();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("yours"), "yours").unwrap();
        made.file("claude/claude-501/-app/00000000-0000-4000-8000-000000000001/tasks/a");
        std::os::unix::fs::symlink(outside.path(), made.folder.path().join("claude/claude-501/-app/00000000-0000-4000-8000-000000000001/link")).unwrap();
        std::os::unix::fs::symlink(outside.path(), made.folder.path().join("claude/claude-501/-linked")).unwrap();
        made.file("antigravity/att_00/agy");
        let _socket = std::os::unix::net::UnixListener::bind(made.folder.path().join("antigravity/att_00/s")).unwrap();
        made.clear(InUse::default);
        assert!(!made.has("claude/claude-501/-app/00000000-0000-4000-8000-000000000001"));
        assert!(outside.path().join("yours").exists());
        assert!(made.has("antigravity/att_00/agy"));
    }
}
