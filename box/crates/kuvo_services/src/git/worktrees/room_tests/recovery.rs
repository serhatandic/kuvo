//! Real checkout, Git maintenance, and session entry. Only the agent is a stand-in.
use super::*;
use std::fs;

fn prune(project: &Path) {
    git_in(project, &["reflog", "expire", "--expire=now", "--all"]);
    git_in(project, &["gc", "-q", "--prune=now"]);
}

fn base_ref(here: &Here) -> String {
    git_in(&here.project, &["for-each-ref", "--format=%(refname)", "refs/kuvo/bases"])
        .lines()
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn a_pruning_fetch_cannot_take_the_only_copy_between_sweeps() {
    let here = Here::new().await;
    let remote = here.project.with_file_name("upstream");
    git_in(&here.project, &["clone", "-q", "--bare", ".", remote.to_str().unwrap()]);
    git_in(&here.project, &["remote", "add", "--mirror=fetch", "copy", remote.to_str().unwrap()]);
    git_in(&here.root, &["checkout", "-q", "--detach"]);
    work(&here.root);
    // Pruning below deliberately clears every reflog, even the live one's.
    git_in(&here.project, &["reflog", "expire", "--expire=now", "--all"]);
    let before = whole(&here.root);
    let result =
        here.away_as(Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: true }).await;
    git_in(&here.project, &["fetch", "-q", "--prune", "--update-head-ok", "copy"]);
    prune(&here.project);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    assert!(result.unwrap_err().contains("fetch"));
    here.assert_settled();
}

#[tokio::test]
async fn fetch_destinations_covering_even_part_of_the_base_namespace_are_unsafe() {
    let here = Here::new().await;
    for spec in ["+refs/a/*:refs/kuvo/bas*s", "refs/a/*:refs/kuvo/bases/*", "+refs/a/*:refs/*"] {
        git_in(&here.project, &["config", "remote.other.fetch", spec]);
        assert!(here.away().await.unwrap_err().contains("fetch"), "{spec}");
        here.assert_settled();
    }
    git_in(&here.project, &["config", "remote.other.fetch", "+refs/*:refs/remotes/other/*"]);
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
}

#[tokio::test]
async fn a_rewrite_and_immediate_prune_cannot_take_unpublished_work() {
    let here = Here::new().await;
    git_in(&here.root, &["commit", "--allow-empty", "-qm", "local parent"]);
    work(&here.root);
    git_in(&here.root, &["tag", "local"]);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let pin = base_ref(&here);
    git_in(&here.project, &["commit", "--allow-empty", "-qm", "rewritten"]);
    let changed = git_in(&here.project, &["rev-parse", "HEAD"]);
    for name in [&*pin, "refs/heads/kuvo/one", "refs/tags/local"] {
        git_in(&here.project, &["update-ref", name, changed.trim()]);
    }
    prune(&here.project);
    assert!(
        !git_command(&here.project).args(["cat-file", "-e", before.head.trim()]).output().unwrap().status.success()
    );
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["rev-parse", "HEAD"]), before.head);
    assert_eq!(whole(&here.root).files, before.files);
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\nstaged\n");
    git_in(&here.root, &["fsck", "--no-dangling"]);
    for name in [&*pin, "refs/heads/kuvo/one", "refs/tags/local"] {
        assert_eq!(git_in(&here.project, &["rev-parse", name]), changed);
    }
    assert!(change(here.home.path(), |records| records.returned[0].back = 1).await.is_ok());
    here.sweep().await;
    assert_eq!(git_in(&here.project, &["rev-parse", &pin]), changed);
}

#[tokio::test]
async fn another_owners_symbolic_ref_survives_pin_repair_and_expiry() {
    let here = Here::new().await;
    work(&here.root);
    here.away().await.unwrap();
    let pin = base_ref(&here);
    git_in(&here.project, &["symbolic-ref", &pin, "refs/heads/kuvo/one"]);
    here.sweep().await;
    here.go_on(&here.root).await.unwrap();
    assert!(change(here.home.path(), |records| records.returned[0].back = 1).await.is_ok());
    here.sweep().await;
    assert_eq!(git_in(&here.project, &["symbolic-ref", &pin]), "refs/heads/kuvo/one\n");
}

