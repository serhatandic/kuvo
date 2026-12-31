//! Publication and cleanup across a hard stop and a change of version.
use super::*;

#[tokio::test]
async fn a_replaced_parent_cannot_redirect_a_rebuilt_checkout() {
    let here = Here::new().await;
    let dir = conflict(&here, "merge");
    let index = fs::read(dir.join("index")).unwrap();
    fs::remove_dir_all(&here.root).unwrap();
    let parent = here.root.parent().unwrap();
    let outside = parent.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    fs::remove_dir(parent).unwrap();
    symlink(&outside, parent).unwrap();
    let result = here.go_on(&here.root).await;
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert!(result.is_err());
    assert_eq!(fs::read(dir.join("index")).unwrap(), index);
    fs::remove_file(parent).unwrap();
    fs::create_dir(parent).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert!(dir.join("MERGE_HEAD").is_file());
}

#[tokio::test]
async fn stopping_after_checkout_leaves_one_registration_and_one_folder() {
    const STOP: &str = "KUVO_TEST_STOP_BEFORE_PUBLICATION";
    if let Some(root) = std::env::var_os(STOP) {
        let home = PathBuf::from(std::env::var_os("KUVO_TEST_RESUME_HOME").unwrap());
        let owner = on(Engine::new(home.clone(), Default::default()).unwrap(), &home);
        *owner.steps.0.lock().unwrap() = Some(Box::new(|step| {
            if step == Step::Rebuilt {
                std::process::exit(91);
            }
            false
        }));
        owner.come_back(Path::new(&root)).await.unwrap();
        panic!("checkout never reached publication");
    }
    let mut here = Here::new().await;
    let dir = conflict(&here, "merge");
    let stages = git_in(&here.root, &["ls-files", "--stage"]);
    fs::remove_dir_all(&here.root).unwrap();
    stop_before_publication(&here);
    let scratch = here.records().moving[0].aside.clone();
    write(&scratch.join("files/notes"), "edited before restart");
    here.restarted();
    here.owner.recover().await;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["ls-files", "--stage"]), stages);
    assert_eq!(fs::read_to_string(here.root.join("notes")).unwrap(), "edited before restart");
    assert!(dir.join("MERGE_HEAD").is_file());
    assert_eq!(fs::read_dir(here.root.parent().unwrap()).unwrap().count(), 1);
    here.assert_settled();
}

#[tokio::test]
async fn the_previous_reader_can_import_the_tip_after_a_prune() {
    let here = Here::new().await;
    work(&here.root);
    let tip = git_in(&here.root, &["rev-parse", "HEAD"]);
    here.away().await.unwrap();
    git_in(&here.project, &["branch", "-D", "kuvo/one"]);
    for name in git_in(&here.project, &["for-each-ref", "--format=%(refname)", "refs/kuvo/bases"]).lines() {
        if name.ends_with(tip.trim()) {
            git_in(&here.project, &["update-ref", name, "main"]);
        }
    }
    prune(&here.project);
    assert!(!git_command(&here.project).args(["cat-file", "-e", tip.trim()]).output().unwrap().status.success());
    // 0.8.0 imports only objects reachable from the snapshot parents minus every listed base.
    let row: Value = serde_json::from_slice(&fs::read(here.private().join("saved.json")).unwrap()).unwrap();
    assert_eq!(row["formatVersion"], 1);
    let bases = row["bases"].as_array().unwrap();
    assert!(bases.contains(&row["head"]));
    let snapshot = row["commit"].as_str().unwrap();
    let parents = here.saved_git(&["rev-parse", &format!("{snapshot}^@")]);
    let mut args = vec!["rev-list", "--objects", "--no-object-names"];
    args.extend(parents.lines());
    args.push("--not");
    args.extend(bases.iter().map(|base| base.as_str().unwrap()));
    assert_eq!(row.as_object().unwrap().len(), 4, "the previous reader rejects unknown fields");
    let names = here.saved_git(&args);
    assert!(names.lines().any(|id| id == tip.trim()), "previous reader excluded the pruned tip");
    assert!(!names.lines().any(|id| id == snapshot));
    // Finish that reader's import without calling the new restore code.
    fn feed(command: &mut Command, input: &[u8]) -> Vec<u8> {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        result.stdout
    }
    let pack = feed(
        git_command(&here.project).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", here.private().join("objects")).args([
            "pack-objects",
            "--quiet",
            "--stdout",
        ]),
        names.as_bytes(),
    );
    feed(git_command(&here.project).args(["index-pack", "--stdin"]), &pack);
    git_in(&here.project, &["cat-file", "-e", tip.trim()]);
    assert!(!git_command(&here.project).args(["cat-file", "-e", snapshot]).output().unwrap().status.success());
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["rev-parse", "HEAD"]), tip);
}

