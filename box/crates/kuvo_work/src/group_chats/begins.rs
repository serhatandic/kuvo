//! Whether a part of a chat on another computer may begin here, or go on after it was cut off. Its
//! leader can have given it on while this computer was away, so one that waited through that asks.
use super::{parts::AWAY_FOR, service::GroupChats, *};
use std::{collections::HashMap, sync::Mutex, time::Duration};

#[derive(Default)]
pub(super) struct Begins {
    /// The parts that were this computer's at that time, for all the leader's knows.
    ours: Mutex<HashMap<(GroupChatRef, String), u64>>,
    link: Mutex<Link>,
    /// Told as a long time away is noticed.
    long: watch::Sender<()>,
}

/// When this computer couldn't reach the others.
#[derive(Default)]
struct Link {
    lost: Option<u64>,
    /// The last long time without them.
    long: Option<(u64, u64)>,
}

impl Link {
    /// Whether that ends a long time away.
    fn is(&mut self, connected: bool, now: u64) -> bool {
        if !connected {
            self.lost.get_or_insert(now);
            return false;
        }
        let long = self.lost.take().filter(|lost| now.saturating_sub(*lost) >= AWAY_FOR);
        if let Some(lost) = long {
            self.long = Some((lost, now));
        }
        long.is_some()
    }

    /// Since when this computer was away for long at any time after `at`.
    fn away(&self, at: u64, now: u64) -> Option<u64> {
        let slept = || kuvo_os::power::sleeps().into_iter().rev()
            .find(|sleep| sleep.to > at && sleep.to.saturating_sub(sleep.from) >= AWAY_FOR).map(|sleep| sleep.from);
        self.lost.filter(|lost| now.saturating_sub(*lost) >= AWAY_FOR)
            .or(self.long.filter(|(_, to)| *to > at).map(|(from, _)| from))
            .or_else(slept)
    }
}

fn of(part: &GroupChatAssignment) -> (GroupChatRef, String) {
    (part.group_chat.clone(), part.task.clone())
}

impl GroupChats {
    /// Follows when this computer reaches the others. `since`: when it last did, or was at work,
    /// before its box started. `kept` is for the next start: a time away can go on through several.
    pub(super) fn follow_link(&self, since: u64, kept: std::path::PathBuf) {
        self.0.begins.link.lock().unwrap().lost = Some(since);
        let mut reader = self.0.reader.clone();
        let mut resumes = kuvo_os::power::watch_resumes();
        let weak = Arc::downgrade(&self.0);
        let mut end = self.delivery_changes();
        tokio::spawn(async move {
            let mut written = Reached::kept(&kept);
            loop {
                let connected = reader.view().relay_connected;
                let Some(chats) = weak.upgrade().map(GroupChats) else { return };
                let now = chats.now();
                let (ended, lost) = {
                    let mut link = chats.0.begins.link.lock().unwrap();
                    (link.is(connected, now), link.lost)
                };
                if ended {
                    chats.0.begins.long.send_replace(());
                }
                // (Nobody asks after it where there's no part here.)
                let keep = (!chats.parts_here().is_empty()).then(|| match (lost, written) {
                    (Some(since), _) => Reached { since, online: false },
                    (None, Some(at)) if at.online && now.saturating_sub(at.since) < NOTED_EVERY => at,
                    _ => Reached { since: now, online: true },
                });
                drop(chats);
                let mut due = match (lost, keep) {
                    (Some(lost), _) => Some((lost + AWAY_FOR).saturating_sub(now)).filter(|left| *left > 0),
                    (None, Some(at)) => Some((at.since + NOTED_EVERY).saturating_sub(now)),
                    _ => None,
                };
                if keep != written {
                    let at = kept.clone();
                    match tokio::task::spawn_blocking(move || Reached::keep(keep, &at)).await {
                        Ok(Ok(())) => written = keep,
                        Ok(Err(error)) => {
                            eprintln!("Kuvo could not keep when this computer was online: {error}");
                            due = due.or(Some(NOTED_EVERY));
                        }
                        Err(_) => return,
                    }
                }
                let lost = lost.is_some();
                let told = tokio::select! {
                    told = reader.changed() => { if told.is_err() { return } false }
                    told = end.changed() => { if told.is_err() { return } false }
                    told = resumes.changed() => { if told.is_err() { return } true }
                    _ = async { match due { Some(left) => tokio::time::sleep(Duration::from_millis(left)).await, None => std::future::pending().await } } => lost,
                };
                if told && let Some(inner) = weak.upgrade() {
                    inner.begins.long.send_replace(());
                }
            }
        });
    }

