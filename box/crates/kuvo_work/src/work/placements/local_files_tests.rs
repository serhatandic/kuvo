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
        // (Git on Windows takes no `\\?\` path to clone into.)
        let root = kuvo_os::platform::windows_conventional_path(&root).unwrap_or(root);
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
        if is_git {
            git(&copied.folder, &["config", "core.autocrlf", "false"]);
            // (Git for Windows wrote the lines' ends its own way until then: written again.)
            if cfg!(windows) {
                git(&copied.folder, &["rm", "-r", "-q", "--cached", "."]);
                git(&copied.folder, &["reset", "-q", "--hard"]);
            }
        }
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
            // (It ends a moment after it's said to be ready.)
            while here.running.lock().unwrap().contains_key("plc") { tokio::time::sleep(Duration::from_millis(5)).await; }
        }).await.unwrap();
        Self { here, ..self }
    }

    /// An update from the source, stopped with Kuvo at `hold`.
    async fn cut_short_at(&self, hold: &pack::Holds) {
        let (mut reached, _release) = pack::hold_at(hold, &self.folder);
        tokio::select! {
            _ = self.refresh() => panic!("it went on"),
            held = tokio::time::timeout(Duration::from_secs(60), reached.recv()) => held.unwrap().unwrap(),
        }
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
        self.here.told_one("plc", true).unwrap()["shown"]["words"].as_str().unwrap_or_default().to_owned()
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
            copied.cut_short_at(if after_git { &pack::APPLY_HOLD } else { &pack::ASIDE_HOLD }).await;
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

/// Kuvo and its git are both killed while git writes: some files are as the new commit has them,
/// one is gone, and git's lock is left. None of that is taken for the person's.
#[tokio::test]
async fn an_update_cut_short_while_git_writes_goes_on_once_kuvo_starts_again() {
    let copied = Copied::new(true, &[("README.md", "one\n"), ("lib.rs", "one\n"), ("old.txt", "old\n"), ("later.rs", "one\n")]).await;
    write(&copied.source, "draft.txt", "draft\n");
    copied.refresh().await;
    for path in ["lib.rs", "later.rs", "new.rs", "README.md"] { write(&copied.source, path, "two\n"); }
    std::fs::remove_file(copied.source.join("old.txt")).unwrap();
    git(&copied.source, &["add", "-A", "--", "lib.rs", "later.rs", "new.rs", "README.md", "old.txt"]);
    git(&copied.source, &["commit", "-q", "-m", "next"]);
    write(&copied.source, "draft.txt", "later\n");
    copied.cut_short_at(&pack::ASIDE_HOLD).await;
    for path in ["lib.rs", "new.rs"] { write(&copied.folder, path, "two\n"); }
    for path in ["old.txt", "README.md"] { std::fs::remove_file(copied.folder.join(path)).unwrap(); }
    let ago = |path: PathBuf, minutes: u64| std::fs::File::options().write(true).create(true).truncate(false).open(path).unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(minutes * 60)).unwrap();
    ago(copied.staging().join("writing.json"), 60);
    ago(copied.folder.join(".git/index.lock"), 59);
    let copied = copied.restarted().await;
    assert_eq!(copied.here.get("plc").unwrap().current, Some(true));
    assert_eq!(copied.head(), git(&copied.source, &["rev-parse", "HEAD"]));
    for (path, words) in [("README.md", Some("two\n")), ("lib.rs", Some("two\n")), ("later.rs", Some("two\n")), ("new.rs", Some("two\n")), ("draft.txt", Some("later\n")), ("old.txt", None)] {
        assert_eq!(read(&copied.folder, path).as_deref(), words, "{path}");
    }
    assert_eq!(git(&copied.folder, &["status", "--porcelain"]), "?? draft.txt");
}