#[tokio::test]
async fn a_sweep_leaves_no_pins_the_previous_reader_cannot_retire() {
    let here = Here::new().await;
    work(&here.root);
    here.away().await.unwrap();
    let name = base_ref(&here);
    let other = git_in(&here.project, &["rev-parse", "kuvo/one"]);
    let target = if name.ends_with(other.trim()) { "main" } else { "kuvo/one" };
    git_in(&here.project, &["update-ref", &name, target]);
    here.sweep().await;
    assert!(!here.refs().contains("/keep-"));
    assert_eq!(git_in(&here.project, &["rev-parse", &name]), git_in(&here.project, &["rev-parse", target]));
}

#[tokio::test]
async fn expiry_leaves_an_unowned_ref_even_when_it_points_to_the_same_commit() {
    let here = Here::new().await;
    here.away().await.unwrap();
    let original = base_ref(&here);
    let (prefix, oid) = original.rsplit_once('/').unwrap();
    let foreign = format!("{prefix}/keep-{oid}");
    git_in(&here.project, &["update-ref", &foreign, oid]);
    here.go_on(&here.root).await.unwrap();
    assert!(change(here.home.path(), |records| records.returned[0].back = 1).await.is_ok());
    here.sweep().await;
    assert!(here.records().returned.is_empty());
    assert!(!here.refs().contains(&original));
    assert!(here.refs().contains(&format!("{foreign} {oid}")));
}

#[tokio::test]
async fn pruning_the_registration_after_rename_cannot_lose_the_index() {
    let mut here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    at_step(&here, Step::Renamed, async |_| {}).await;
    git_in(&here.project, &["worktree", "prune", "--expire=now"]);
    prune(&here.project);
    here.restarted();
    here.owner.recover().await;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\nstaged\n");
    assert_eq!(whole(&here.root).files, before.files);
    here.assert_settled();
}

#[tokio::test]
async fn edits_after_recording_survive_recovery_and_reopening() {
    let mut here = Here::new().await;
    work(&here.root);
    at_step(&here, Step::Recorded, async |_| {}).await;
    let aside = here.records().moving[0].aside.clone();
    write(&aside.join("notes/today.txt"), "late\n");
    write(&aside.join("added"), "late file\n");
    here.restarted();
    here.owner.recover().await;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\nstaged\n");
    assert!(
        fs::read_dir(here.root.parent().unwrap()).unwrap().any(|entry| {
            let folder = entry.unwrap().path();
            fs::read_to_string(folder.join("notes/today.txt")).as_deref().ok() == Some("late\n")
                && fs::read_to_string(folder.join("added")).as_deref().ok() == Some("late file\n")
        }),
        "late edits lost"
    );
}

fn stop_before_publication(here: &Here) {
    // No unwinding. In particular a TempDir's destructor cannot clean up for us.
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "git::worktrees::room_tests::recovery::safety::stopping_after_checkout_leaves_one_registration_and_one_folder"])
        .env("KUVO_TEST_STOP_BEFORE_PUBLICATION", &here.root)
        .env("KUVO_TEST_RESUME_HOME", here.home.path())
        .status().unwrap();
    assert_eq!(child.code(), Some(91));
    assert!(!here.root.exists());
    previous_reader(&here.kept());
}

#[tokio::test]
async fn a_stop_then_prune_keeps_the_last_reconstructed_files() {
    let mut here = Here::new().await;
    conflict(&here, "merge");
    fs::remove_dir_all(&here.root).unwrap();
    stop_before_publication(&here);
    let scratch = here.records().moving[0].aside.clone();
    write(&scratch.join("files/new"), "after the stop");
    git_in(&here.project, &["worktree", "prune", "--expire=now"]);
    prune(&here.project);
    here.restarted();
    here.owner.recover().await;
    assert!(fs::read_dir(here.root.parent().unwrap()).unwrap().any(|entry| {
        let copy = entry.unwrap().path();
        copy.join("index").is_file()
            && fs::read_to_string(copy.join("files/web/page.txt")).ok().as_deref() == Some("only staged\n")
            && fs::read_to_string(copy.join("files/new")).ok().as_deref() == Some("after the stop")
    }));
}

#[tokio::test]
async fn a_partial_aside_with_a_live_index_cannot_replace_the_complete_copy() {
    let mut here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    at_step(&here, Step::Renamed, async |_| {}).await;
    fs::remove_file(here.records().moving[0].aside.join(".env")).unwrap();
    here.restarted();
    here.owner.recover().await;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root).files, before.files);
}

