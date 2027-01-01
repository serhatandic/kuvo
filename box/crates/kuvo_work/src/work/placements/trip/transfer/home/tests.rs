use super::*;
use crate::work::placements::{
    WorkSettings,
    trip::tests::{git, repo},
};
const BACK: &str = "mov_back";
const SESSION: &str = "ses_home";
pub(super) struct Trip {
    pub(super) temp: tempfile::TempDir,
    pub(super) folder: PathBuf,
    pub(super) places: Placements,
    pub(super) at: PathBuf,
    pub(super) base: PathBuf,
}
impl Trip {
    pub(super) fn new(tracked: bool) -> io::Result<Self> {
        Self::with_deletion(tracked, false)
    }
    fn with_deletion(tracked: bool, deleted: bool) -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let h = temp.path();
        let places = Placements::new(h, WorkSettings::new(h, &h.join("account"), false));
        let folder = if tracked {
            repo(h)
        } else {
            let d = h.join("plain");
            fs::create_dir(&d)?;
            d
        };
        fs::write(folder.join("page"), "before")?;
        let mut origin = Origin::example();
        origin.directory = folder.to_str().unwrap().to_owned();
        let base = root(h, &origin.trip)?;
        let at = root(h, BACK)?;
        files::create_private_dirs(&base)?;
        files::create_private_dirs(&at)?;

        let cache = base.join("base");
        if deleted {
            fs::write(folder.join("draft"), "draft")?;
        }
        let before = capture(&folder, &cache, &Disk::default())?;
        sending::retain_base(&folder, &cache, &before, None)?;
        let mut row = Record {
            origin: Some(origin),
            identity: identity(&folder)?,
            from: "Lab".into(),
            stays: None,
            version: 1,
            peer: encode(&[1; 32]),
            sessions: vec![SESSION.into()],
            folder: folder.clone(),
            source: true,
            created: now(),
            ready: true,
            home: false,
        };
        write(&base.with_extension("json"), &row)?;
        write(&base.join("base.json"), &before)?;
        row.source = false;
        row.home = true;
        write(&at.with_extension("json"), &row)?;
        files::write_new(&at.join("admitted"), &[])?;
        fs::write(folder.join("page"), "away")?;
        if tracked {
            fs::write(folder.join("staged"), "saved draft")?;
            git(&folder, &["add", "staged"]);
            fs::remove_file(folder.join("staged"))?;
        }
        if deleted {
            fs::remove_file(folder.join("draft"))?;
        }
        let incoming = capture(&folder, &cache, &Disk::default())?;
        write(&at.join("base.json"), &incoming)?;
        seal(
            &at,
            &base.join("base.json"),
            &row.origin.as_ref().unwrap().trip,
        )?;
        fs::write(folder.join("page"), "before")?;
        if tracked {
            git(&folder, &["rm", "--cached", "staged"]);
            fs::write(folder.join("mine"), "mine")?;
            git(&folder, &["add", "mine"]);
        }
        if deleted {
            fs::write(folder.join("draft"), "draft")?;
        }
        let here = capture(&folder, &cache, &Disk::default())?;
        Landing::new(&folder, &cache, &at.join("landing")).prepare(
            &before,
            &here,
            &incoming,
            Action::Land,
            "Lab",
        )?;
        places.show_trip(BACK, SESSION)?;
        Ok(Self {
            temp,
            places,
            folder,
            at,
            base,
        })
    }
    fn run(&self, action: &str) -> io::Result<Value> {
        land(self.temp.path(), BACK, action, "Lab")
    }
}
#[test]
fn interrupted_retry_can_complete() -> io::Result<()> {
    let t = Trip::new(false)?;
    let saved = t.temp.path().join("missing");
    fs::rename(&t.folder, &saved)?;
    assert_eq!(t.run("arrive")?["state"], "waits");
    fs::rename(saved, &t.folder)?;
    resolve(&t.at, Resolution::Pending)?;
    assert_eq!(t.run("retry")?["state"], "landed");
    assert_eq!(fs::read(t.folder.join("page"))?, b"away");
    assert!(!t.places.landing_held(SESSION));
    Ok(())
}
#[test]
fn missing_disk_keeps_both_ways_forward() -> io::Result<()> {
    let t = Trip::new(false)?;
    fs::rename(&t.folder, t.temp.path().join("missing"))?;
    let reply = t.run("arrive")?;
    assert!(reply.get("files").is_none());
    assert_eq!(reply["actions"][1]["id"], "separateFolder");
    Ok(())
}
#[test]
fn broken_pointers_do_not_authorize_writes_or_hold_other_work() -> io::Result<()> {
    let t = Trip::new(false)?;
    let row = record(&t.base)?;
    files::write_atomic(&marker(t.temp.path(), &row), BACK.as_bytes())?;
    fs::remove_file(t.at.join("landing/state.json"))?;
    assert!(!t.places.landing_held(SESSION));
    previous(t.temp.path(), &row, "mov_next")?;
    assert!(t.run("retry").is_err());
    fs::remove_file(t.at.with_extension("json"))?;
    assert!(!t.places.landing_held(SESSION));
    assert_eq!(fs::read(t.folder.join("page"))?, b"before");
    Ok(())
}
#[test]
fn staged_only_files_are_named_alongside_their_folder() -> io::Result<()> {
    let t = Trip::new(true)?;
    let reply = t.run("arrive")?;
    assert_eq!(
        fs::read(staged(t.temp.path(), BACK).join("staged"))?,
        b"saved draft"
    );
    assert!(
        reply["words"]
            .as_str()
            .is_some_and(|s| s.contains("kept-files")),
        "{reply}"
    );
    Ok(())
}
#[test]
fn expiry_moves_an_older_landings_only_staged_version_out_of_the_journal() -> io::Result<()> {
    let t = Trip::new(true)?;
    let home = t.temp.path();
    t.run("arrive")?;
    let folder = staged(home, BACK);
    fs::rename(&folder, t.at.join("landing/staged"))?;
    let row = record(&t.at)?;
    // A preexisting destination must keep the journal alive.
    fs::create_dir(&folder)?;
    assert!(t.places.expire_trip(BACK, &row, now() + WEEK + 1).is_err());
    fs::remove_dir(&folder)?;
    assert!(t.places.expire_trip(BACK, &row, now() + WEEK + 1)?);
    fs::remove_dir_all(&t.at)?;
    assert_eq!(fs::read(folder.join("staged"))?, b"saved draft");
    Ok(())
}