#[tokio::test]
async fn recloning_without_the_shared_commit_keeps_the_save_until_it_is_available() {
    let mut here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let original = here.project.with_file_name("original");
    kuvo_os::files::publish_new_alone(&here.project, &original).unwrap();
    let other = here.project.with_file_name("other");
    fs::create_dir(&other).unwrap();
    git_in(&other, &["init", "-q", "-b", "main"]);
    git_in(&other, &["commit", "--allow-empty", "-qm", "different history"]);
    git_in(&other, &["clone", "-q", "--no-local", ".", here.project.to_str().unwrap()]);
    here.restarted();
    let why = here.go_on(&here.root).await.unwrap_err();
    assert!(why.contains("commits aren’t in the project"), "{why}");
    assert!(!here.root.exists());
    assert!(here.records().moving.is_empty());
    let snapshot = here.records().restorable[0].snapshot.clone().unwrap();
    assert_eq!(here.saved_git(&["show", &format!("{snapshot}:web/new page é.txt")]), "untracked\n");
    assert!(!here.refs().contains("refs/kuvo"));
    kuvo_os::files::publish_new_alone(&here.project, &here.project.with_file_name("unrelated")).unwrap();
    git_in(&original, &["clone", "-q", "--no-local", ".", here.project.to_str().unwrap()]);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

fn conflict(here: &Here, op: &str) -> PathBuf {
    write(&here.project.join("code.txt"), "upstream\n");
    git_in(&here.project, &["commit", "-qam", "upstream"]);
    write(&here.root.join("code.txt"), "local\n");
    git_in(&here.root, &["commit", "-qam", "local"]);
    assert!(!git_command(&here.root).args([op, "main"]).output().unwrap().status.success());
    assert!(!git_in(&here.root, &["ls-files", "-u"]).is_empty());
    write(&here.root.join("web/page.txt"), "only staged\n");
    git_in(&here.root, &["add", "web/page.txt"]);
    PathBuf::from(git_in(&here.root, &["rev-parse", "--absolute-git-dir"]).trim())
}

async fn resume(op: &str, index_only: bool) {
    let mut here = Here::new().await;
    let dir = conflict(&here, op);
    if index_only {
        git_in(&here.root, &["merge", "--quit"]);
    }
    let stages = git_in(&here.root, &["ls-files", "--stage"]);
    let index = fs::read(dir.join("index")).unwrap();
    let log = fs::read(dir.join("logs/HEAD")).unwrap();
    fs::remove_dir_all(&here.root).unwrap();
    assert!(here.away().await.is_err());
    assert!(here.records().moving.is_empty());
    here.restarted();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(fs::read(dir.join("index")).unwrap(), index);
    assert_eq!(fs::read(dir.join("logs/HEAD")).unwrap(), log);
    assert_eq!(git_in(&here.root, &["ls-files", "--stage"]), stages);
    assert_eq!(fs::read_to_string(here.root.join("web/page.txt")).unwrap(), "only staged\n");
    let text = fs::read_to_string(here.root.join("code.txt")).unwrap();
    assert!(text.contains("local") && text.contains("upstream"), "{text}");
    if !index_only {
        write(&here.root.join("code.txt"), "resolved\n");
        git_in(&here.root, &["add", "code.txt"]);
        git_in(&here.root, &["-c", "core.editor=true", op, "--continue"]);
        assert_eq!(git_in(&here.root, &["show", "HEAD:code.txt"]), "resolved\n");
    }
    here.assert_settled();
}

#[tokio::test]
async fn a_missing_checkout_can_continue_its_merge() {
    resume("merge", false).await;
}

#[tokio::test]
async fn a_missing_checkout_can_continue_its_rebase() {
    resume("rebase", false).await;
}

#[tokio::test]
async fn a_missing_checkout_keeps_all_stages_even_without_a_merge_head() {
    resume("merge", true).await;
}

#[tokio::test]
async fn a_missing_checkout_waits_for_the_lock_and_resumes_when_released() {
    let here = Here::new().await;
    let dir = conflict(&here, "merge");
    let lock = dir.join("index.lock");
    write(&lock, "in use");
    fs::remove_dir_all(&here.root).unwrap();
    let why = here.go_on(&here.root).await.unwrap_err();
    assert!(why.contains("index.lock"), "{why}");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "in use");
    assert!(!here.root.exists());
    fs::remove_file(lock).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert!(dir.join("MERGE_HEAD").is_file());
    assert!(!git_in(&here.root, &["ls-files", "-u"]).is_empty());
}

#[tokio::test]
async fn a_beta_ref_replaced_by_a_symbolic_name_is_never_removed() {
    let here = Here::new().await;
    let (name, snapshot) = beta_snapshot(&here).await;
    git_in(&here.project, &["update-ref", "refs/heads/other", &snapshot]);
    git_in(&here.project, &["symbolic-ref", &name, "refs/heads/other"]);
    here.sweep().await;
    assert_eq!(git_in(&here.project, &["symbolic-ref", &name]), "refs/heads/other\n");
    here.go_on(&here.root).await.unwrap();
    assert_eq!(fs::read_to_string(here.root.join("new")).unwrap(), "draft");
}

