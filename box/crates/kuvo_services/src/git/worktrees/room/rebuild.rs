//! Journal a checkout reconstructed from Git's surviving registration.
//! A ready checkout can be published after a hard stop, including any
//! edits made in it. No unfinished checkout gets a live .git link.

use super::*;
use std::fs;

impl Owner {
    pub(super) async fn rebuild(
        &self,
        resume: put_away::Resume,
        tree: &Tree,
        dir: &Path,
        mark: &str,
    ) -> Result<(), Stays> {
        let parent = put_away::checkout_parent(&tree.root)?;
        let id = new_id()?;
        let mut moving = Moving {
            root: tree.root.clone(),
            project: tree.project.clone(),
            aside: aside(&tree.root, "resume", &id),
            id,
            to: To::Resume,
            ready: false,
            mark: Some(mark.to_owned()),
            contents: None,
            identity: None,
        };
        change(&self.home, |records| records.moving.push(moving.clone())).await.map_err(|_| unread(()))?;
        parent.check().map_err(unread)?;
        if let Err(error) = fs::create_dir(&moving.aside) {
            // Never clean a name which we failed to reserve.
            let _ = change(&self.home, |records| records.over(&moving)).await;
            return Err(unread(error));
        }
        kuvo_os::files::restrict_folder(&moving.aside).map_err(unread)?;
        moving.identity = Some(identity(&moving.aside).map_err(unread)?);
        self.note_resume(&moving).await?;
        parent.check().map_err(unread)?;
        let git = Git { low: true };
        match resume.rebuild(git, &moving.project, &moving.root, dir, &moving.aside).await {
            Ok(before) => {
                moving.contents = Some(before);
                moving.ready = true;
                self.note_resume(&moving).await?;
                self.at(Step::Rebuilt).await;
            }
            Err(why) => {
                let _ = self.finish_resume(&moving).await;
                return Err(why);
            }
        }
        parent.check().map_err(unread)?;
        self.finish_resume(&moving).await
    }

    async fn note_resume(&self, moving: &Moving) -> Result<(), Stays> {
        let mut found = false;
        change(&self.home, |records| {
            if let Some(row) = records.moving.iter_mut().find(|row| row.to == To::Resume && row.aside == moving.aside) {
                *row = moving.clone();
                found = true;
            }
        })
        .await
        .map_err(|_| unread(()))?;
        if !found {
            return Err(unread(()));
        }
        Ok(())
    }

    pub(super) async fn finish_resume(&self, moving: &Moving) -> Result<(), Stays> {
        let parent = put_away::checkout_parent(&moving.root)?;
        let scratch = &moving.aside;
        if *scratch != aside(&moving.root, "resume", &moving.id) {
            return Err(unread(()));
        }
        let mut placed = false;
        if !not_there(scratch) {
            if moving.identity.is_none() {
                // Nothing is written before we record the new directory's identity.
                let _ = fs::remove_dir(scratch);
            } else if identity(scratch).ok() == moving.identity {
                if let (true, Some(mark), Some(before)) = (moving.ready, &moving.mark, &moving.contents) {
                    placed = put_away::publish_resume(
                        Git { low: true },
                        &moving.project,
                        &moving.root,
                        scratch,
                        mark,
                        before,
                    )
                    .await?;
                }
                parent.check().map_err(unread)?;
                if identity(scratch).ok() != moving.identity {
                    return Err(unread(()));
                }
                if placed {
                    // Only the disposable index remains. Don't recursively
                    // remove any unexpected files left by a third party.
                    let _ = fs::remove_file(scratch.join("index"));
                }
                if fs::remove_dir(scratch).is_err() {
                    let checkout = scratch.join("files");
                    if let Ok(held) = kuvo_os::files::PinnedDirectory::open(&checkout)
                        && fs::symlink_metadata(checkout.join(".git")).is_ok()
                    {
                        held.check().map_err(unread)?;
                        preserve(&checkout.join(".git"), &checkout.join(".git-saved")).map_err(unread)?;
                    }
                    preserve(scratch, &recovered(moving)).map_err(unread)?;
                }
            }
        }
        kuvo_os::files::sync_dir(kuvo_os::files::parent(scratch).map_err(unread)?).map_err(unread)?;
        change(&self.home, |records| records.over(moving)).await.map_err(|_| unread(()))?;
        if !placed {
            return Err(Stays::for_now("Git changed the worktree while its folder was being rebuilt. Try again."));
        }
        Ok(())
    }
}
