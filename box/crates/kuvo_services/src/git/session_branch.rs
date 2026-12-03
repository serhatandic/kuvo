//! Read local git identity without fetching or asking for credentials.
use super::{changes, pulls};
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub struct SessionGit {
    pub branch: Option<SessionBranch>,
    pub watches: Vec<PathBuf>,
    pub watch_root: Option<PathBuf>,
}

pub struct SessionBranch {
    pub owner: String,
    pub repo: String,
    pub branch: String,
    pub remote_branch: String,
    pub pushed: String,
    pub created_after_ms: Option<i64>,
}

pub async fn session_branch(folder: &Path) -> Option<SessionGit> {
    // Common ordinary chats have no repository. Avoid spawning Git merely
    // to learn that, while allowing a subfolder or a symlink into a worktree.
    let has_git = |path: &Path| path.ancestors().any(|parent| parent.join(".git").exists());
    if !has_git(folder) && !folder.canonicalize().is_ok_and(|real| has_git(&real)) {
        return None;
    }

    let identity = changes::read(
        folder,
        &[
            "rev-parse",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
        ],
    )
    .await?;
    let mut lines = identity.lines();
    let git_dir = PathBuf::from(lines.next()?);
    let common = PathBuf::from(lines.next()?);
    if !git_dir.is_absolute() || !common.is_absolute() {
        return None;
    }
    let mut watches = vec![
        git_dir.join("HEAD"),
        common.join("config"),
        common.join("packed-refs"),
    ];
    let branch = github_branch(folder, &git_dir, &common, &mut watches).await;
    Some(SessionGit {
        branch,
        watches,
        watch_root: kuvo_os::platform::ON_WINDOWS.then_some(common),
    })
}

async fn github_branch(
    folder: &Path,
    git_dir: &Path,
    common: &Path,
    watches: &mut Vec<PathBuf>,
) -> Option<SessionBranch> {
    let branch = changes::branch(folder).await?;
    // A feature branch can track origin/main even after being pushed under
    // its own name. Use the configured push ref; otherwise use the upstream's
    // remote, not its branch name. for-each-ref also knows a push ref before
    // its first push creates that ref locally.
    let local = format!("refs/heads/{branch}");
    let refs = changes::read(
        folder,
        &[
            "for-each-ref",
            "--format=%(push)%09%(push:remotename)%09%(upstream:remotename)",
            &local,
        ],
    )
    .await
    .unwrap_or_default();
    let mut fields = refs.trim_end_matches(['\r', '\n']).split('\t');
    let pushed_ref = fields.next().unwrap_or_default();
    let push_remote = fields.next().filter(|name| !name.is_empty());
    let upstream_remote = fields.next().filter(|name| !name.is_empty());
    let remote_name = push_remote.or(upstream_remote).unwrap_or("origin");
    let prefix = format!("refs/remotes/{remote_name}/");
    let remote_branch = pushed_ref
        .strip_prefix(&prefix)
        .unwrap_or(&branch)
        .to_owned();
    let tracking = format!("{prefix}{remote_branch}");
    watches.push(common.join(&tracking));
    let remote = changes::read(folder, &["remote", "get-url", remote_name]).await?;
    let page = pulls::page(&remote)?;
    if page.host_str() != Some("github.com") {
        return None;
    }
    let parts: Vec<_> = page.path_segments()?.collect();
    let [owner, repo] = parts.as_slice() else {
        return None;
    };
    let valid = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
    };
    if !valid(owner) || !valid(repo) {
        return None;
    }
    let pushed = changes::read(folder, &["rev-parse", "--verify", &tracking])
        .await
        .unwrap_or_default()
        .trim()
        .to_owned();
    let created_after_ms = if git_dir != common {
        std::fs::metadata(git_dir)
            .ok()
            .and_then(|m| m.created().ok())
            .and_then(|made| made.duration_since(UNIX_EPOCH).ok())
            .and_then(|made| i64::try_from(made.as_millis()).ok())
            .map(|made| made.saturating_sub(60_000))
    } else {
        None
    };
    Some(SessionBranch {
        owner: owner.to_ascii_lowercase(),
        repo: repo.to_ascii_lowercase(),
        branch,
        remote_branch,
        pushed,
        created_after_ms,
    })
}
