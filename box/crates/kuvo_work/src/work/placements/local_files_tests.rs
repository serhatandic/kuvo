//! Bringing a project's copy up to date never takes a file of the person's, nor brings back one
//! they deleted. Real repositories and packs in folders of the tests' own; what the relay does
//! (asking for a pack, pulling it) is a file copy here.

use super::*;

fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git").args(args).current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn write(folder: &Path, path: &str, words: &str) {
    let at = folder.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, words).unwrap();
}

fn read(folder: &Path, path: &str) -> Option<String> { std::fs::read_to_string(folder.join(path)).ok() }

/// A project at `source`, and its copy at `folder` as placement `plc`.
struct Copied {
    home: tempfile::TempDir,
    here: Placements,
    source: PathBuf,
    folder: PathBuf,
    /// The source runs a Kuvo from before deletions were told apart from undone edits.
    older: bool,
}

impl Copied {
    /// `files`: what the project has, committed where `is_git`.
    async fn new(is_git: bool, files: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let (source, folder) = (root.join("source"), root.join("copy"));
        std::fs::create_dir_all(&source).unwrap();
        for (path, words) in files { write(&source, path, words); }
        if is_git {
            git(&source, &["init", "-q", "-b", "main"]);
            for (name, value) in [("user.email", "t@t"), ("user.name", "T"), ("core.autocrlf", "false")] { git(&source, &["config", name, value]); }
            git(&source, &["add", "-A"]);
            git(&source, &["commit", "-q", "-m", "first"]);
        }
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let copied = Self { here: Placements::new(home.path(), WorkSettings::new(home.path(), &home.path().join("account"), false)), home, source, folder, older: false };
        copied.share_env(false);
        let first = copied.pack(&pack::Ask::default()).await;
        let applied = pack::apply(&first, &copied.staging(), &copied.folder, None, None, not_cancelled(), None).await.unwrap().unwrap();
        if is_git { git(&copied.folder, &["config", "core.autocrlf", "false"]); }
        let placement = json!({
            "id": "plc", "from": encode(&[7u8; 32]), "source": copied.source, "name": "app",
            "directory": copied.folder, "state": "copying", "how": "copy", "placed": applied.placed,
        });
        std::fs::write(file(copied.home.path()), json!({"formatVersion": 1, "placements": [placement]}).to_string()).unwrap();
        let here = Placements::new(copied.home.path(), WorkSettings::new(copied.home.path(), &copied.home.path().join("account"), false));
        Self { here, ..copied }
    }

    fn share_env(&self, copy: bool) {
        let projects = json!({"version": 1, "projects": [{"directory": self.source, "name": "app", "copyEnv": copy}]});
        std::fs::write(self.home.path().join("box/projects.json"), projects.to_string()).unwrap();
    }

    fn staging(&self) -> PathBuf { Placements::staging_for(&self.folder, "plc").unwrap() }

    fn commit(&self, paths: &[&str]) {
        git(&self.source, &[&["add", "-f", "--"], paths].concat());
        git(&self.source, &["commit", "-q", "-m", "next"]);
    }

    async fn pack(&self, ask: &pack::Ask) -> PathBuf {
        let built = pack::build(self.home.path(), self.source.to_str().unwrap(), "x", ask).await.unwrap();
        let made = pack::pack_path(self.home.path(), &built.id);
        if self.older { pack::as_older(&made, ask) } else { made }
    }

    /// The copy brought up to date with a pack from the source.
    async fn refresh(&self) -> Placement {
        let placement = self.here.update("plc", |p| p.state = State::Copying).unwrap();
        let placed = placement.placed.clone().unwrap();
        let pack = self.pack(&pack::Ask::after(Some(&placed), false)).await;
        let id = pack.file_stem().unwrap().to_string_lossy().into_owned();
        let part = self.staging().join(format!("{id}.part"));
        std::fs::create_dir_all(self.staging()).unwrap();
        std::fs::copy(&pack, &part).unwrap();
        self.here.update("plc", |p| p.pulling = Some(pack::Built { id, size: 0 }));
        self.here.copy_pulled(&placement, false, false, &self.folder, &self.staging(), &part, Some(&placed), not_cancelled()).await;
        self.here.get("plc").unwrap()
    }