// The fixture starts as a landing. A visiting copy carries a comparison
// point in place of the landing's seal.
fn make_visitor(t: &Trip, row: &Record) -> io::Result<()> {
    write(&t.at.with_extension("json"), row)?;
    write(&t.at.join("visitor"), &Point::Departure(row.origin.as_ref().unwrap().trip.clone()))
}
#[test]
fn retirement_keeps_only_history_missing_at_home_and_on_remotes() -> io::Result<()> {
    for case in ["detached", "stash", "older stash", "tag", "rewritten", "fetched", "pushed", "ordinary", "missing base"] {
        let t = Trip::new(true)?;
        let mut row = record(&t.at)?;
        row.folder = t.at.join("work");
        fs::rename(&t.folder, &row.folder)?;
        row.home = false;
        make_visitor(&t, &row)?;
        let work = &row.folder;
        match case {
            "detached" | "tag" => {
                git(work, &["checkout", "--detach"]);
                git(work, &["commit", "-qm", "Only here"]);
                if case == "tag" {
                    git(work, &["tag", "-a", "saved", "-m", "Saved"]);
                    git(work, &["checkout", "main"]);
                }
            }
            "stash" | "older stash" => {
                git(work, &["stash", "push"]);
                if case == "older stash" {
                    fs::write(work.join("page"), "second change")?;
                    git(work, &["stash", "push"]);
                    git(work, &["update-ref", "refs/remotes/peer/saved", "refs/stash"]);
                }
            }
            "rewritten" => { git(work, &["commit", "--amend", "-qm", "Rewritten"]); }
            "fetched" | "pushed" => {
                let peer = repo(t.temp.path());
                git(&peer, &["commit", "--allow-empty", "-qm", "Upstream"]);
                git(&peer, &["tag", "release"]);
                if case == "pushed" {
                    git(work, &["checkout", "-b", "side"]);
                    git(work, &["commit", "-qm", "Shared"]);
                    git(work, &["checkout", "main"]);
                    git(&peer, &["fetch", work.to_str().unwrap(), "side:side"]);
                }
                git(work, &["remote", "add", "peer", peer.to_str().unwrap()]);
                git(work, &["fetch", "peer"]);
                assert_eq!(git(work, &["rev-parse", "release"]), git(&peer, &["rev-parse", "HEAD"]));
            }
            "missing base" => {
                let path = t.at.join("base.json");
                let mut base: Snapshot = read(&path)?;
                base.git.as_mut().unwrap().head = Some("1".repeat(40));
                write(&path, &base)?;
            }
            _ => { git(work, &["commit", "-qm", "Going home"]); }
        }
        retire_copy(t.temp.path(), BACK, &row)?;
        // A fast-forward on this computer does not prove it happened at home.
        let shared = matches!(case, "fetched" | "pushed");
        assert_eq!(work.exists(), !shared, "{case}");
    }
    Ok(())
}
#[test]
fn an_unborn_branch_alone_does_not_keep_a_copy() -> io::Result<()> {
    let t = Trip::new(true)?;
    let mut row = record(&t.at)?;
    row.folder = t.at.join("work");
    row.home = false;
    fs::create_dir(&row.folder)?;
    git(&row.folder, &["init", "-q", "-b", "main"]);
    row.identity = identity(&row.folder)?;
    make_visitor(&t, &row)?;
    let shot = capture(&row.folder, &t.at.join("base"), &Disk::default())?;
    write(&t.at.join("base.json"), &shot)?;
    assert!(retire_copy(t.temp.path(), BACK, &row)?.is_some());
    Ok(())
}
#[test]
fn a_visiting_branch_survives_retirement_and_a_restart() -> io::Result<()> {
    let t = Trip::new(true)?;
    let mut row = record(&t.at)?;
    row.folder = t.at.join("work");
    fs::rename(&t.folder, &row.folder)?;
    row.home = false;
    make_visitor(&t, &row)?;
    let tree = t.temp.path().join("isolated");
    git(&row.folder, &["worktree", "add", "-b", "side", tree.to_str().unwrap()]);
    fs::write(tree.join("page"), "work done here")?;
    git(&tree, &["commit", "-qam", "Keep the work"]);
    git(&row.folder, &["worktree", "remove", tree.to_str().unwrap()]);
    retire_copy(t.temp.path(), BACK, &row)?;
    assert!(!t.at.join("retired").exists());
    row.created = 1;
    write(&t.at.with_extension("json"), &row)?;
    let h = t.temp.path();
    let restarted = Placements::new(h, WorkSettings::new(h, &h.join("account"), false));
    restarted.sweep_trips();
    assert_eq!(git(&row.folder, &["show", "side:page"]), "work done here");
    Ok(())
}
#[test]
fn a_visiting_checkout_stays_while_a_worktree_uses_its_git_directory() -> io::Result<()> {
    let t = Trip::new(true)?;
    let mut row = record(&t.at)?;
    row.folder = t.at.join("work");
    fs::rename(&t.folder, &row.folder)?;
    row.home = false;
    make_visitor(&t, &row)?;
    let tree = t.temp.path().join("isolated");
    git(&row.folder, &["worktree", "add", "--detach", tree.to_str().unwrap()]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    retire_copy(t.temp.path(), BACK, &row)?;
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head);
    assert!(!t.at.join("retired").exists());
    assert!(t.places.trip_at(&row.folder).is_some());
    git(&row.folder, &["worktree", "remove", tree.to_str().unwrap()]);
    // A put-away tree has no Git backlink. Restoring it still needs the base.
    let saved = |trees: Value| {
        kuvo_store::work::WORKTREES.change(&t.temp.path().join("run"), |kept| {
            *kept = Some(json!({"formatVersion": 1, "restorable": trees}));
            Ok::<_, kuvo_store::work::Error>(())
        }).unwrap();
    };
    saved(json!([{"project":row.folder,"root":tree,"branch":"side","head":head}]));
    retire_copy(t.temp.path(), BACK, &row)?;
    assert!(row.folder.exists());
    assert!(!t.at.join("retired").exists());
    assert!(t.places.trip_at(&row.folder).is_some());
    saved(json!([]));
    retire_copy(t.temp.path(), BACK, &row)?;
    assert!(!row.folder.exists());
    Ok(())
}
#[tokio::test]
async fn unreadable_git_keeps_the_copy_without_blocking_retirement_or_delete() -> io::Result<()> {
    let t = Trip::new(true)?;
    let mut row = record(&t.at)?;
    row.folder = t.at.join("work");
    fs::rename(&t.folder, &row.folder)?;
    row.home = false;
    write(&t.at.with_extension("json"), &row)?;
    // First Git itself fails, then even the folder identity changes.
    for (name, saved) in [(".git/HEAD", "saved-head"), (".git", "saved-git")] {
        fs::rename(row.folder.join(name), t.at.join(saved))?;
        assert!(t.places.leaving_files(&row.folder).await?.is_none());
        retire_copy(t.temp.path(), BACK, &row)?;
        assert!(row.folder.exists());
        assert!(!t.at.join("retired").exists());
    }
    Ok(())
}
#[test]
fn a_first_visit_recovers_the_installed_snapshot_before_requesting_another_pack() -> io::Result<()> {
    let t = Trip::new(false)?;
    let mut row = record(&t.base)?;
    let origin = row.origin.clone().unwrap();
    let visitor = t.temp.path().join("visitor");
    let at = root(&visitor, &origin.trip)?;
    row.folder = at.join("work");
    row.source = false;
    row.sessions.clear();
    row.ready = false;
    row.identity.clear();
    row.peer = origin.computer.clone();
    fs::create_dir_all(&row.folder)?;
    write(&at.with_extension("json"), &row)?;
    let archive = t.temp.path().join("pack");
    let cache = t.base.join("base");
    let pack = capture(&t.folder, &cache, &Disk::default())?.pack(&t.folder, &cache, None, &archive)?;
    let offer = Offer {
        id: origin.trip.clone(), origin: Some(origin.clone()), pass: 0, last: true,
        pack, sessions: vec![], basis: None, seed: None, stays: None,
    };
    let installed = || start::installed(&at, &row.peer, &origin.directory);
    assert!(!installed()?);
    let stamp = receive_copy(&at, &offer, &archive, None)?;
    // Crash before saving ready. The pack expires and both sides change.
    fs::remove_file(&archive)?;
    fs::write(t.folder.join("page"), "new at home")?;
    fs::write(row.folder.join("draft"), "mine")?;
    assert!(start::installed(&at, "another", &origin.directory).is_err());
    assert!(start::installed(&at, &row.peer, "another").is_err());
    fs::rename(&row.folder, at.join("saved"))?;
    fs::create_dir(&row.folder)?;
    fs::write(row.folder.join("other"), "unrelated")?;
    assert!(installed().is_err());
    assert!(!record(&at)?.ready);
    fs::rename(&row.folder, at.join("unrelated"))?;
    fs::rename(at.join("saved"), &row.folder)?;
    // An older visitor may have already asked for a different pack.
    // Its source can then be comparing against a different snapshot.
    let other = capture(&t.folder, &cache, &Disk::default())?.pack(&t.folder, &cache, None, &archive)?;
    assert_ne!(other, offer.pack);
    let pull = at.join("pull");
    fs::create_dir(&pull)?;
    let part = pull.join(format!("{}.part", other.id));
    fs::rename(&archive, &part)?;
    assert!(installed().is_err());
    assert!(!record(&at)?.ready);
    assert!(settings::settle(&visitor, &row.peer, &origin.trip, false, None).is_err());
    assert!(part.exists());
    fs::remove_file(part)?;
    assert!(installed()?, "retry would request a different pack");
    assert!(record(&at)?.ready);
    assert_eq!(record(&at)?.identity, stamp);
    assert_eq!(fs::read(row.folder.join("page"))?, b"before");
    assert_eq!(fs::read(row.folder.join("draft"))?, b"mine");
    assert!(!at.join("admitted").exists());
    Ok(())
}