/// Stop, pressed after such a restart and before anything runs again, loses nothing: with Try Again
/// every file is back, and the next update goes in.
#[tokio::test]
async fn stop_after_an_update_was_cut_short_keeps_what_was_moved_aside() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    write(&copied.source, "draft.txt", "draft\n");
    copied.refresh().await;
    write(&copied.source, "draft.txt", "later\n");
    copied.cut_short_at(&pack::ASIDE_HOLD).await;
    let here = Placements::new(copied.home.path(), WorkSettings::new(copied.home.path(), &copied.home.path().join("account"), false));
    assert_eq!(here.cancel("plc").unwrap().state, State::Cancelled);
    here.update("plc", checking);
    let copied = Copied { here, ..copied }.restarted().await;
    assert_eq!(read(&copied.folder, "draft.txt").as_deref(), Some("draft\n"));
    assert_eq!(copied.refresh().await.current, Some(true));
    assert_eq!(read(&copied.folder, "draft.txt").as_deref(), Some("later\n"));
}

/// The source committed one version of a file it has other edits in, which are here already. Kuvo
/// stops once git has written the committed one: the edits are back after.
#[tokio::test]
async fn an_edited_file_whose_commit_changed_survives_a_restart() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    write(&copied.source, "README.md", "edited\n");
    copied.refresh().await;
    write(&copied.source, "README.md", "two\n");
    copied.commit(&["README.md"]);
    write(&copied.source, "README.md", "edited\n");
    copied.cut_short_at(&pack::APPLY_HOLD).await;
    assert_eq!(read(&copied.folder, "README.md").as_deref(), Some("two\n"));
    let copied = copied.restarted().await;
    assert_eq!(copied.here.get("plc").unwrap().current, Some(true));
    assert_eq!(read(&copied.folder, "README.md").as_deref(), Some("edited\n"));
    assert_eq!(copied.refresh().await.current, Some(true));
}

/// Kuvo stops once a fast-forward is in and before that's noted: the copy isn't taken for one
/// with commits of its own.
#[tokio::test]
async fn a_fast_forward_cut_short_isnt_taken_for_changes_made_here() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    write(&copied.source, "README.md", "two\n");
    copied.commit(&["README.md"]);
    let (mut reached, _release) = pack::hold_apply_at(&copied.folder);
    tokio::select! {
        _ = copied.fast_forward() => panic!("it went on"),
        held = tokio::time::timeout(Duration::from_secs(60), reached.recv()) => held.unwrap().unwrap(),
    }
    git(&copied.folder, &["merge", "-q", "--ff-only", "origin/main"]);
    let copied = copied.restarted().await;
    assert_eq!(copied.fast_forward().await.current, Some(true));
}

/// A session here staged Kuvo's files with `git add` and changed nothing in them: updates go on as
/// if it hadn't. What only the index has stays.
#[tokio::test]
async fn files_staged_here_neither_come_back_nor_hold_up_an_update() {
    for committed in [false, true] {
        let copied = Copied::new(true, &[("README.md", "one\n"), ("lib.rs", "one\n")]).await;
        for path in ["README.md", "draft.txt"] { write(&copied.source, path, "draft\n"); }
        copied.refresh().await;
        git(&copied.folder, &["add", "-A"]);
        std::fs::remove_file(copied.source.join("draft.txt")).unwrap();
        write(&copied.source, "README.md", if committed { "two\n" } else { "one\n" });
        if committed { copied.commit(&["README.md"]); }
        assert_eq!(copied.refresh().await.current, Some(true));
        assert_eq!(copied.all().0.len(), 2, "the draft is gone");
        assert_eq!(read(&copied.folder, "README.md"), read(&copied.source, "README.md"));
        assert_eq!(git(&copied.folder, &["status", "--porcelain"]), "");

        write(&copied.folder, "lib.rs", "only staged\n");
        git(&copied.folder, &["add", "lib.rs"]);
        write(&copied.folder, "lib.rs", "one\n");
        write(&copied.source, "README.md", "three\n");
        assert_eq!(copied.refresh().await.behind_reason.as_deref(), Some("staged_files"));
        assert_eq!(git(&copied.folder, &["show", ":lib.rs"]), "only staged");
    }
}