    /// The copy brought up to date from the project's remote (a fast-forward).
    async fn fast_forward(&self) -> Placement {
        if !git(&self.folder, &["remote"]).contains("origin") {
            git(&self.folder, &["remote", "add", "origin", self.source.to_str().unwrap()]);
        }
        self.here.update("plc", |p| p.state = State::Checking).unwrap();
        let facts = Facts { git: true, remote: Some("origin".into()), head: Some(git(&self.source, &["rev-parse", "HEAD"])), ..Facts::default() };
        self.here.work_with("plc", Asked::Facts(facts), not_cancelled()).await;
        self.here.get("plc").unwrap()
    }

    /// Kuvo starts again: from what's kept on the disk, with the source away.
    async fn restarted(self) -> Self {
        let here = Placements::new(self.home.path(), WorkSettings::new(self.home.path(), &self.home.path().join("account"), false));
        let mut changed = here.changed();
        here.look_again();
        tokio::time::timeout(Duration::from_secs(60), async {
            while here.get("plc").unwrap().state.busy() { changed.changed().await.unwrap(); }
        }).await.unwrap();
        Self { here, ..self }
    }

    fn head(&self) -> String { git(&self.folder, &["rev-parse", "HEAD"]) }

    /// Every file in the copy, and what git says of it.
    fn all(&self) -> (std::collections::BTreeMap<PathBuf, Vec<u8>>, String) {
        let (mut files, mut folders) = (std::collections::BTreeMap::new(), vec![self.folder.clone()]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap).filter(|entry| entry.file_name() != ".git") {
                if entry.file_type().unwrap().is_dir() { folders.push(entry.path()); } else { files.insert(entry.path(), std::fs::read(entry.path()).unwrap()); }
            }
        }
        (files, format!("{} {}", self.head(), git(&self.folder, &["status", "--porcelain", "--branch"])))
    }

    async fn words(&self) -> String {
        self.here.told_one("plc", true).await.unwrap()["shown"]["words"].as_str().unwrap_or_default().to_owned()
    }
}

fn not_cancelled() -> Arc<AtomicBool> { Arc::new(AtomicBool::new(false)) }

/// A commit starts tracking what's ignored here: a file, a folder that's now a file, and a folder
/// under a name that's a file here. Whichever way it comes, all of it stays, nothing of the update
/// is put in, and the copy says what's in its way.
#[tokio::test]
async fn a_commit_that_starts_tracking_an_ignored_file_leaves_the_one_here_as_it_is() {
    for fast in [false, true] {
        for (committed, mine) in [(".env", ".env"), ("data", "data/mine.db"), ("data/seed.db", "data"), ("data/seed.db", "data/seed.db")] {
            let copied = Copied::new(true, &[("README.md", "one\n"), (".gitignore", ".env\ndata\n")]).await;
            if !fast {
                // (Kuvo's own files here, which the update changes too.)
                for path in ["README.md", "draft.txt"] { write(&copied.source, path, "draft\n"); }
                assert_eq!(copied.refresh().await.current, Some(true));
                write(&copied.source, "draft.txt", "later\n");
            }
            write(&copied.folder, mine, "mine\n");
            let before = copied.all();
            write(&copied.source, committed, "theirs\n");
            write(&copied.source, "README.md", "two\n");
            copied.commit(&["README.md", committed]);
            let ended = if fast { copied.fast_forward().await } else { copied.refresh().await };
            let case = format!("{committed} over {mine}, fast-forward: {fast}");
            assert_eq!(read(&copied.folder, mine).as_deref(), Some("mine\n"), "{case}");
            assert_eq!(copied.all(), before, "{case}");
            assert_eq!((ended.state, ended.current), (State::Ready, Some(false)), "{case}");
            assert!(copied.words().await.contains(committed.split('/').next().unwrap()), "{case}: {}", copied.words().await);

            // Moved out of the way, the update goes in.
            std::fs::rename(copied.folder.join(mine.split('/').next().unwrap()), copied.home.path().join("aside")).unwrap();
            let ended = if fast { copied.fast_forward().await } else { copied.refresh().await };
            assert_eq!(ended.current, Some(true), "{case}");
            assert_eq!(read(&copied.folder, committed).as_deref(), Some("theirs\n"), "{case}");
            assert_eq!(copied.words().await, "", "{case}");
        }
    }
}