    pub(super) fn long_absences(&self) -> watch::Receiver<()> {
        self.0.begins.long.subscribe()
    }

    /// `part` is this computer's now: its leader's computer just gave it, or said so.
    pub(super) fn is_ours(&self, part: &GroupChatAssignment) {
        // (What ended the time away can have been heard before this noticed that.)
        self.0.begins.link.lock().unwrap().is(self.0.reader.view().relay_connected, self.now());
        self.0.begins.ours.lock().unwrap().insert(of(part), self.now());
    }

    pub(super) fn done_with_part(&self, part: &GroupChatAssignment) {
        self.0.begins.ours.lock().unwrap().remove(&of(part));
    }

    /// When `part` was last known to be this computer's, since its box started.
    pub(super) fn ours_at(&self, part: &GroupChatAssignment) -> Option<u64> {
        self.0.begins.ours.lock().unwrap().get(&of(part)).copied()
    }

    pub(super) fn away_after(&self, at: u64) -> Option<u64> {
        self.0.begins.link.lock().unwrap().away(at, self.now())
    }

    /// Whether the message that has `part` begin or go on may be taken from its conversation's line.
    /// (`Native::outcome` asks where it may not yet.)
    pub(super) fn may_begin(&self, part: &GroupChatAssignment) -> bool {
        if part.group_chat.host == self.here() {
            return true;
        }
        if self.was_called_off(&part.group_chat, &part.task) {
            return false;
        }
        if self.ours_at(part).is_some_and(|at| self.away_after(at).is_none()) {
            return true;
        }
        // (Until this computer said that it has it, nobody else can be given it.)
        self.given_here(&part.group_chat.host, &part.group_chat, &part.task).is_none()
    }
}

/// When this computer last reached the others, for its box's next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Reached {
    pub since: u64,
    /// It still did, and may have for longer.
    #[serde(default)]
    pub online: bool,
}

/// How often that's noted while there's a part here.
const NOTED_EVERY: u64 = 10 * 60_000;

impl Reached {
    pub(super) fn kept(at: &std::path::Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(at).ok()?).ok()
    }

    fn keep(this: Option<Self>, at: &std::path::Path) -> std::io::Result<()> {
        match this {
            Some(this) => kuvo_store::files::write_atomic(at, &serde_json::to_vec(&this)?),
            None => match std::fs::remove_file(at) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_time_away_after_that_counts() {
        const MINUTE: u64 = 60_000;
        let at = |minutes: u64| minutes * MINUTE;
        let mut link = Link::default();
        // Off for 20 minutes, and 20 more until the box that started reached the others.
        link.lost = Some(at(60));
        assert_eq!(link.away(0, at(80)), None);
        assert_eq!(link.away(at(80), at(95)), Some(at(60)));
        assert!(link.is(true, at(100)));
        assert_eq!(link.away(at(80), at(101)), Some(at(60)));
        assert_eq!(link.away(at(100), at(101)), None);
        link.is(false, at(110));
        assert_eq!(link.away(at(105), at(120)), None);
        assert!(!link.is(true, at(120)), "a short one");
        link.is(false, at(130));
        link.is(false, at(140));
        assert_eq!(link.away(at(105), at(160)), Some(at(130)), "it still lasts");
        assert!(link.is(true, at(170)));
        assert_eq!(link.away(at(105), at(171)), Some(at(130)));
        assert_eq!(link.away(at(170), at(171)), None);
        let folder = tempfile::tempdir().unwrap();
        let kept = folder.path().join("away.json");
        let away = Some(Reached { since: 7, online: false });
        Reached::keep(away, &kept).unwrap();
        assert_eq!(Reached::kept(&kept), away);
        Reached::keep(None, &kept).unwrap();
        Reached::keep(None, &kept).unwrap();
        assert_eq!(Reached::kept(&kept), None);
    }
}