/// The source goes to another branch and back, to one it has rewritten meanwhile: the copy
/// follows on that branch, as nobody here committed to it.
#[tokio::test]
async fn a_rewritten_branch_is_followed_on_that_branch() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    git(&copied.source, &["checkout", "-q", "-b", "feature"]);
    for (branch, words) in [("feature", "two\n"), ("main", "three\n")] {
        git(&copied.source, &["checkout", "-q", branch]);
        write(&copied.source, "README.md", words);
        copied.commit(&["README.md"]);
        copied.refresh().await;
    }
    git(&copied.source, &["checkout", "-q", "feature"]);
    git(&copied.source, &["commit", "-q", "--amend", "-m", "rewritten"]);
    assert_eq!(copied.refresh().await.current, Some(true));
    assert_eq!(copied.head(), git(&copied.source, &["rev-parse", "HEAD"]));
    assert_eq!(git(&copied.folder, &["symbolic-ref", "--short", "HEAD"]), "feature");
}

/// A folder made a file on the source and the other way round, neither committed: so it is here.
#[tokio::test]
async fn a_folder_and_a_file_trade_places() {
    for committed in [false, true] {
        let mut files = vec![("README.md", "one\n")];
        if committed { files.extend([("a/x.txt", "x\n"), ("b", "b\n")]); }
        let copied = Copied::new(true, &files).await;
        for (path, words) in [("a/x.txt", "x\n"), ("b", "b\n")] { write(&copied.source, path, words); }
        assert_eq!(copied.refresh().await.current, Some(true));
        std::fs::remove_dir_all(copied.source.join("a")).unwrap();
        std::fs::remove_file(copied.source.join("b")).unwrap();
        for (path, words) in [("a", "a\n"), ("b/x.txt", "x\n")] { write(&copied.source, path, words); }
        for _ in 0..2 {
            assert_eq!(copied.refresh().await.current, Some(true), "committed: {committed}: {}", copied.words().await);
            assert_eq!((read(&copied.folder, "a").as_deref(), read(&copied.folder, "b/x.txt").as_deref()), (Some("a\n"), Some("x\n")), "committed: {committed}");
        }
    }
}

/// The person moved a folder of the copy elsewhere and linked to it: nothing in it is touched.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_moved_away_and_linked_to_is_this_computers_own() {
    let copied = Copied::new(true, &[("README.md", "one\n"), ("conf/a.txt", "one\n")]).await;
    write(&copied.source, "conf/a.txt", "two\n");
    copied.refresh().await;
    let outside = copied.home.path().join("outside");
    std::fs::rename(copied.folder.join("conf"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, copied.folder.join("conf")).unwrap();
    write(&copied.source, "conf/a.txt", "three\n");
    assert_eq!(copied.refresh().await.behind_reason.as_deref(), Some("has_own_changes"));
    assert_eq!(read(&outside, "a.txt").as_deref(), Some("two\n"));
}

/// A link the project commits, made a file or deleted on the source without committing: so it is
/// here.
#[cfg(unix)]
#[tokio::test]
async fn a_committed_link_changed_on_the_source_changes_here() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    for name in ["now-a-file", "gone"] { std::os::unix::fs::symlink("README.md", copied.source.join(name)).unwrap(); }
    copied.commit(&["now-a-file", "gone"]);
    copied.refresh().await;
    for name in ["now-a-file", "gone"] { std::fs::remove_file(copied.source.join(name)).unwrap(); }
    write(&copied.source, "now-a-file", "file\n");
    assert_eq!(copied.refresh().await.current, Some(true));
    assert!(std::fs::symlink_metadata(copied.folder.join("now-a-file")).unwrap().is_file());
    assert!(std::fs::symlink_metadata(copied.folder.join("gone")).is_err());
    assert_eq!(read(&copied.folder, "README.md").as_deref(), Some("one\n"));
}