/// The source deleted a committed file without committing that: it goes here too and stays gone
/// through later updates, and comes back once the source has it back. So does a file edited there
/// first. An older source says the same of an undone edit, so there it's as committed for one update.
#[tokio::test]
async fn a_committed_file_deleted_on_the_source_goes_here_and_stays_gone() {
    for older in [false, true] {
        let mut copied = Copied::new(true, &[("README.md", "one\n"), ("old.txt", "old\n"), ("edited.txt", "one\n")]).await;
        copied.older = older;
        write(&copied.source, "edited.txt", "two\n");
        assert_eq!(copied.refresh().await.current, Some(true));
        for path in ["old.txt", "edited.txt"] { std::fs::remove_file(copied.source.join(path)).unwrap(); }
        for words in ["two\n", "three\n"] {
            write(&copied.source, "README.md", words);
            let ended = copied.refresh().await;
            assert_eq!((ended.current, read(&copied.folder, "README.md").as_deref()), (Some(true), Some(words)), "older: {older}");
            assert_eq!(read(&copied.folder, "old.txt"), None, "older: {older}");
            let once = older && words == "two\n";
            assert_eq!(read(&copied.folder, "edited.txt").as_deref(), once.then_some("one\n"), "older: {older}");
        }
        git(&copied.source, &["checkout", "-q", "--", "."]);
        assert_eq!(copied.refresh().await.current, Some(true));
        for (path, words) in [("old.txt", "old\n"), ("edited.txt", "one\n"), ("README.md", "one\n")] {
            assert_eq!(read(&copied.folder, path).as_deref(), Some(words), "older: {older}");
        }
        assert_eq!(git(&copied.folder, &["status", "--porcelain"]), "");
    }
}

/// A file the source deleted, brought back here by the person, is this computer's own.
#[tokio::test]
async fn a_deleted_file_the_person_restores_here_stays() {
    let copied = Copied::new(true, &[("README.md", "one\n"), ("old.txt", "old\n")]).await;
    std::fs::remove_file(copied.source.join("old.txt")).unwrap();
    copied.refresh().await;
    git(&copied.folder, &["checkout", "-q", "--", "old.txt"]);
    write(&copied.source, "README.md", "two\n");
    assert_eq!(copied.refresh().await.behind_reason.as_deref(), Some("has_own_changes"));
    assert_eq!(read(&copied.folder, "old.txt").as_deref(), Some("old\n"));
}

/// A link made here, where a commit has a file or the source has a new one, and a folder that's a
/// link: never removed, and never written through.
#[cfg(unix)]
#[tokio::test]
async fn a_link_made_here_is_neither_replaced_nor_written_through() {
    for (is_git, committed) in [(true, true), (true, false), (false, false)] {
        for path in ["data", "data/a.txt"] {
            let copied = Copied::new(is_git, &[("README.md", "one\n"), (".gitignore", "data\n")]).await;
            let outside = copied.home.path().join("outside");
            write(&outside, "a.txt", "mine\n");
            std::os::unix::fs::symlink(&outside, copied.folder.join("data")).unwrap();
            write(&copied.source, path, "theirs\n");
            if committed { copied.commit(&[path]); } else { write(&copied.source, ".gitignore", "\n"); }
            let ended = copied.refresh().await;
            let case = format!("{path}, git: {is_git}, committed: {committed}");
            assert_eq!(std::fs::read_link(copied.folder.join("data")).ok(), Some(outside.clone()), "{case}");
            assert_eq!(read(&outside, "a.txt").as_deref(), Some("mine\n"), "{case}");
            assert_eq!(ended.current, Some(false), "{case}");
            assert!(copied.words().await.contains("data"), "{case}: {}", copied.words().await);
        }
    }
}

/// A committed file made a link here is a change of this computer's own.
#[cfg(unix)]
#[tokio::test]
async fn a_committed_file_made_a_link_here_is_kept() {
    let copied = Copied::new(true, &[("README.md", "one\n"), ("settings.json", "{}\n")]).await;
    std::fs::remove_file(copied.folder.join("settings.json")).unwrap();
    std::os::unix::fs::symlink("/elsewhere/settings.json", copied.folder.join("settings.json")).unwrap();
    write(&copied.source, "settings.json", "{\"new\":1}\n");
    copied.commit(&["settings.json"]);
    assert_eq!(copied.refresh().await.current, Some(false));
    assert!(std::fs::read_link(copied.folder.join("settings.json")).is_ok());
}

