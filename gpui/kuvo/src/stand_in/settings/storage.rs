//! Storage as a box describes it (`kuvo_protocol::settings_pages::storage`), with made-up worktrees
//! and sizes, in each state it can be in.

use kuvo_protocol::settings_pages::storage::{self, Alone, Disk, Downloads, Measured, Old, Place, Read, Room, Stands, Tree, Trees, WORTH_A_ROW, Yours};
use serde_json::{Value, json};

const GB: u64 = 1_000_000_000;
const MB: u64 = 1_000_000;

/// How Storage stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Storage {
    #[default]
    Usual,
    /// Measured for the first time: no size is known yet.
    Measuring,
    AlmostFull,
    PuttingAway,
    PutAway,
    /// Some of those put away stayed.
    SomeStayed,
    NothingToClear,
    /// Older versions and downloads take room too.
    MoreKinds,
    /// Worktrees put away whose sessions are deleted.
    Alone,
    /// What Kuvo takes, its worktrees and sessions couldn't be read.
    Unread,
}

/// The worktrees still in use: session, project, megabytes, and minutes since it was used (None: at
/// work now).
const IN_USE: &[(&str, &str, u64, Option<u64>)] = &[
    ("Agents read and change settings", "web-shop", 4080, Some(240)),
    ("The export page, from first principles", "web-shop", 1110, Some(180)),
    ("Rename the old checkout", "web-shop", 1090, Some(60)),
    ("Fix the page that stays on “Reading”", "web-shop", 1090, None),
    ("Sub-pages behind an arrow", "web-shop", 1090, Some(48)),
    ("Suggest the next search", "web-shop", 840, Some(50)),
    ("Sign in through the browser", "web-shop", 830, Some(24)),
    ("Every card that asks you something", "web-shop", 600, Some(60)),
    ("Keep the filter after going back", "web-shop", 590, None),
    ("Invoices as PDF", "web-shop", 590, Some(48)),
    ("Read the crash logs", "web-shop", 140, Some(1500)),
    ("Shorter e-mails", "newsletter", 120, Some(1500)),
    ("Unsubscribe in one click", "newsletter", 70, Some(1600)),
    ("Plain-text version", "newsletter", 70, Some(1600)),
];

fn trees(done: u64, bytes: u64, known: bool) -> Trees {
    let tree = |name: String, title: &str, project: &str, bytes: u64, stands: Stands| Tree {
        path: format!("/Users/sam/.kuvo-code/data/opencode/worktree/{name}"),
        title: title.into(),
        project: project.into(),
        bytes: known.then_some(bytes),
        stands,
    };
    let done = (0..done).map(|n| tree(format!("done-{n}"), "Done", "web-shop", bytes / done, Stands::Done));
    let used = IN_USE.iter().enumerate().map(|(n, (title, project, size, used))| {
        tree(format!("used-{n}"), title, project, size * MB, used.map_or(Stands::AtWork, |minutes| Stands::Lately(Some(minutes))))
    });
    Trees { trees: done.chain(used).collect(), ready: true, ..Default::default() }
}

fn old(sessions: usize, bytes: Option<u64>) -> Vec<Old> {
    let first = Old {
        days: 30,
        each: (0..sessions).map(|n| json!({ "id": format!("ses_old{n}"), "was": { "updated": 1_780_000_000_000_u64 + n as u64 } })).collect(),
        bytes,
        message: "Their messages and undo snapshots go too. This can’t be undone.".into(),
    };
    vec![first, Old { days: 90, ..Default::default() }, Old { days: 365, ..Default::default() }]
}