/// Gives the copy's `sub` something in it, with a commit and a file git doesn't keep.
fn fill_submodule(folder: &Path) {
    let sub = folder.join("sub");
    write(&sub, "lib.rs", "mine\n");
    git(&sub, &["init", "-q", "-b", "main"]);
    git(&sub, &["add", "-A"]);
    git(&sub, &["-c", "user.email=t@t", "-c", "user.name=T", "commit", "-q", "-m", "sub"]);
    write(&sub, "notes.txt", "mine\n");
}

/// The source commits away a submodule that has something in it here, or puts a file in its place:
/// none of the update goes in and the copy names the folder. Once it's moved, the update goes in.
#[tokio::test]
async fn a_submodule_with_something_in_it_is_never_taken_away() {
    for fast in [false, true] {
        for file in [true, false] {
            let copied = Copied::new(true, &[("README.md", "one\n")]).await;
            let commit = copied.head();
            git(&copied.source, &["update-index", "--add", "--cacheinfo", &format!("160000,{commit},sub")]);
            git(&copied.source, &["commit", "-q", "-m", "submodule"]);
            std::fs::create_dir(copied.source.join("sub")).unwrap();
            assert_eq!(copied.refresh().await.current, Some(true));
            fill_submodule(&copied.folder);
            let before = copied.all();
            std::fs::remove_dir(copied.source.join("sub")).unwrap();
            if file { write(&copied.source, "sub", "theirs\n"); }
            write(&copied.source, "README.md", "two\n");
            git(&copied.source, &["add", "-A"]);
            git(&copied.source, &["commit", "-q", "-m", "next"]);
            let ended = if fast { copied.fast_forward().await } else { copied.refresh().await };
            let case = format!("fast-forward: {fast}, a file there: {file}");
            assert_eq!(copied.all(), before, "{case}");
            assert_eq!(ended.behind_reason.as_deref(), Some("local_files"), "{case}");
            assert!(copied.words().await.contains("would replace sub."), "{case}: {}", copied.words().await);

            std::fs::rename(copied.folder.join("sub"), copied.home.path().join("aside")).unwrap();
            assert_eq!(copied.here.told_one("plc", true).unwrap()["shown"]["action"]["id"], "retry", "{case}");
            let ended = if fast { copied.fast_forward().await } else { copied.refresh().await };
            assert_eq!(ended.current, Some(true), "{case}");
            assert_eq!(read(&copied.folder, "sub").as_deref(), file.then_some("theirs\n"), "{case}");
        }
    }
}

/// The same without a commit: the folder stays, and the rest of the update goes in.
#[tokio::test]
async fn a_submodule_replaced_without_a_commit_stays_where_its_full() {
    for full in [true, false] {
        for file in [true, false] {
            let copied = Copied::new(true, &[("README.md", "one\n")]).await;
            git(&copied.source, &["update-index", "--add", "--cacheinfo", &format!("160000,{},sub", copied.head())]);
            git(&copied.source, &["commit", "-q", "-m", "submodule"]);
            std::fs::create_dir(copied.source.join("sub")).unwrap();
            copied.refresh().await;
            if full { fill_submodule(&copied.folder); }
            std::fs::remove_dir(copied.source.join("sub")).unwrap();
            if file { write(&copied.source, "sub", "theirs\n"); }
            for words in ["two\n", "three\n"] {
                write(&copied.source, "README.md", words);
                let ended = copied.refresh().await;
                let case = format!("full: {full}, a file there: {file}");
                assert_eq!((ended.current, read(&copied.folder, "README.md").as_deref()), (Some(!full), Some(words)), "{case}: {}", copied.words().await);
                assert_eq!(read(&copied.folder, "sub/notes.txt").is_some(), full, "{case}");
                assert_eq!(read(&copied.folder, "sub").is_some(), file && !full, "{case}");
            }
        }
    }
}

