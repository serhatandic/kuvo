//! The session read target and the Sessions sidebar's reachability, shared by the local and
//! merged list projections. Other areas (bots and group chats) have their own badges.

use std::collections::BTreeSet;

use serde::Serialize;

pub const FEATURE: &str = "sessions.unread";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Project,
    Chat,
    Subagent,
    Bot,
    Other,
}

/// Only facts needed to decide whether an unread conversation can be shown/opened.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    pub kind: Kind,
    pub parent: Option<&'a str>,
    pub project: Option<&'a str>,
    pub computer: Option<&'a str>,
    pub unread: Option<u64>,
    pub archived: bool,
    pub away: bool,
}

/// One unread turn's reachable root, including Bots. Mark All and the Sessions projection use
/// this same eligibility; hidden runs and group seats are not separate sidebar marks.
pub fn read_target<'a>(
    session: &'a str,
    row: Row<'a>,
    lookup: impl Fn(&str) -> Option<Row<'a>>,
    reachable: impl Fn(&str) -> bool,
) -> Option<(u64, &'a str, Row<'a>)> {
    let unread = row.unread?;
    let mut root = session;
    let mut current = row;
    let mut seen = BTreeSet::new();
    loop {
        if current.archived || current.away || current.computer != row.computer || !reachable(root)
        {
            return None;
        }
        match current.kind {
            Kind::Project | Kind::Chat | Kind::Bot => return Some((unread, root, current)),
            Kind::Other => return None,
            Kind::Subagent => {
                if !seen.insert(root) {
                    return None;
                }
                root = current.parent?;
                current = lookup(root)?;
            }
        }
    }
}

/// The unread conversation's own row, its root in the Sessions sidebar, and the root's project
/// key (none for Chats). The app uses its own fold/page state to place the mark.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Target {
    pub session: String,
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub unread: u64,
}

/// All reachable unread turns in Sessions, newest unread first. An unread child that belongs to
/// a visible session is reachable by opening it; a bot's child belongs to Bots, not Sessions.
/// A kept row whose computer is away, an archived root, and an orphan/moved child do not count.
pub fn targets<'a>(
    rows: impl Iterator<Item = (&'a str, Row<'a>)>,
    lookup: impl Fn(&str) -> Option<Row<'a>>,
    reachable: impl Fn(&str) -> bool,
) -> Vec<Target> {
    let mut targets = Vec::new();
    for (session, row) in rows {
        let Some((unread, root, current)) = read_target(session, row, &lookup, &reachable) else {
            continue;
        };
        if current.kind == Kind::Bot {
            continue;
        }
        targets.push(Target {
            session: session.to_owned(),
            root: root.to_owned(),
            project: if current.kind == Kind::Project {
                current.project.map(str::to_owned)
            } else {
                None
            },
            unread,
        });
    }
    targets.sort_unstable_by(|a, b| b.unread.cmp(&a.unread).then(a.session.cmp(&b.session)));
    targets
}
