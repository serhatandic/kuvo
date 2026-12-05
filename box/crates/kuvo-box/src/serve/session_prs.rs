//! The owner computer keeps PR facts ready for its session list and detail.
use futures_util::{StreamExt, stream};
use kuvo_engine::{LocalSessions, PullUpdate};
use kuvo_os::watch::{FileSet, WatchHub};
use kuvo_work::session_prs::{Branch, PullReader};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};

pub(super) async fn follow(mut sessions: LocalSessions, computer: String) {
    let mut reader = PullReader::default();
    let mut files = FileSet::new(WatchHub::default());
    let mut ownership = sessions.pull_ownership_changes();
    let mut paths = BTreeSet::new();
    let mut roots = BTreeSet::new();
    loop {
        let listed = sessions.pull_folders();
        let folders = &listed.folders;
        let distinct: BTreeSet<_> = folders.values().cloned().collect();
        let repositories: BTreeMap<_, _> = stream::iter(distinct)
            .map(|folder| async move {
                let branch = kuvo_services::git::session_branch(&PathBuf::from(&folder)).await;
                (folder, branch)
            })
            .buffer_unordered(8)
            .filter_map(|(folder, branch)| async { Some((folder, branch?)) })
            .collect()
            .await;
        let new_paths: BTreeSet<_> = repositories
            .values()
            .flat_map(|git| git.watches.iter().cloned())
            .collect();
        let new_roots: BTreeSet<_> = repositories
            .values()
            .filter_map(|git| git.watch_root.clone())
            .collect();
        if new_paths != paths || new_roots != roots {
            files.set_files_at_roots(
                new_paths.iter().cloned().collect(),
                new_roots.iter().cloned().collect(),
            );
            paths = new_paths;
            roots = new_roots;
        }
        let branches: BTreeMap<_, _> = repositories
            .into_iter()
            .filter_map(|(folder, git)| Some((folder, git.branch?)))
            .collect();
        let key = |branch: &kuvo_services::git::SessionBranch| Branch {
            owner: branch.owner.clone(),
            repo: branch.repo.clone(),
            branch: branch.remote_branch.clone(),
            created_after_ms: branch.created_after_ms,
        };
        let queries = branches
            .values()
            .map(|branch| (key(branch), branch.pushed.clone()))
            .collect();
        let read = reader
            .refresh(&queries, kuvo_peers::setup_lists::system_clock(), &computer)
            .await;
        let update = PullUpdate {
            reason: read.reason,
            rows: folders
                .iter()
                .filter_map(|(id, folder)| {
                    let branch = branches.get(folder)?;
                    let pull = read
                        .pulls
                        .get(&key(branch))
                        .and_then(|facts| serde_json::to_value(facts).ok());
                    Some((id.clone(), (folder.clone(), branch.branch.clone(), pull)))
                })
                .collect(),
        };
        sessions.set_pull_facts(update);
        // The native ref watches catch checkout and successful push immediately. The timer
        // is for changes on GitHub (including a PR just opened in a terminal).
        let timer = tokio::time::sleep(Duration::from_secs(60));
        tokio::pin!(timer);
        loop {
            tokio::select! {
                _ = &mut timer, if !folders.is_empty() => break,
                _ = files.changed(), if !paths.is_empty() => {
                    // Several ref writes from a single git operation form one batch.
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    break;
                },
                changed = async {
                    match &mut ownership {
                        Some(changes) => changes.next().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if changed.is_none() { ownership = None; }
                    if sessions.pull_folders_changed(&listed) { break; }
                },
                changed = sessions.changed_beyond_moments() => {
                    if !changed { return; }
                    // (From the rows changed since they were read, #5346.)
                    if sessions.pull_folders_changed(&listed) { break; }
                }
            }
        }
    }
}