#[test]
fn retirement_reuses_the_recorded_time() -> io::Result<()> {
    let t = Trip::new(false)?;
    let mut row = record(&t.at)?;
    row.folder = t.at.join("work");
    fs::rename(&t.folder, &row.folder)?;
    row.home = false;
    files::write_new(&t.at.join("retired"), b"123")?;
    for _ in 0..2 {
        retire_copy(t.temp.path(), BACK, &row)?;
    }
    assert_eq!(
        fs::read(t.temp.path().join("trash/123000-trip-mov_back/work/page"))?,
        b"before"
    );
    Ok(())
}

#[test]
fn an_interrupted_retirement_cannot_authorize_a_later_commit() -> io::Result<()> {
    let t = Trip::new(true)?;
    let mut row = record(&t.at)?;
    row.home = false;
    row.folder = t.at.join("work");
    fs::rename(&t.folder, &row.folder)?;
    make_visitor(&t, &row)?;
    files::write_new(&t.at.join("retired"), b"123")?;
    git(&row.folder, &["commit", "-qm", "After the marker"]);
    assert!(!t.places.expire_trip(BACK, &row, WEEK + 123)?);
    assert!(row.folder.is_dir());
    assert!(!t.at.join("retired").exists());
    assert!(!t.places.expire_trip(BACK, &row, WEEK + 124)?);
    assert_eq!(git(&row.folder, &["log", "-1", "--format=%s"]), "After the marker");
    Ok(())
}
#[test]
fn expiry_never_prunes_a_live_base() -> io::Result<()> {
    let t = Trip::new(true)?;
    let r = record(&t.base)?;
    let id = &r.origin.as_ref().unwrap().trip;
    fs::remove_file(t.at.with_extension("json"))?;
    assert!(!t.places.expire_trip(id, &r, now() + 91 * 86400)?);
    let before: Snapshot = read(&t.base.join("base.json"))?;
    assert!(
        Git::plain(&t.folder, &t.base.join("base"))?
            .tree(&before.git.unwrap().work)?
            .contains_key("page")
    );
    Ok(())
}