#[tokio::test]
async fn a_resolved_conflict_stays_resolved_when_its_folder_is_rebuilt() {
    let here = Here::new().await;
    let dir = conflict(&here, "merge");
    write(&here.root.join("code.txt"), "chosen resolution\n");
    git_in(&here.root, &["add", "code.txt"]);
    let index = fs::read(dir.join("index")).unwrap();
    fs::remove_dir_all(&here.root).unwrap();
    fs::create_dir(&here.root).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(fs::read(dir.join("index")).unwrap(), index);
    assert!(dir.join("MERGE_HEAD").is_file());
    assert_eq!(fs::read_to_string(here.root.join("code.txt")).unwrap(), "chosen resolution\n");
}

#[tokio::test]
async fn an_interrupted_operation_with_no_index_is_left_intact() {
    let here = Here::new().await;
    let dir = conflict(&here, "merge");
    let index = fs::read(dir.join("index")).unwrap();
    fs::remove_dir_all(&here.root).unwrap();
    fs::remove_file(dir.join("index")).unwrap();
    let why = here.go_on(&here.root).await.unwrap_err();
    assert!(why.contains("index"), "{why}");
    assert!(dir.join("MERGE_HEAD").is_file());
    assert!(!here.root.exists());
    kuvo_store::files::write_new(&dir.join("index"), &index).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert!(!git_in(&here.root, &["ls-files", "-u"]).is_empty());
}

#[tokio::test]
async fn a_retargeted_pin_does_not_need_to_be_taken_from_its_new_owner() {
    let here = Here::new().await;
    work(&here.root);
    let head = git_in(&here.root, &["rev-parse", "HEAD"]);
    here.away().await.unwrap();
    let pin = base_ref(&here);
    git_in(&here.project, &["commit", "--allow-empty", "-qm", "new owner"]);
    git_in(&here.project, &["update-ref", &pin, "main"]);
    git_in(&here.project, &["branch", "-D", "kuvo/one"]);
    here.sweep().await;
    prune(&here.project);
    assert_eq!(git_in(&here.project, &["rev-parse", &pin]), git_in(&here.project, &["rev-parse", "main"]));
    here.go_on(&here.root).await.unwrap();
    git_in(&here.project, &["cat-file", "-e", head.trim()]);
    assert_eq!(git_in(&here.root, &["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn a_deleted_side_of_a_conflict_never_hides_the_surviving_edit() {
    let here = Here::new().await;
    for (folder, deleted, edited) in
        [(&here.root, "code.txt", "web/page.txt"), (&here.project, "web/page.txt", "code.txt")]
    {
        git_in(folder, &["rm", deleted]);
        write(&folder.join(edited), "surviving edit\n");
        git_in(folder, &["commit", "-qam", "one side"]);
    }
    assert!(!git_command(&here.root).args(["merge", "main"]).output().unwrap().status.success());
    let stages = git_in(&here.root, &["ls-files", "-u"]);
    fs::remove_dir_all(&here.root).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["ls-files", "-u"]), stages);
    for path in ["code.txt", "web/page.txt"] {
        assert_eq!(fs::read_to_string(here.root.join(path)).unwrap(), "surviving edit\n");
    }
}

#[tokio::test]
async fn a_reclone_at_the_exact_tip_does_not_need_its_shallow_parents() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let original = here.project.with_file_name("original");
    kuvo_os::files::publish_new_alone(&here.project, &original).unwrap();
    git_in(
        &original,
        &["clone", "-q", "--no-local", "--depth=1", "-b", "kuvo/one", ".", here.project.to_str().unwrap()],
    );
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root).files, before.files);
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\nstaged\n");
}

#[tokio::test]
async fn an_orphan_commit_survives_rewriting_its_only_pin() {
    let here = Here::new().await;
    git_in(&here.root, &["checkout", "--orphan", "separate"]);
    git_in(&here.root, &["commit", "-qm", "separate"]);
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let pin = base_ref(&here);
    for name in [&*pin, "refs/heads/separate"] {
        git_in(&here.project, &["update-ref", name, "main"]);
    }
    prune(&here.project);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["rev-parse", "HEAD"]), before.head);
    assert_eq!(whole(&here.root).files, before.files);
}

#[tokio::test]
async fn a_mirror_can_reopen_its_existing_checkout_once_git_unlocks_it() {
    let here = Here::new().await;
    git_in(&here.project, &["config", "remote.other.fetch", "+refs/*:refs/*"]);
    let dir = PathBuf::from(git_in(&here.root, &["rev-parse", "--absolute-git-dir"]).trim());
    write(&here.root.join("code.txt"), "my change\n");
    git_in(&here.root, &["add", "code.txt"]);
    fs::remove_dir_all(&here.root).unwrap();
    write(&dir.join("HEAD.lock"), "held");
    assert!(here.go_on(&here.root).await.unwrap_err().contains("HEAD.lock"));
    fs::remove_file(dir.join("HEAD.lock")).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(fs::read_to_string(here.root.join("code.txt")).unwrap(), "my change\n");
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "my change\n");
}

mod safety;
