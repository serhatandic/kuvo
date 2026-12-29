//! What Kuvo puts away by itself and what the Storage page asks for, with real repositories in
//! folders of the tests' own. The disk's space and whether the computer is needed are the tests'.

use super::{
    auto::{Around, Stands, by_itself},
    room_tests::{DAY, Here, git_in, write},
    *,
};
use kuvo_os::files::DiskSpace;
use std::{collections::{BTreeMap, BTreeSet}, sync::atomic::{AtomicUsize, Ordering}, time::SystemTime};

const GB: u64 = 1_000_000_000;

fn plenty(_: &Path) -> Option<DiskSpace> {
    Some(DiskSpace { available: 400 * GB, total: 500 * GB })
}

impl Here {
    /// Another worktree of the project, its session last used `days` days from now.
    async fn another(&self, name: &str, days: u64) -> PathBuf {
        let root = self.root.with_file_name(name);
        git_in(&self.project, &["worktree", "add", "-q", "-b", &format!("kuvo/{name}"), root.to_str().unwrap()]);
        self.record(&root, &format!("kuvo/{name}")).await;
        self.session_used(&format!("ses_{name}"), &root, kuvo_store::now_ms_u64() + days * 86_400_000);
        root
    }

    /// A round as many days from now, on a disk with `space` and a computer `needed`.
    async fn round_in(&self, days: u32, space: &(dyn Fn(&Path) -> Option<DiskSpace> + Sync), needed: &(dyn Fn() -> bool + Sync)) -> BTreeMap<PathBuf, std::time::Instant> {
        let mut refused = BTreeMap::new();
        self.owner.round(&Around { now: SystemTime::now() + days * DAY, space, needed }, &mut refused).await;
        refused
    }
}