#[test]
fn close_is_for_one_copy_and_waits_for_undo() -> io::Result<()> {
    let t = Trip::new(false)?;
    let mut row = record(&t.base)?;
    row.sessions.push("ses_second".into());
    write(&t.base.with_extension("json"), &row)?;
    let id = &row.origin.as_ref().unwrap().trip;
    assert_eq!(t.run("arrive")?["state"], "landed");
    assert!(t.places.close_child("another", id).is_err());
    assert!(!t.places.expire_trip(id, &row, now() + 100 * WEEK)?);
    for _ in 0..2 {
        t.places.close_child(&row.peer, id)?;
    }
    assert!(!t.places.expire_trip(id, &row, now() + 10)?);
    let back = record(&t.at)?;
    assert!(!t.places.expire_trip(BACK, &back, now() + 10)?);
    assert!(t.places.expire_trip(BACK, &back, now() + WEEK + 10)?);
    fs::remove_file(t.at.with_extension("json"))?;
    assert!(t.places.expire_trip(id, &row, now() + WEEK + 10)?);
    Ok(())
}
#[test]
fn a_removed_start_or_a_different_project_never_authorizes_a_return() -> io::Result<()> {
    let t = Trip::new(false)?;
    let mut row = record(&t.base)?;
    row.sessions.clear();
    write(&t.base.with_extension("json"), &row)?;
    write(&t.base.join("listed.json"), &"prj_old")?;
    let list = t.temp.path().join("box/projects.json");
    files::create_private_dirs(list.parent().unwrap())?;
    for id in [None, Some("prj_new")] {
        let projects = id
            .map(|id| json!({"directory":t.folder,"name":"website","id":id}))
            .into_iter()
            .collect::<Vec<_>>();
        write(&list, &json!({"version":1,"projects":projects}))?;
        assert_eq!(t.run("arrive")?["state"], "waits");
        assert_eq!(fs::read(t.folder.join("page"))?, b"before");
    }
    Ok(())
}