/// Where a file of `name` is in a folder, however deep.
fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).ok()?.map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() { folders.push(entry.path()); } else if entry.file_name() == name { return Some(entry.path()); }
        }
    }
    None
}

/// An edit is saved just before Kuvo moves the file aside, Kuvo stops before it sees that, and
/// another file takes its place: the edit is kept, and the copy says where until it's taken.
#[tokio::test]
async fn an_edit_that_cant_go_back_after_a_restart_is_kept_and_said() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    write(&copied.source, "draft.txt", "draft\n");
    copied.refresh().await;
    write(&copied.source, "draft.txt", "later\n");
    copied.cut_short_at(&pack::ASIDE_HOLD).await;
    std::fs::write(find(&copied.staging().join("aside"), "draft.txt").unwrap(), "my edit\n").unwrap();
    write(&copied.folder, "draft.txt", "another\n");
    let copied = copied.restarted().await;
    assert_eq!(read(&copied.folder, "draft.txt").as_deref(), Some("another\n"));
    let kept = find(&copied.home.path().join("box/kept-files"), "draft.txt").expect("it's kept");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "my edit\n");
    let words = copied.words().await;
    assert!(words.contains("draft.txt") && words.contains(kept.parent().unwrap().to_str().unwrap()), "{words}");
    std::fs::write(kept.with_file_name(".DS_Store"), "finder").unwrap();
    std::fs::remove_file(kept).unwrap();
    assert!(!copied.words().await.contains("couldn’t go back"), "{}", copied.words().await);
}

/// The note of an update that was cut short can't be read, or is of something else: nothing is
/// cleaned up, and the copy says where the files are. Once they're taken from there, it goes on.
#[tokio::test]
async fn an_unreadable_note_of_an_update_never_throws_away_whats_aside() {
    for note in ["{", r#"{"from":{"head":"another","files":{}},"head":null,"files":{}}"#] {
        let copied = Copied::new(true, &[("README.md", "one\n")]).await;
        write(&copied.source, "draft.txt", "draft\n");
        copied.refresh().await;
        write(&copied.source, "draft.txt", "later\n");
        copied.cut_short_at(&pack::ASIDE_HOLD).await;
        std::fs::write(copied.staging().join("writing.json"), note).unwrap();
        let mut copied = copied;
        for _ in 0..2 {
            copied.here.update("plc", checking);
            copied = copied.restarted().await;
            let aside = find(&copied.staging().join("aside"), "draft.txt").expect("still aside");
            assert_eq!(std::fs::read_to_string(aside).unwrap(), "draft\n");
            assert_eq!(copied.here.get("plc").unwrap().state, State::Failed);
            let words = copied.words().await;
            assert!(words.contains("draft.txt") && words.contains(copied.staging().join("aside").to_str().unwrap()), "{words}");
        }
        std::fs::rename(find(&copied.staging().join("aside"), "draft.txt").unwrap(), copied.folder.join("draft.txt")).unwrap();
        // (What a file browser leaves there is nothing of the person's.)
        write(&copied.staging(), "aside/.DS_Store", "finder");
        copied.here.update("plc", checking);
        let copied = copied.restarted().await;
        assert_eq!(copied.here.get("plc").unwrap().state, State::Ready);
        assert_eq!(copied.refresh().await.current, Some(true));
        assert_eq!(read(&copied.folder, "draft.txt").as_deref(), Some("later\n"));
    }
}