/// The source no longer ignores a file and hasn't committed that yet: its new file never replaces
/// the ignored one here.
#[tokio::test]
async fn a_new_file_on_the_source_never_replaces_an_ignored_one_here() {
    let copied = Copied::new(true, &[("README.md", "one\n"), (".gitignore", "local.json\n")]).await;
    write(&copied.folder, "local.json", "mine\n");
    write(&copied.source, "local.json", "theirs\n");
    write(&copied.source, ".gitignore", "\n");
    write(&copied.source, "README.md", "two\n");
    assert_eq!(copied.refresh().await.current, Some(false));
    assert_eq!(read(&copied.folder, "local.json").as_deref(), Some("mine\n"));
    assert!(copied.words().await.contains("local.json"), "{}", copied.words().await);
}

/// A file made, and one edited, after the copy was looked over and before the source's own are put
/// in: both stay.
#[tokio::test]
async fn a_file_made_or_edited_while_an_update_is_written_is_kept() {
    let copied = Copied::new(true, &[("README.md", "one\n"), ("lib.rs", "one\n")]).await;
    write(&copied.source, "lib.rs", "two\n");
    copied.commit(&["lib.rs"]);
    write(&copied.source, "lib.rs", "theirs\n");
    write(&copied.source, "new.txt", "theirs\n");
    let (mut reached, release) = pack::hold_apply_at(&copied.folder);
    let editing = async {
        tokio::time::timeout(Duration::from_secs(60), reached.recv()).await.unwrap().unwrap();
        write(&copied.folder, "new.txt", "mine\n");
        write(&copied.folder, "lib.rs", "mine\n");
        release.send(()).unwrap();
    };
    let (ended, ()) = tokio::join!(copied.refresh(), editing);
    assert_eq!(read(&copied.folder, "new.txt").as_deref(), Some("mine\n"));
    assert_eq!(read(&copied.folder, "lib.rs").as_deref(), Some("mine\n"));
    assert_eq!(ended.current, Some(false));
}

/// A `.env` Kuvo copied here and nobody changed isn't this computer's own: a commit that starts
/// tracking it goes in.
#[tokio::test]
async fn a_shared_env_file_nobody_changed_here_doesnt_hold_up_the_commit_that_tracks_it() {
    let copied = Copied::new(true, &[("README.md", "one\n"), (".gitignore", ".env\n")]).await;
    copied.share_env(true);
    write(&copied.source, ".env", "KEY=1\n");
    copied.refresh().await;
    assert_eq!(read(&copied.folder, ".env").as_deref(), Some("KEY=1\n"));
    write(&copied.source, ".env", "KEY=2\n");
    copied.commit(&[".env"]);
    assert_eq!(copied.refresh().await.current, Some(true));
    assert_eq!(read(&copied.folder, ".env").as_deref(), Some("KEY=2\n"));
    assert_eq!(git(&copied.folder, &["status", "--porcelain"]), "");
}

/// A file edited on the source, then renamed there only in the case of its letters and committed:
/// it's here under its new name, also where the disk takes both names for one.
#[tokio::test]
async fn a_rename_in_letter_case_only_keeps_the_file() {
    let copied = Copied::new(true, &[("Readme.md", "one\n"), ("lib.rs", "one\n")]).await;
    write(&copied.source, "Readme.md", "two\n");
    copied.refresh().await;
    git(&copied.source, &["mv", "Readme.md", "between"]);
    git(&copied.source, &["mv", "between", "README.md"]);
    git(&copied.source, &["commit", "-q", "-a", "-m", "renamed"]);
    assert_eq!(copied.refresh().await.current, Some(true));
    assert_eq!(read(&copied.folder, "README.md").as_deref(), Some("two\n"));
    assert_eq!(git(&copied.folder, &["status", "--porcelain"]), "");
}

/// The source goes over to a branch that this computer has under the same name with commits of its
/// own: they stay on it.
#[tokio::test]
async fn commits_made_here_on_another_branch_are_kept() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    for (name, value) in [("user.email", "t@t"), ("user.name", "T")] { git(&copied.folder, &["config", name, value]); }
    git(&copied.folder, &["checkout", "-q", "-b", "feature"]);
    write(&copied.folder, "mine.txt", "mine\n");
    git(&copied.folder, &["add", "-A"]);
    git(&copied.folder, &["commit", "-q", "-m", "mine"]);
    let mine = copied.head();
    git(&copied.folder, &["checkout", "-q", "main"]);
    git(&copied.source, &["checkout", "-q", "-b", "feature"]);
    write(&copied.source, "README.md", "two\n");
    copied.commit(&["README.md"]);
    copied.refresh().await;
    assert_eq!(git(&copied.folder, &["rev-parse", "feature"]), mine);
}