#[test]
fn a_combine_without_a_worker_can_be_undone_even_if_the_last_save_failed() -> io::Result<()> {
    let t = Trip::with_deletion(false, true)?;
    fs::write(t.folder.join("page"), "mine")?;
    assert_eq!(t.run("arrive")?["state"], "combining");
    let lock = try_file_lock(&t.at.join("combine.lock"))?;
    resolve(&t.at, Resolution::Combining { turn: "msg_attempt".into() })?;
    assert_eq!(shown(t.temp.path(), BACK)?["state"], "combining");
    drop(lock);
    // Another reader checking the card is not a running worker.
    let _reader = kuvo_store::locks::try_shared_file_lock(&t.at.join("combine.lock"))?;
    let card = shown(t.temp.path(), BACK)?;
    assert_eq!(card["state"], "waits");
    assert_eq!(card["actions"][0]["id"], "retry");
    assert_eq!(card["actions"][1]["id"], "undo");
    assert_eq!(t.run("undo")?["state"], "undone");
    assert_eq!(fs::read(t.folder.join("page"))?, b"mine");
    assert_eq!(fs::read(t.folder.join("draft"))?, b"draft");
    Ok(())
}

#[test]
fn a_lost_input_releases_the_family_before_checkout() -> io::Result<()> {
    for name in ["visitor", "base.json", "corrupt"] {
        let t = Trip::new(false)?;
        if name == "corrupt" {
            fs::write(
                t.at.join("base.json"),
                serde_json::to_vec(&Snapshot::default())?,
            )?;
        } else {
            fs::remove_file(t.at.join(name))?;
        }
        let _ = t.run("arrive");
        assert!(!t.places.landing_held(SESSION), "{name}");
        assert_eq!(fs::read(t.folder.join("page"))?, b"before");
        previous(t.temp.path(), &record(&t.base)?, "mov_next")?;
    }
    Ok(())
}
#[test]
fn accepted_does_not_depend_on_the_latest_undo_marker() -> io::Result<()> {
    let t = Trip::new(false)?;
    t.run("arrive")?;
    files::write_atomic(&marker(t.temp.path(), &record(&t.base)?), b"mov_next")?;
    assert!(t.run("arrive").is_ok());
    assert!(t.run("undo").is_err());
    Ok(())
}