/// Kuvo stopped with a file aside, and the person made its folder a link to another one that has a
/// file of that name: that one is neither removed nor replaced.
#[cfg(unix)]
#[tokio::test]
async fn an_update_cut_short_never_reaches_through_a_folder_made_a_link() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    let first = copied.head();
    write(&copied.source, "drafts/a.txt", "draft\n");
    copied.refresh().await;
    write(&copied.source, "drafts/a.txt", "committed\n");
    copied.commit(&["drafts/a.txt"]);
    write(&copied.source, "drafts/a.txt", "draft\n");
    copied.cut_short_at(&pack::APPLY_HOLD).await;
    // (As if git hadn't got to it.)
    git(&copied.folder, &["update-ref", "HEAD", &first]);
    git(&copied.folder, &["read-tree", "HEAD"]);
    std::fs::remove_dir_all(copied.folder.join("drafts")).unwrap();
    let outside = copied.home.path().join("outside");
    write(&outside, "a.txt", "mine\n");
    std::os::unix::fs::symlink(&outside, copied.folder.join("drafts")).unwrap();
    let copied = copied.restarted().await;
    assert_eq!(read(&outside, "a.txt").as_deref(), Some("mine\n"));
    assert_eq!(std::fs::read_link(copied.folder.join("drafts")).ok(), Some(outside));
}

/// Local settings in a committed file that git was told not to look at: a new version on the
/// source, committed or not, never replaces them, and the copy names the file.
#[tokio::test]
async fn an_edit_hidden_from_git_is_kept() {
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        for committed in [false, true] {
            let copied = Copied::new(true, &[("README.md", "one\n"), ("settings.json", "{}\n")]).await;
            write(&copied.folder, "settings.json", "mine\n");
            git(&copied.folder, &["update-index", flag, "settings.json"]);
            write(&copied.source, "settings.json", "theirs\n");
            if committed { copied.commit(&["settings.json"]); }
            assert_eq!(copied.refresh().await.current, Some(false), "{flag}, committed: {committed}");
            assert_eq!(read(&copied.folder, "settings.json").as_deref(), Some("mine\n"), "{flag}, committed: {committed}");
            assert!(copied.words().await.contains("settings.json"), "{}", copied.words().await);
        }
    }
}

/// A name that begins with a space is never taken for the one without it.
#[tokio::test]
async fn a_name_that_begins_with_a_space_is_its_own() {
    let copied = Copied::new(true, &[(" x", "one\n"), (".gitignore", "/x\n")]).await;
    write(&copied.folder, "x", "mine\n");
    write(&copied.source, ".gitignore", "\n");
    write(&copied.source, "x", "theirs\n");
    copied.refresh().await;
    assert_eq!(read(&copied.folder, "x").as_deref(), Some("mine\n"));

    let copied = Copied::new(true, &[(" a", "one\n"), (" b", "one\n")]).await;
    write(&copied.source, " a", "two\n");
    copied.refresh().await;
    assert_eq!(read(&copied.folder, " a").as_deref(), Some("two\n"));
    write(&copied.folder, " b", "only staged\n");
    git(&copied.folder, &["add", " b"]);
    write(&copied.folder, " b", "one\n");
    write(&copied.source, " a", "three\n");
    copied.refresh().await;
    assert_eq!(git(&copied.folder, &["show", ": b"]), "only staged");
}

fn commit_here(folder: &Path) -> String {
    write(folder, "mine.txt", "mine\n");
    git(folder, &["add", "mine.txt"]);
    git(folder, &["-c", "user.email=t@t", "-c", "user.name=T", "commit", "-q", "-m", "mine"]);
    git(folder, &["rev-parse", "HEAD"])
}