#[tokio::test]
async fn storage_keeps_checked_trees_as_the_session_list_moves() {
    let here = Here::new().await;
    // Old enough to need no Git lookup. Another session works outside the worktree.
    here.agents.rows.lock().unwrap().clear();
    here.session_used("ses_one", &here.root, 10);
    here.session_used("ses_elsewhere", &here.project, 10);
    let mut list = here.owner.engine.register(&mut Registry::new());
    let catalogs = tokio::time::timeout(Duration::from_secs(60), async {
        while list.catalog().row("ses_elsewhere").is_none() { assert!(list.changed().await); }
        let mut catalogs = vec![list.catalog()];
        for tick in 1..=120 {
            // The first minute changes only the other folder. In the second the
            // worktree's own pull request also changes between open and merged.
            let mut update = kuvo_engine::PullUpdate::default();
            let branch = format!("branch-{tick}");
            update.rows.insert("ses_elsewhere".into(), (here.project.display().to_string(), branch.clone(), None));
            if tick > 60 {
                let state = if (tick - 61) % 4 < 2 { "merged" } else { "open" };
                update.rows.insert("ses_one".into(), (here.root.display().to_string(), "one".into(), Some(json!({"state":state}))));
            }
            list.set_pull_facts(update);
            while list.catalog().row("ses_elsewhere").and_then(|row| row.text("branch")) != Some(branch.as_str()) {
                assert!(list.changed().await);
            }
            catalogs.push(list.catalog());
        }
        catalogs
    }).await.expect("the live list changed");
    drop(list);
    tokio::time::pause();
    let mut completed = here.owner.merges.changed.subscribe();
    assert!(!here.owner.for_storage(&catalogs[0]).unwrap().1);
    // The list moved between starting the check and reading its answer.
    assert!(!here.owner.for_storage(&catalogs[1]).unwrap().1);
    completed.changed().await.unwrap();
    for (tick, catalog) in catalogs.iter().enumerate().skip(1) {
        let (rows, ready) = here.owner.for_storage(catalog).unwrap();
        assert!(ready, "back to checking at {tick}");
        assert_eq!(rows[0].stands, Stands::Done);
        if tick > 60 && (tick - 61) % 10 == 0 {
            // (What waits is read on a thread of its own, which a paused clock doesn't wait for.)
            tokio::time::resume();
            tokio::time::timeout(Duration::from_secs(10), completed.changed()).await.unwrap().unwrap();
            tokio::time::pause();
            let (fresh, ready) = here.owner.for_storage(catalog).unwrap();
            assert!(ready);
            assert_eq!(fresh[0].unused.is_none(), (tick - 61) / 10 % 2 == 0);
        }
        if tick == 60 || tick == 120 {
            let reads = here.agents.inventories.load(Ordering::SeqCst);
            eprintln!("Storage after {tick} list changes: {reads} inventories including the first");
            assert_eq!(reads, if tick == 60 { 1 } else { 7 });
        }
        tokio::time::advance(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn storage_finishes_with_a_reason_when_the_inventory_never_answers() {
    let here = Here::new().await;
    let second = here.another("second", 1).await;
    here.agents.stalled.store(true, Ordering::SeqCst);
    tokio::time::pause();
    let catalog = kuvo_engine::SessionCatalog::default();
    let mut changes = here.owner.merges.changed.subscribe();
    let (first, ready) = here.owner.for_storage(&catalog).unwrap();
    assert!(!ready);
    assert_eq!(first[0].root, here.root);
    assert!(matches!(first[0].stands, Stands::Stays(_)));
    // A changed list mustn't start the wait over.
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(20)).await;
    std::fs::rename(&second, second.with_file_name("elsewhere")).unwrap();
    let (updated, ready) = here.owner.for_storage(&catalog).unwrap();
    assert!(!ready);
    assert_eq!(updated.len(), 1);
    tokio::time::timeout(Duration::from_secs(15), changes.changed()).await.unwrap().unwrap();
    let (failed, finished) = here.owner.for_storage(&catalog).unwrap();
    assert!(finished);
    assert_eq!(failed[0].root, here.root);
    assert!(matches!(failed[0].stands, Stands::Stays(_)));
    assert_ne!(failed[0].stands, first[0].stands);
}

#[tokio::test]
async fn an_unreadable_session_keeps_even_old_worktrees_on_a_full_disk() {
    let here = Here::new().await;
    here.agents.unreadable.store(true, Ordering::SeqCst);
    let full = |_: &Path| Some(DiskSpace { available: GB, total: 500 * GB });
    here.round_in(20, &full, &|| false).await;
    assert!(here.root.join("code.txt").exists());
}

#[tokio::test]
async fn a_round_puts_away_what_nobody_used_for_two_weeks_and_nothing_else() {
    let here = Here::new().await;
    let lately = here.another("lately", 3).await;
    let edited = here.another("edited", 0).await;
    let runs = here.another("runs", 0).await;
    // Someone changed a file in an editor, without a session; and a command was left running.
    // (Not kept open: that alone could keep it.)
    std::fs::File::options().write(true).open(edited.join("code.txt")).unwrap().set_modified(SystemTime::now() + 5 * DAY).unwrap();
    here.agents.left_running.lock().unwrap().insert("ses_runs".into());

    here.round_in(13, &plenty, &|| false).await;
    assert!(here.root.exists(), "used thirteen days ago");
    let refused = here.round_in(15, &plenty, &|| false).await;
    assert!(!here.root.exists());
    assert!(lately.join("code.txt").exists() && edited.join("code.txt").exists() && runs.join("code.txt").exists());
    // Those looked through and found to stay aren't at every round.
    assert_eq!(refused.into_keys().collect::<Vec<_>>(), [edited, runs]);
}

#[tokio::test]
async fn on_an_almost_full_disk_those_unused_longest_go_only_until_theres_room() {
    let here = Here::new().await;
    let second = here.another("second", 1).await;
    let third = here.another("third", 2).await;
    let today = here.another("today", 4).await;
    let gone = || [&here.root, &second, &third, &today].into_iter().filter(|root| !root.exists()).count() as u64;
    // Each that goes frees seven gigabytes of a disk that's almost full under ten.
    let space = |_: &Path| Some(DiskSpace { available: 9 * GB + 7 * GB * gone(), total: 500 * GB });
    here.round_in(4, &space, &|| true).await;
    assert!(!here.root.exists() && !second.exists(), "the two unused longest, though the computer is needed");
    assert!(third.exists() && today.exists(), "there’s room again");

    // Nothing makes enough room here: one used within a day still stays.
    let full = |_: &Path| Some(DiskSpace { available: GB, total: 500 * GB });
    here.round_in(4, &full, &|| false).await;
    assert!(!third.exists() && today.exists());
}

#[tokio::test]
async fn a_disk_whose_space_isnt_known_is_never_taken_for_a_full_one() {
    let here = Here::new().await;
    here.round_in(4, &|_| None, &|| false).await;
    assert!(here.root.exists());
}

#[tokio::test]
async fn many_old_ones_go_one_at_a_time_and_it_stops_once_the_computer_is_needed() {
    let here = Here::new().await;
    for name in ["b", "c", "d"] {
        here.another(name, 0).await;
    }
    let left = || std::fs::read_dir(here.root.parent().unwrap()).unwrap().count();
    let (asked, most) = (AtomicUsize::new(0), 2);
    // Asked before each: the ones before it are gone, and those after it not begun.
    let needed = || {
        let n = asked.fetch_add(1, Ordering::SeqCst);
        assert_eq!(left(), 4 - n);
        n == most
    };
    here.round_in(20, &plenty, &needed).await;
    assert_eq!((left(), asked.load(Ordering::SeqCst)), (2, 3));
    here.round_in(20, &plenty, &|| false).await;
    assert_eq!(left(), 0, "the next round goes on");
}

#[test]
fn a_build_someone_develops_with_never_makes_room_in_the_kuvo_they_use() {
    let account = tempfile::tempdir().unwrap();
    let real = account.path().join(".kuvo-code");
    std::fs::create_dir(&real).unwrap();
    let other = account.path().join(".kuvo-code-build/staging");
    std::fs::create_dir_all(&other).unwrap();
    let link = account.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(!by_itself(&real, account.path()) && !by_itself(&link, account.path()));
    assert!(by_itself(&other, account.path()));
}

#[tokio::test]
async fn whats_asked_for_goes_one_after_the_other_and_says_what_stayed_and_why() {
    let here = Here::new().await;
    let (busy, last) = (here.another("busy", 0).await, here.another("last", 0).await);
    write(&here.root.join("node_modules/payload"), &"x".repeat(128 * 1024));
    write(&here.root.join("code.txt"), "changed\n");
    here.agents.running.send_replace(Arc::new(BTreeSet::from(["ses_busy".to_owned()])));
    let mut changes = here.owner.job_changes();
    let (ended, over) = tokio::sync::oneshot::channel();
    let all = vec![(here.root.clone(), None), (busy.clone(), None), (last.clone(), None)];
    here.owner.make_room(all.clone(), move || ended.send(()).unwrap());
    // (Asked again before it began: once is enough.)
    here.owner.make_room(all, || panic!("it’s the same job"));
    assert_eq!((here.owner.job().going, here.owner.job().of), (true, 3));
    assert_eq!(here.owner.asked().len(), 3);
    over.await.unwrap();
    let job = changes.wait_for(|job| !job.going).await.unwrap().clone();
    assert_eq!((job.of, job.done), (3, 2));
    assert!(job.bytes > 0);
    assert_eq!(job.stayed, [(busy.clone(), "An agent works in it.".to_owned())]);
    assert!(here.owner.asked().is_empty());
    assert!(!here.root.exists() && busy.exists() && !last.exists());
}

#[tokio::test]
async fn each_worktree_stands_as_its_sessions_and_its_work_do() {
    let here = Here::new().await;
    let now = kuvo_store::now_ms_u64();
    here.agents.rows.lock().unwrap().clear();
    let hours = |n: u64| now - n * 3_600_000;
    here.session_used("ses_one", &here.root, hours(30));
    let mut roots = BTreeMap::new();
    for name in ["lately", "works", "asked", "pulled", "merged", "left"] {
        let root = here.root.with_file_name(name);
        git_in(&here.project, &["worktree", "add", "-q", "-b", &format!("kuvo/{name}"), root.to_str().unwrap()]);
        here.record(&root, &format!("kuvo/{name}")).await;
        if name != "left" {
            here.session_used(&format!("ses_{name}"), &root, hours(1));
        }
        roots.insert(name, root);
    }
    here.agents.running.send_replace(Arc::new(BTreeSet::from(["ses_works".to_owned()])));
    here.agents.waiting.send_replace(Arc::new(vec![kuvo_engine::AgentWaiting { id: "a".into(), session: "ses_asked".into(), at: 1, ask: kuvo_engine::AgentAsk::Question }]));
    // One's commit is in the project's branch; another has one that isn't.
    for name in ["merged", "lately"] {
        write(&roots[name].join("new.txt"), name);
        git_in(&roots[name], &["add", "."]);
        git_in(&roots[name], &["commit", "-qm", name]);
    }
    git_in(&here.project, &["merge", "-q", "--no-ff", "-m", "in", "kuvo/merged"]);

    let pulls = BTreeSet::from(["ses_pulled".to_owned()]);
    let mut looked = here.owner.merges.changed.subscribe();
    let (first, ready) = here.owner.seen(&pulls).await.unwrap();
    let stands = |seen: &[super::auto::Seen], name: &str| seen.iter().find(|each| each.root.ends_with(name)).unwrap().stands.clone();
    assert!(!ready, "Git is asked behind the page");
    assert_eq!(stands(&first, "merged"), Stands::Lately, "not known to be merged yet");
    looked.changed().await.unwrap();
    let (seen, ready) = here.owner.seen(&pulls).await.unwrap();
    assert!(ready);
    assert_eq!(stands(&seen, "one"), Stands::Done, "nobody used it for a day");
    assert_eq!(stands(&seen, "pulled"), Stands::Done);
    assert_eq!(stands(&seen, "merged"), Stands::Done);
    assert_eq!(stands(&seen, "lately"), Stands::Lately);
    assert_eq!(stands(&seen, "works"), Stands::AtWork);
    assert_eq!(stands(&seen, "asked"), Stands::Stays("Its session waits for your answer.".into()));
    assert_eq!(stands(&seen, "left"), Stands::Stays("No session here goes on in it.".into()));
    // One found to stay says why for the hour after.
    std::fs::write(roots["lately"].join("huge.log"), "x").unwrap();
    git_in(&roots["lately"], &["bisect", "start"]);
    let stayed = here.owner.job_changes();
    let (ended, over) = tokio::sync::oneshot::channel();
    here.owner.make_room(vec![(roots["lately"].clone(), None)], move || ended.send(()).unwrap());
    over.await.unwrap();
    let why = stayed.borrow().stayed[0].1.clone();
    assert_eq!(stands(&here.owner.seen(&pulls).await.unwrap().0, "lately"), Stands::Stays(why));
}