#[tokio::test]
async fn a_missing_agent_waits_for_retry_after_the_switch() -> io::Result<()> {
    let t = Trip::new(false)?;
    let page = t.folder.join("page");
    fs::write(&page, "home")?;
    assert_eq!(t.run("arrive")?["state"], "combining");
    assert_eq!(t.run("arrive")?["state"], "combining");
    // No engine is attached. Ownership must still switch, leaving
    // only the files waiting for the person to retry.
    let mut updates = t.places.told.subscribe();
    t.places.activated(BACK);
    tokio::time::timeout(Duration::from_secs(5), updates.changed())
        .await
        .unwrap()
        .unwrap();
    let waiting = shown(t.temp.path(), BACK)?;
    assert_eq!(waiting["state"], "waits");
    assert_eq!(waiting["actions"][0]["id"], "retry");
    assert_eq!(waiting["actions"][1]["id"], "undo");
    assert!(waiting["why"].as_str().unwrap().contains("Sign in"));
    assert_eq!(fs::read(&page)?, b"home");
    assert_eq!(fs::read(t.at.join("landing/before/page"))?, b"before");
    assert_eq!(fs::read(t.at.join("landing/away/page"))?, b"away");
    assert!(!t.places.landing_held(SESSION));
    previous(t.temp.path(), &record(&t.base)?, "mov_next")?;
    assert_eq!(t.run("retry")?["state"], "combining");
    assert!(t.places.landing_held(SESSION));
    // A reader that saw the previous turn can still be checking its lock.
    let probe = try_file_lock(&t.at.join("combine.lock"))?;
    t.places.activated(BACK);
    tokio::task::yield_now().await;
    drop(probe);
    tokio::time::timeout(Duration::from_secs(5), updates.changed())
        .await
        .expect("the retry never got past the reader")
        .unwrap();
    let retried = shown(t.temp.path(), BACK)?;
    assert_eq!(retried["state"], "waits");
    assert_eq!(retried["why"], waiting["why"]);
    assert!(!t.places.landing_held(SESSION));
    fs::remove_file(&page)?;
    t.run("retry")?;
    t.places.activated(BACK);
    tokio::time::timeout(Duration::from_secs(5), updates.changed())
        .await
        .unwrap()
        .unwrap();
    let skipped = shown(t.temp.path(), BACK)?;
    assert_eq!(skipped["state"], "landed");
    assert_eq!(skipped["left"], json!(["page"]));
    assert!(!page.exists());
    Ok(())
}