/// A session here commits after the copy was looked over and before git takes it to the new commit:
/// the update stops, and the commit stays on its branch with its files.
#[tokio::test]
async fn a_commit_made_here_meanwhile_stops_the_update() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    write(&copied.source, "draft.txt", "draft\n");
    copied.refresh().await;
    write(&copied.source, "README.md", "two\n");
    copied.commit(&["README.md"]);
    write(&copied.source, "draft.txt", "later\n");
    let (mut reached, release) = pack::hold_at(&pack::ASIDE_HOLD, &copied.folder);
    let committing = async {
        tokio::time::timeout(Duration::from_secs(60), reached.recv()).await.unwrap().unwrap();
        let mine = commit_here(&copied.folder);
        release.send(()).unwrap();
        mine
    };
    let (ended, mine) = tokio::join!(copied.refresh(), committing);
    assert_eq!(git(&copied.folder, &["rev-parse", "main"]), mine);
    assert_eq!(git(&copied.folder, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!((read(&copied.folder, "mine.txt").as_deref(), read(&copied.folder, "draft.txt").as_deref()), (Some("mine\n"), Some("draft\n")));
    assert_eq!(ended.behind_reason.as_deref(), Some("has_own_changes"));
}

/// The same in the moment git takes the copy off its branch: it goes back to the commit.
#[tokio::test]
async fn a_commit_made_as_git_leaves_the_branch_is_gone_back_to() {
    for branch in [Some("main"), None] {
        let copied = Copied::new(true, &[("README.md", "one\n")]).await;
        let was = copied.head();
        if branch.is_none() { git(&copied.folder, &["checkout", "-q", "--detach"]); }
        let mine = commit_here(&copied.folder);
        git(&copied.folder, &["checkout", "-q", "--detach", &was]);
        assert_eq!(live::committed_since(&copied.folder, branch, &was, &was).await, Ok(true));
        assert_eq!((copied.head(), read(&copied.folder, "mine.txt").as_deref()), (mine, Some("mine\n")));
        assert_eq!(git(&copied.folder, &["branch", "--show-current"]), branch.unwrap_or_default());
    }
}

/// The same just after, on no branch: the copy stays at the commit, and no branch moves over it.
#[tokio::test]
async fn a_commit_made_once_git_left_the_branch_stays_checked_out() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    let was = copied.head();
    git(&copied.folder, &["checkout", "-q", "--detach"]);
    let mine = commit_here(&copied.folder);
    assert_eq!(live::committed_since(&copied.folder, Some("main"), &was, &was).await, Ok(true));
    assert!(!live::follow(&copied.folder, "main", &was, &Default::default()).await);
    assert_eq!((copied.head(), read(&copied.folder, "mine.txt").as_deref()), (mine, Some("mine\n")));
    assert_eq!(git(&copied.folder, &["branch", "--show-current"]), "");
}

/// A commit made here in a submodule stays checked out when the source moves the submodule to
/// another one, whatever git is told to do with submodules, and the update goes in.
#[tokio::test]
async fn a_commit_made_in_a_submodule_stays_when_the_source_moves_it() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    let sub = copied.home.path().join("sub-project");
    write(&sub, "lib.rs", "one\n");
    git(&sub, &["init", "-q", "-b", "main"]);
    for words in ["one\n", "two\n"] {
        write(&sub, "lib.rs", words);
        git(&sub, &["add", "-A"]);
        git(&sub, &["-c", "user.email=t@t", "-c", "user.name=T", "commit", "-q", "-m", "sub"]);
    }
    let allow = ["-c", "protocol.file.allow=always"];
    git(&copied.source, &[&allow[..], &["submodule", "--quiet", "add", sub.to_str().unwrap(), "sub"]].concat());
    git(&copied.source.join("sub"), &["checkout", "-q", "main~1"]);
    copied.commit(&["sub", ".gitmodules"]);
    assert_eq!(copied.refresh().await.current, Some(true));
    git(&copied.folder, &[&allow[..], &["submodule", "--quiet", "update", "--init"]].concat());
    git(&copied.folder, &["config", "submodule.recurse", "true"]);
    let mine = commit_here(&copied.folder.join("sub"));
    git(&copied.source.join("sub"), &["checkout", "-q", "main"]);
    write(&copied.source, "README.md", "two\n");
    copied.commit(&["sub", "README.md"]);
    assert_eq!(copied.refresh().await.current, Some(true), "{}", copied.words().await);
    assert_eq!(git(&copied.folder.join("sub"), &["rev-parse", "HEAD"]), mine);
    assert_eq!(read(&copied.folder, "README.md").as_deref(), Some("two\n"));

    // One the copy hasn't got, from where Kuvo can't fetch it by itself.
    let next = commit_here(&copied.source.join("sub"));
    write(&copied.source, "README.md", "three\n");
    copied.commit(&["sub", "README.md"]);
    git(&copied.folder.join("sub"), &["remote", "set-url", "origin", "https://kuvo.invalid/sub"]);
    assert_ne!(next, mine);
    assert_eq!(copied.refresh().await.current, Some(true), "{}", copied.words().await);
    assert_eq!(git(&copied.folder.join("sub"), &["rev-parse", "HEAD"]), mine);
}