#[tokio::test]
async fn a_late_staged_edit_is_reachable_after_cleanup_and_a_prune() {
    let mut here = Here::new().await;
    work(&here.root);
    at_step(&here, Step::Recorded, async |_| {}).await;
    let aside = here.records().moving[0].aside.clone();
    write(&aside.join("code.txt"), "newly staged\n");
    git_in(&aside, &["add", "code.txt"]);
    write(&aside.join("code.txt"), "newer still\n");
    here.restarted();
    here.owner.recover().await;
    git_in(&here.project, &["worktree", "prune", "--expire=now"]);
    prune(&here.project);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\nstaged\n");
    let copy = fs::read_dir(here.root.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| *path != here.root)
        .unwrap();
    assert_eq!(fs::read_to_string(copy.join("code.txt")).unwrap(), "newer still\n");
    assert_eq!(git_in(&copy, &["show", ":code.txt"]), "newly staged\n");
}

#[tokio::test]
async fn an_index_changed_between_snapshot_and_rename_survives_restart() {
    let mut here = Here::new().await;
    work(&here.root);
    let root = here.root.clone();
    let working = fs::read(root.join("code.txt")).unwrap();
    // Stage a different hunk without changing a byte of the checkout.
    let source = here.project.join("hunk");
    write(&source, "one\ncommitted\nand not\n");
    let blob = git_in(&here.project, &["hash-object", "-w", "hunk"]);
    fs::remove_file(source).unwrap();
    let (reached, mut stopped) = tokio::sync::mpsc::unbounded_channel();
    *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |step| {
        if step == Step::Kept {
            assert_eq!(git_in(&root, &["show", ":code.txt"]), "one\nstaged\n");
            git_in(&root, &["update-index", "--cacheinfo", "100644", blob.trim(), "code.txt"]);
            assert_eq!(fs::read(root.join("code.txt")).unwrap(), working);
        }
        step == Step::Renamed && reached.send(()).is_ok()
    }));
    tokio::select! {
        done = here.away() => panic!("did not reach the rename: {done:?}"),
        _ = stopped.recv() => {}
    }
    here.restarted();
    here.owner.recover().await;
    prune(&here.project);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\nstaged\n");
    let recovered = fs::read_dir(here.root.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| *path != here.root)
        .expect("the later index was unregistered");
    assert_eq!(git_in(&recovered, &["show", ":code.txt"]), "one\ncommitted\nand not\n");
}

// The previous reader retains every unrecognized field. An unrecognized
// row *inside moving* prevents entry to every empty active worktree.
fn previous_reader(kept: &Value) {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    enum Direction {
        Away,
        Gone,
        Back,
    }
    #[derive(serde::Deserialize)]
    struct PreviousMove {
        #[serde(rename = "to")]
        _to: Direction,
    }
    let mut fields = kept.as_object().unwrap().clone();
    let _: Vec<PreviousMove> = rows(&mut fields, "moving");
    assert!(!fields.contains_key("moving"), "0.8.0 cannot settle an unrelated missing checkout");
}

#[tokio::test]
async fn an_older_reader_can_reopen_an_unrelated_checkout_during_a_stopped_move() {
    let mut here = Here::new().await;
    let other = here.root.with_file_name("other");
    git_in(&here.project, &["worktree", "add", "-q", "-b", "other", other.to_str().unwrap()]);
    here.record(&other, "other").await;
    here.session("ses_other", &other, 0);
    write(&other.join("code.txt"), "second index\n");
    git_in(&other, &["add", "code.txt"]);
    fs::remove_dir_all(&other).unwrap();
    work(&here.root);
    let before = whole(&here.root);
    at_step(&here, Step::Renamed, async |_| {}).await;
    assert!(!here.root.exists() && !other.exists());
    previous_reader(&here.kept());
    // Exercise the previous reader's view. It carries unknown fields
    // through its own update, without trying to resume the newer move.
    let mut old = here.kept();
    let journal = old.as_object_mut().unwrap().remove("recovering").unwrap();
    old["unknownToReader"] = journal.clone();
    here.keep(&old);
    here.restarted();
    here.go_on(&other).await.unwrap();
    assert_eq!(git_in(&other, &["show", ":code.txt"]), "second index\n");
    let mut changed = here.kept();
    let retained = changed.as_object_mut().unwrap().remove("unknownToReader").unwrap();
    assert_eq!(retained, journal);
    changed["recovering"] = retained;
    here.keep(&changed);
    here.restarted();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

#[tokio::test]
async fn an_agreed_deletion_also_leaves_the_earlier_journal_readable() {
    let mut here = Here::new().await;
    here.lets_go().await;
    let (reached, mut stopped) = tokio::sync::mpsc::unbounded_channel();
    *here.owner.steps.0.lock().unwrap() =
        Some(Box::new(move |step| step == Step::Recorded && reached.send(()).is_ok()));
    tokio::select! {
        done = here.away_alone() => panic!("did not reach deletion: {done:?}"),
        _ = stopped.recv() => {}
    }
    assert_eq!(here.records().moving[0].to, room::To::Removing);
    previous_reader(&here.kept());
    here.restarted();
    here.owner.recover().await;
    here.assert_settled();
}