#[test]
fn a_replaced_combine_wait_keeps_the_away_copy_for_the_undo_week() -> io::Result<()> {
    let t = Trip::new(false)?;
    fs::write(t.folder.join("page"), "home")?;
    t.run("arrive")?;
    resolve(&t.at, Resolution::Wait("Stopped.".into()))?;
    let old = record(&t.at)?;
    let latest = marker(t.temp.path(), &record(&t.base)?);
    files::write_atomic(&latest, b"mov_next")?;
    assert!(t.run("retry").is_err());
    assert!(!t.places.expire_trip(BACK, &old, now() + 10)?);
    assert_eq!(fs::read(t.at.join("landing/away/page"))?, b"away");
    assert!(t.places.expire_trip(BACK, &old, now() + WEEK + 10)?);
    assert_eq!(fs::read(latest)?, b"mov_next");
    Ok(())
}
#[tokio::test]
async fn a_reserved_separate_folder_survives_a_remount() -> io::Result<()> {
    let t = Trip::new(false)?;
    let target = t.temp.path().join("empty");
    fs::create_dir(&target)?;
    let kept = record(&t.base)?;
    files::write_atomic(&marker(t.temp.path(), &kept), BACK.as_bytes())?;
    resolve(
        &t.at,
        Resolution::Separate {
            folder: target.clone(),
            identity: "staged".into(),
            ready: false,
        },
    )?;
    // No engine in this harness. The folder must be ready before switching sessions.
    let _ = t.places.separate(BACK, &record(&t.at)?).await;
    assert_eq!(fs::read(target.join("page"))?, b"away");
    assert_eq!(fs::read(t.folder.join("page"))?, b"before");
    Ok(())
}

#[tokio::test]
async fn an_admitted_family_waits_together_and_damage_releases_every_member() -> io::Result<()> {
    let t = Trip::new(false)?;
    let family = [SESSION.to_owned(), "ses_side".into()];
    let row = record(&t.at)?;
    fs::rename(&t.folder, t.temp.path().join("disk"))?;
    t.places.admit(&row.peer, BACK, &t.at, &family).await?;
    for s in &family {
        assert!(t.places.landing_held(s));
    }
    fs::remove_file(t.at.join("visitor"))?;
    t.places.admit(&row.peer, BACK, &t.at, &family).await?;
    for s in &family {
        assert!(!t.places.landing_held(s));
    }
    fs::remove_file(t.at.with_extension("json"))?;
    t.places.admit(&row.peer, BACK, &t.at, &family).await?;
    Ok(())
}