/// A file Kuvo put here that git is told not to look at, and nobody edited, holds nothing up.
#[tokio::test]
async fn an_unedited_file_hidden_from_git_still_goes_along() {
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        let copied = Copied::new(true, &[("README.md", "one\n"), ("settings.json", "{}\n")]).await;
        write(&copied.source, "settings.json", "theirs\n");
        copied.refresh().await;
        git(&copied.folder, &["update-index", flag, "settings.json"]);
        assert_eq!(copied.words().await, "", "{flag}");
        for (words, commit) in [("later\n", false), ("{}\n", false), ("draft\n", false), ("committed\n", true)] {
            write(&copied.source, "settings.json", words);
            if commit { copied.commit(&["settings.json"]); }
            assert_eq!(copied.refresh().await.current, Some(true), "{flag}: {words}{}", copied.words().await);
            assert_eq!(read(&copied.folder, "settings.json").as_deref(), Some(words), "{flag}");
        }
    }
}

/// Kuvo stops between the commit and the branch: once it starts again, the copy is on its branch,
/// also where the source rewrote it.
#[tokio::test]
async fn an_update_cut_short_before_the_branch_moved_ends_on_it() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    let was = copied.head();
    git(&copied.source, &["commit", "-q", "--amend", "-m", "rewritten"]);
    copied.cut_short_at(&pack::APPLY_HOLD).await;
    git(&copied.folder, &["checkout", "-q", "--detach"]);
    git(&copied.folder, &["update-ref", "refs/heads/main", &was]);
    let copied = copied.restarted().await;
    assert_eq!(copied.here.get("plc").unwrap().current, Some(true));
    assert_eq!(git(&copied.folder, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!(copied.head(), git(&copied.source, &["rev-parse", "HEAD"]));
}

/// The branch is checked out in another worktree of the copy too: it doesn't move under it.
#[tokio::test]
async fn a_branch_another_worktree_is_on_never_moves_under_it() {
    let copied = Copied::new(true, &[("README.md", "one\n")]).await;
    let was = copied.head();
    git(&copied.folder, &["worktree", "add", "-q", "-b", "feature", copied.home.path().join("other").to_str().unwrap()]);
    git(&copied.source, &["checkout", "-q", "-b", "feature"]);
    write(&copied.source, "README.md", "two\n");
    copied.commit(&["README.md"]);
    assert_eq!(copied.refresh().await.current, Some(true));
    assert_eq!(git(&copied.folder, &["rev-parse", "feature"]), was);
    assert_eq!(copied.head(), git(&copied.source, &["rev-parse", "HEAD"]));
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

#[tokio::test]
async fn a_touch_neither_rewrites_the_index_nor_sends_the_file() {
    let copied = Copied::new(true, &[("page", "a\0b"), ("other", "first"), ("staged", "first")]).await;
    write(&copied.source, "staged", "only in the index");
    git(&copied.source, &["add", "staged"]);
    write(&copied.source, "staged", "first");
    let index = copied.source.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    std::fs::File::options().write(true).open(copied.source.join("page")).unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(60)).unwrap();
    write(&copied.source, "other", "edited");
    let (files, _) = pack::working(&copied.source, true).await.unwrap();
    assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), ["other"]);
    assert_eq!(std::fs::read(index).unwrap(), before);
}