/// The page, as the computer titled `computer` describes it; `here` to the app beside it.
pub fn page(state: Storage, computer: &str, here: bool) -> Value {
    let mut read = Read {
        worth_a_row: WORTH_A_ROW,
        computer: computer.into(),
        disk: Some(Disk { free: 76 * GB, total: 494 * GB, almost_full: false }),
        measured: Some(Measured { kuvo: 98 * GB, minutes_ago: 4 }),
        measuring: false,
        problem: None,
        room: None,
        trees: Some(Ok(trees(62, 13_300 * MB, true))),
        old: Some(Ok(old(824, Some(GB)))),
        older: Some(Ok(120 * MB)),
        older_most: 1_000 * MB,
        downloads: Some(Ok(Downloads { revision: "read".into(), bytes: 42 * MB, count: 2, ..Default::default() })),
        yours: vec![
            Yours { id: "bot-scout".into(), title: "Scout’s files".into(), icon: "bot", bytes: 8_400 * MB, opens: here.then(|| "file:///Users/sam/.kuvo-code/bots/scout".into()) },
            Yours { id: "folder-build".into(), title: "“build”, a folder Kuvo didn’t make".into(), icon: "folder", bytes: 30_400 * MB, opens: here.then(|| "file:///Users/sam/.kuvo-code/build".into()) },
        ],
        place: Some(Ok(Place { shown: "~/.kuvo-code/data/opencode/worktree".into(), ..Default::default() })),
    };
    let left = |read: &mut Read| {
        read.disk = Some(Disk { free: 89 * GB, total: 494 * GB, almost_full: false });
        read.measured = Some(Measured { kuvo: 84_700 * MB, minutes_ago: 0 });
        read.trees = Some(Ok(trees(0, 0, true)));
    };
    match state {
        Storage::Usual => {}
        Storage::Measuring => {
            read.measured = None;
            read.measuring = true;
            read.trees = Some(Ok(trees(62, 0, false)));
            read.old = Some(Ok(old(824, None)));
            read.yours.clear();
        }
        Storage::AlmostFull => read.disk = Some(Disk { free: 3 * GB, total: 494 * GB, almost_full: true }),
        Storage::PuttingAway => {
            read.disk = Some(Disk { free: 80 * GB, total: 494 * GB, almost_full: false });
            read.measured = Some(Measured { kuvo: 94 * GB, minutes_ago: 0 });
            read.trees = Some(Ok(trees(0, 0, true)));
            read.room = Some(Room { going: true, of: 62, done: 17, bytes: 3_900 * MB, stayed: Vec::new() });
        }
        Storage::PutAway => {
            left(&mut read);
            read.room = Some(Room { going: false, of: 62, done: 62, bytes: 13_300 * MB, stayed: Vec::new() });
        }
        Storage::SomeStayed => {
            left(&mut read);
            let stayed = [("Invoices as PDF", "An agent works in it."), ("Read the crash logs", "“recordings” has 240 MB that Git ignores.")];
            read.room = Some(Room { going: false, of: 62, done: 60, bytes: 12_900 * MB, stayed: stayed.map(|(title, why)| (title.to_owned(), why.to_owned())).to_vec() });
        }
        Storage::NothingToClear => {
            read.measured = Some(Measured { kuvo: 2_100 * MB, minutes_ago: 4 });
            read.trees = Some(Ok(Trees { ready: true, ..Default::default() }));
            read.old = Some(Ok(old(0, Some(0))));
            read.yours.clear();
        }
        Storage::MoreKinds => {
            read.older = Some(Ok(940 * MB));
            read.downloads = Some(Ok(Downloads { revision: "read".into(), bytes: 1_100 * MB, count: 14, ..Default::default() }));
        }
        Storage::Alone => {
            let alone = [("kuvo/invoices-as-pdf", "web-shop", 590, 150), ("kuvo/shorter-e-mails", "newsletter", 120, 60), ("kuvo/read-the-crash-logs", "web-shop", 140, 9)];
            if let Some(Ok(trees)) = &mut read.trees {
                trees.alone = alone.map(|(branch, project, size, hours)| Alone { path: format!("/Users/sam/.kuvo-code/data/opencode/worktree/{branch}"), branch: branch.into(), project: project.into(), bytes: Some(size * MB), hours }).to_vec();
            }
        }
        Storage::Unread => {
            read.measured = None;
            read.problem = Some("Kuvo may not read one of its folders.".into());
            read.trees = Some(Err("They can’t be read right now.".into()));
            read.old = Some(Err("They can’t be read right now.".into()));
            read.yours.clear();
        }
    }
    let mut page = storage::page(&read);
    // (The box keeps this for the form's revision, and doesn't send it.)
    for group in page.get_mut("groups").and_then(Value::as_array_mut).into_iter().flatten() {
        for row in group.get_mut("rows").and_then(Value::as_array_mut).into_iter().flatten() {
            for action in row.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
                action.shift_remove("itemChanged");
            }
        }
    }
    page
}