#[tokio::test]
async fn a_landed_deletion_keeps_undo_instead_of_separation() -> io::Result<()> {
    let t = Trip::with_deletion(false, true)?;
    fs::write(t.folder.join("page"), "mine")?;
    t.run("arrive")?;
    assert!(!t.folder.join("draft").exists());
    resolve(&t.at, Resolution::Wait("Couldn’t combine.".into()))?;
    let card = shown(t.temp.path(), BACK)?;
    assert_eq!(card["actions"][0]["id"], "retry");
    assert_eq!(card["actions"][1]["id"], "undo");
    assert!(t.places.home_action(BACK, "separateFolder").await.is_err());
    assert!(matches!(journal(&t.at)?.result, Resolution::Wait(_)));
    assert_eq!(t.run("undo")?["state"], "undone");
    assert_eq!(fs::read(t.folder.join("page"))?, b"mine");
    assert_eq!(fs::read(t.folder.join("draft"))?, b"draft");
    Ok(())
}

#[test]
fn lost_incoming_content_releases_even_with_intact_snapshots() -> io::Result<()> {
    for corrupt in [false, true] {
        let t = Trip::new(false)?;
        if corrupt {
            fs::rename(&t.folder, t.temp.path().join("unmounted"))?;
            assert_eq!(t.run("arrive")?["state"], "waits");
            fs::rename(t.temp.path().join("unmounted"), &t.folder)?;
        }
        let shot: Snapshot = read(&t.at.join("base.json"))?;
        let file = t.base.join("base").join(&shot.files["page"].digest);
        if corrupt {
            fs::write(file, "bad")?;
        } else {
            fs::remove_file(file)?;
        }
        t.run(if corrupt { "retry" } else { "arrive" })?;
        assert!(matches!(journal(&t.at)?.result, Resolution::Released));
        assert!(!t.places.landing_held(SESSION));
        assert_eq!(fs::read(t.folder.join("page"))?, b"before");
        previous(t.temp.path(), &record(&t.base)?, "mov_next")?;
    }
    Ok(())
}

#[tokio::test]
async fn returned_work_expires_only_when_idle_and_unchanged() -> io::Result<()> {
    for extra in [None, Some("build/note"), Some(".env"), Some("page")] {
        let t = Trip::new(false)?;
        let home = t.temp.path();
        let mut row = record(&t.at)?;
        row.home = false;
        row.folder = t.at.join("work");
        fs::rename(&t.folder, &row.folder)?;
        write(&t.at.with_extension("json"), &row)?;
        let engine = kuvo_engine::Engine::new(home.to_owned(), Default::default()).unwrap();
        let folders = engine.folders().clone();
        t.places.attach_engine(engine);
        let sent = capture(&row.folder, &t.at.join("base"), &Disk::default())?;
        write(&returned(&t.at, "mov_done"), &sent)?;
        write(&t.at.join("visitor"), &Point::Returned("mov_done".into()))?;
        files::write_new(&t.at.join("retired"), b"123")?;
        retire_copy(home, BACK, &row)?;
        let dir = home.join("trash/123000-trip-mov_back/work");
        files::write_new(&t.at.join("closed"), &[])?;
        assert!(!t.places.expire_trip(BACK, &row, WEEK + 122)?);
        let busy = folders.enter(&dir).await?;
        assert!(!t.places.expire_trip(BACK, &row, WEEK + 123)?);
        assert!(dir.is_dir());
        drop(busy);
        if let Some(name) = extra {
            fs::create_dir_all(dir.join(name).parent().unwrap())?;
            fs::write(dir.join(name), "only here")?;
        }
        assert!(t.places.expire_trip(BACK, &row, WEEK + 123)?);
        if let Some(name) = extra {
            assert_eq!(fs::read(dir.join(name))?, b"only here");
        } else {
            assert!(!dir.exists());
        }
    }
    Ok(())
}