/// Kuvo stops while its own files are out of the way, before git takes the project to the commit
/// and after: once it starts again, the update goes in from what's here already. Without that (the
/// source is away), every file is back, and the next update goes in.
#[tokio::test]
async fn an_update_cut_short_goes_on_once_kuvo_starts_again() {
    for after_git in [false, true] {
        for pulled in [true, false] {
            let copied = Copied::new(true, &[("README.md", "one\n"), ("lib.rs", "one\n"), ("old.txt", "old\n")]).await;
            for path in ["README.md", "draft.txt", "gone.txt", "same.txt"] { write(&copied.source, path, "draft\n"); }
            copied.refresh().await;
            let before = copied.all();
            write(&copied.source, "lib.rs", "two\n");
            copied.commit(&["lib.rs"]);
            for path in ["README.md", "draft.txt"] { write(&copied.source, path, "later\n"); }
            for path in ["gone.txt", "old.txt"] { std::fs::remove_file(copied.source.join(path)).unwrap(); }
            let (mut reached, _release) = pack::hold_at(if after_git { &pack::APPLY_HOLD } else { &pack::ASIDE_HOLD }, &copied.folder);
            tokio::select! {
                _ = copied.refresh() => panic!("it went on"),
                held = tokio::time::timeout(Duration::from_secs(60), reached.recv()) => held.unwrap().unwrap(),
            }
            assert_eq!(read(&copied.folder, "draft.txt"), None, "moved aside");
            if !pulled {
                for entry in std::fs::read_dir(copied.staging()).unwrap().map(Result::unwrap) {
                    if entry.path().extension().is_some_and(|kind| kind == "part") { std::fs::remove_file(entry.path()).unwrap(); }
                }
            }
            let case = format!("after git: {after_git}, pulled: {pulled}");
            let copied = copied.restarted().await;
            if !pulled {
                if !after_git { assert_eq!(copied.all(), before, "{case}"); }
                for path in ["draft.txt", "gone.txt", "same.txt"] { assert_eq!(read(&copied.folder, path).as_deref(), Some("draft\n"), "{case}"); }
                assert_eq!(copied.refresh().await.current, Some(true), "{case}");
            }
            assert_eq!(copied.here.get("plc").unwrap().current, Some(true), "{case}");
            assert_eq!(copied.head(), git(&copied.source, &["rev-parse", "HEAD"]), "{case}");
            for (path, words) in [("README.md", Some("later\n")), ("lib.rs", Some("two\n")), ("draft.txt", Some("later\n")), ("same.txt", Some("draft\n")), ("gone.txt", None), ("old.txt", None)] {
                assert_eq!(read(&copied.folder, path).as_deref(), words, "{case}: {path}");
            }
            assert!(!copied.staging().exists(), "{case}");
        }
    }
}

/// Another program has a file open that the update changes, and Windows won't let it be replaced:
/// nothing of the update goes in, the copy names the file, and once it's closed the update goes in.
#[cfg(windows)]
#[tokio::test]
async fn a_file_open_in_another_program_holds_up_the_whole_update() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    for (fast, open) in [(false, "README.md"), (false, "draft.txt"), (true, "README.md")] {
        let copied = Copied::new(true, &[("README.md", "one\n"), ("lib.rs", "one\n")]).await;
        if !fast {
            write(&copied.source, "draft.txt", "draft\n");
            copied.refresh().await;
            write(&copied.source, "draft.txt", "later\n");
        }
        for path in ["README.md", "lib.rs"] { write(&copied.source, path, "two\n"); }
        copied.commit(&["README.md", "lib.rs"]);
        let before = copied.all();
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(copied.folder.join(open)).unwrap();
        let ended = if fast { copied.fast_forward().await } else { copied.refresh().await };
        assert_eq!((ended.state, ended.current), (State::Ready, Some(false)), "{open}");
        assert_eq!(copied.all(), before, "{open}");
        assert!(copied.words().await.contains(open), "{}", copied.words().await);
        drop(held);
        let ended = if fast { copied.fast_forward().await } else { copied.refresh().await };
        assert_eq!(ended.current, Some(true), "{open}");
        assert_eq!(read(&copied.folder, "lib.rs").as_deref(), Some("two\n"));
    }
}
