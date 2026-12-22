//! Storage's page: how much Kuvo keeps on a computer, by part and by folder; its Outputs and how
//! much of their older versions it keeps; and what can be cleaned up, right there.

use serde_json::{Value, json};

use super::{file_size, file_size_unit, in_words, page as made, titled};

/// The ages Clean Up's old sessions go by, in days, and their words.
pub const AGES: [(u64, &str); 3] = [(30, "30 days"), (90, "90 days"), (365, "A year")];
/// The age Clean Up goes by until another is picked.
pub const AGE: u64 = 90;

/// What Kuvo keeps, as last measured.
#[derive(Clone, Debug, Default)]
pub struct Measured {
    /// How long ago it was measured, in minutes.
    pub minutes_ago: Option<u64>,
    pub total: u64,
    pub parts: Vec<Part>,
}

/// One part of what Kuvo keeps, and the folders in it where it's said by folder.
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub bytes: u64,
    pub folders: Vec<(String, u64)>,
}

/// A folder Kuvo keeps things in.
#[derive(Clone, Debug, Default)]
pub struct Folder {
    /// Its path as it's shown (`~/…`).
    pub shown: String,
    pub bytes: Option<u64>,
    /// The address the app beside it opens it at, where it can show it.
    pub opens: Option<String>,
}

/// Outputs, as the box keeps them (`kuvo/artifacts/storage`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Made {
    pub copies: u64,
    pub budget: u64,
    pub older: u64,
    /// The space to be free again, where the disk is nearly full.
    pub low: Option<u64>,
}

/// Only unchanged files with a completion receipt go in the confirmed set.
#[derive(Clone, Debug, Default)]
pub struct Downloads {
    pub revision: String,
    pub bytes: u64,
    pub count: usize,
    pub other: Option<u64>,
    pub deleted: Option<(u64, String)>,
}

/// What Storage's page is made from.
#[derive(Clone, Debug)]
pub struct Read {
    /// This computer's title for who asks ("This Mac").
    pub computer: String,
    pub measured: Option<Measured>,
    pub measuring: bool,
    /// Why it couldn't be measured last.
    pub problem: Option<String>,
    /// A search that has no measurement to find: no meter at all.
    pub unmeasured: bool,
    /// Kuvo's own folder.
    pub home: Folder,
    /// Folders outside it with worktrees in, and how many.
    pub outside: Vec<(usize, Folder)>,
    /// Outputs, or why they couldn't be read, in words.
    pub made: Result<Made, String>,
    /// Clean Up's age.
    pub days: u64,
    /// The sessions older than it, or why they couldn't be read, in words; none where they weren't
    /// read (a search).
    pub old: Option<Result<Sessions, String>>,
    /// Sessions' own worktrees, or why they couldn't be read, in words; none where they weren't
    /// read (a search).
    pub trees: Option<Result<Trees, String>>,
    /// The archived sessions, or why they couldn't be read, in words; none where they weren't read.
    pub archived: Option<Result<Archived, String>>,
    /// The size of Kuvo's logs.
    pub logs: u64,
    pub downloads: Option<Result<Downloads, String>>,
    /// How much of the Library's pictures is kept at most.
    pub library_limit: u64,
}

/// A session's own worktree, as Clean Up weighs it.
#[derive(Clone, Debug)]
pub struct Tree {
    /// What removing it sends (`worktrees::removal`).
    pub removal: Value,
    /// Its size as last measured; none where it wasn't yet.
    pub bytes: Option<u64>,
    /// Safe to remove (`worktrees::safe`).
    pub safe: Option<bool>,
}

/// Sessions' own worktrees.
#[derive(Clone, Debug, Default)]
pub struct Trees {
    pub trees: Vec<Tree>,
    /// Whether the sessions and Git status have been checked.
    pub ready: bool,
}

/// Sessions a row deletes, and what deleting them takes, as they were read.
#[derive(Clone, Debug, Default)]
pub struct Sessions {
    /// Each as read (`id`, and `was` with its own warning), sent back as it is: one changed since
    /// is left.
    pub each: Vec<Value>,
    /// What deleting them all asks first (`kuvo/sessions/deletes`: `title`, `message`, `label`),
    /// the saved changes that go with them said.
    pub asks: Value,
}

/// The archived sessions.
#[derive(Clone, Debug, Default)]
pub struct Archived {
    pub sessions: Sessions,
    /// What they take, as last measured; none where one wasn't measured yet.
    pub bytes: Option<u64>,
}

/// Keeping less of older versions than they take now: what's asked first.
pub struct BudgetConfirmation {
    pub title: &'static str,
    pub body: String,
    pub button: &'static str,
}

pub fn budget_confirmation(older: u64) -> BudgetConfirmation {
    BudgetConfirmation {
        title: "Keep less of older versions?",
        body: format!("Older versions take {} now, so the oldest of their copies go until they fit. The newest version of each file, memory, skills and what’s kept stay.", file_size(older)),
        button: "Keep up to",
    }
}

/// A part of what Kuvo keeps, in words: its size, and the Library's copies with the limit they stop at.
fn part_words(id: &str, bytes: u64, library_limit: u64) -> String {
    if id == "library" { format!("{} of {}", file_size(bytes), file_size(library_limit)) } else { file_size(bytes) }
}

fn sessions_words(n: usize) -> String {
    if n == 1 { "1 session".into() } else { format!("{n} sessions") }
}

fn unit(bytes: u64) -> Value {
    file_size_unit(bytes).described()
}

/// The meter before anything's measured: measuring, never a size of nothing. No title: its
/// Measuring… beside Refresh says it (empty, not left out, so a released app still reads the row).
pub fn unmeasured_meter() -> Value {
    json!({"id":"used","title":"","kind":"meter","busy":"Measuring…","actions":[{"id":"refresh","title":"Refresh"}]})
}

fn measured_words(minutes: u64) -> String {
    match minutes {
        0 => "Measured just now".into(),
        1..60 => format!("Measured {minutes} min ago"),
        60..120 => "Measured 1 hour ago".into(),
        _ => format!("Measured {} hours ago", minutes / 60),
    }
}

/// What Outputs are, under their heading.
const OUTPUTS: &str = "Each version of the files agents write or change, so you can see what changed and put one back. Never what looks like a secret; for code, only the changes git keeps.";

/// A sum of sizes, where every one of them was measured.
fn total(sizes: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    sizes.into_iter().try_fold(0u64, |sum, bytes| Some(sum + bytes?))
}

/// A size beside a row's buttons (`aside`): in words, or that it's being measured or isn't known
/// (never 0).
fn size_words(bytes: Option<u64>, measuring: bool) -> String {
    match bytes {
        Some(bytes) => file_size(bytes),
        None if measuring => "Measuring…".into(),
        None => "Size not known".into(),
    }
}

fn worktrees_words(n: usize) -> String {
    if n == 1 { "1 worktree".into() } else { format!("{n} worktrees") }
}

/// Sessions' worktrees safe to remove, with Remove… for all of them; how many others stay.
fn trees_row(read: &Trees, measuring: bool, where_: &str) -> Value {
    if !read.ready {
        return json!({"id":"worktrees-safe","title":worktrees_words(read.trees.len()),"line":"Checking which worktrees are safe to remove…","kind":"status"});
    }
    let (safe, others): (Vec<&Tree>, Vec<&Tree>) = read.trees.iter().partition(|tree| tree.safe == Some(true));
    let them = worktrees_words(safe.len());
    let bytes = total(safe.iter().map(|tree| tree.bytes));
    let mut line = "No session at work in them, and git sees nothing in them that isn’t committed or merged.".to_owned();
    if others.iter().any(|tree| tree.safe.is_none()) {
        line = "Git couldn’t check all the worktrees. Those it couldn’t check stay where they are.".into();
        if safe.is_empty() {
            return json!({"id":"worktrees-safe","title":worktrees_words(read.trees.len()),"line":line,"kind":"status","tone":"warning"});
        }
    } else if !others.is_empty() {
        let size = total(others.iter().map(|tree| tree.bytes)).map(|bytes| format!(" ({})", file_size(bytes))).unwrap_or_default();
        let (are, have) = if others.len() == 1 { ("is", "has") } else { ("are", "have") };
        line = match safe.len() {
            0 => format!("The {}{size} on {where_} {are} in use or {have} work not merged yet.", worktrees_words(others.len())),
            _ => format!("{line} The other {}{size} {are} in use or {have} work not merged yet.", others.len()),
        };
    }
    let title = match safe.len() {
        0 if others.is_empty() => "No worktrees".to_owned(),
        0 => "No worktrees safe to remove".to_owned(),
        _ => format!("{them} safe to remove"),
    };
    let freed = bytes.map(|bytes| format!(" ({})", file_size(bytes))).unwrap_or_default();
    let can = if safe.is_empty() {
        json!({"why":"None now."})
    } else {
        json!(true)
    };
    let mut row = json!({"id":"worktrees-safe","title":title,"line":if read.trees.is_empty() { "Sessions’ own copies of a project.".to_owned() } else { line },"kind":"actions",
        "value":safe.iter().map(|tree| &tree.removal).collect::<Vec<_>>(),
        "actions":[{"id":"remove-safe","title":"Remove…","style":"destructive","can":can,
            "confirm":{"title":format!("Remove {them}?"),"body":format!("Their folders go from {where_}{freed}. Git sees nothing in them that isn’t committed or merged. Their sessions’ conversations stay."),"button":"Remove"}}]});
    if !safe.is_empty() {
        row["aside"] = json!(size_words(bytes, measuring));
    }
    row
}

/// The archived sessions, with Delete… for all of them. (Unarchiving one is in the sidebar's Archived.)
/// Asked first in the words deleting them has everywhere, what was saved of their worktrees said.
fn archived_row(read: &Archived, measuring: bool) -> Value {
    let Sessions { each, asks } = &read.sessions;
    let n = each.len();
    let words = format!("{n} archived {}", if n == 1 { "session" } else { "sessions" });
    let mut row = json!({"id":"archived-sessions","title":if n == 0 { "No archived sessions".to_owned() } else { words.clone() },
        "line":"To keep one, unarchive it from Archived in the sidebar first.","kind":"actions","value":each,
        "actions":[{"id":"delete-archived","title":"Delete…","style":"destructive","can":if n == 0 { json!({"why":"None now."}) } else { json!(true) },
            "confirm":{"title":asks["title"],"body":asks["message"],"button":asks["label"]}}]});
    if n > 0 {
        row["aside"] = json!(size_words(read.bytes, measuring));
    } else {
        row["line"] = json!("Archive a session from its menu to put it away.");
        row["actions"][0].as_object_mut().expect("an action").remove("confirm");
    }
    row
}

pub fn page(read: &Read) -> Value {
    let where_ = in_words(&read.computer);
    let mut meter = unmeasured_meter();
    if let Some(measured) = &read.measured {
        if let Some(minutes) = measured.minutes_ago {
            meter["line"] = json!(measured_words(minutes));
        }
        meter["title"] = json!(format!("{} used by Kuvo", file_size(measured.total)));
        meter["parts"] = json!(measured.parts.iter().map(|p| {
            // (A measurement kept by an older box says Outputs the old way.)
            let title = if p.id == "made" { "Outputs" } else { p.title.as_str() };
            let mut part = json!({"id":p.id,"title":title,"value":p.bytes,"words":part_words(&p.id, p.bytes, read.library_limit)});
            if !p.folders.is_empty() {
                part["parts"] = json!(p.folders.iter().map(|(title, bytes)| json!({"title":title,"value":bytes,"words":file_size(*bytes)})).collect::<Vec<_>>());
            }
            part
        }).collect::<Vec<_>>());
    }
    if !read.measuring {
        meter.as_object_mut().expect("a meter").remove("busy");
    }
    if !read.measuring && let Some(problem) = &read.problem {
        if read.measured.is_none() {
            meter["title"] = json!("Storage size not known");
        }
        let age = meter["line"].as_str().map(|line| format!("{line}. ")).unwrap_or_default();
        meter["line"] = json!(format!("{age}It couldn’t be measured just now: {problem}"));
        meter["tone"] = json!("warning");
    }
    let mut computer = titled("computer", read.computer.as_str(), vec![meter]);
    computer["note"] = json!(format!("What Kuvo keeps on {where_}."));
    let folder_row = |id: String, title: String, folder: &Folder| {
        let mut row = json!({"id":id,"title":title,"line":folder.shown,"kind":"status"});
        if let Some(bytes) = folder.bytes {
            row["value"] = json!(bytes);
            row["unit"] = unit(bytes);
        } else {
            row["value"] = json!(if read.measuring { "Measuring…" } else { "Size not known" });
        }
        if let Some(opens) = &folder.opens {
            // (An action's row says a size not yet known beside its button.)
            if folder.bytes.is_none() {
                row["aside"] = row["value"].clone();
            }
            row["kind"] = json!("actions");
            row["actions"] = json!([{"id":"show","title":"Show in Finder","opens":opens}]);
        }
        row
    };
    let mut rows = vec![folder_row("home-folder".into(), "Kuvo’s folder".into(), &read.home)];
    for (index, (n, folder)) in read.outside.iter().enumerate() {
        rows.push(folder_row(format!("worktree-folder-{index}"), format!("{n} {} in", if *n == 1 { "worktree" } else { "worktrees" }), folder));
    }
    let folders = titled("folders", "Storage by Folder", rows);
    let mut groups = if read.unmeasured { vec![folders] } else { vec![computer, folders] };
    let mut notes = Vec::new();
    match &read.made {
        Ok(Made { copies, budget, older, low }) => {
            let (copies, budget, older) = (*copies, *budget, *older);
            let confirmation = budget_confirmation(older);
            let unit_budget = if budget < 1_000_000_000 { json!({"name":"MB","factor":1_000_000,"decimals":2,"rounding":"nearest"}) } else { json!({"name":"GB","factor":1_000_000_000,"decimals":2,"rounding":"nearest"}) };
            let mut clear = json!({"id":"older-copies","title":"Older versions","line":if older == 0 { "None kept." } else { "The newest version of each file, memory, skills and what’s kept always stay." },"kind":"actions","value":older,
                "actions":[{"id":"clear","title":"Clear…","style":"destructive","can":if older > 0 {json!(true)} else {json!({"why":"None kept."})},"confirm":{"title":"Clear older versions?","body":"Their copies go; each stays listed, without one. The newest version of each file, memory, skills and what’s kept stay.","button":"Clear"}}]});
            if older > 0 {
                clear["unit"] = unit(older);
            }
            let mut outputs = titled("outputs", "Outputs", vec![
                clear,
                json!({"id":"older-budget","title":"Keep older versions up to","line":"Past it, the oldest go first.","kind":"number","value":budget,"unit":unit_budget,"min":0,"can":true,"suggestions":[{"value":250000000,"title":"0.25 GB"},{"value":500000000,"title":"0.5 GB"},{"value":1000000000,"title":"1 GB"},{"value":2000000000u64,"title":"2 GB"},{"value":5000000000u64,"title":"5 GB"},{"value":10000000000u64,"title":"10 GB"}],"confirmBelow":{"value":older,"confirm":{"title":confirmation.title,"body":confirmation.body,"button":confirmation.button}}}),
            ]);
            outputs["note"] = json!(format!("{}. {OUTPUTS}", file_size(copies)));
            groups.push(outputs);
            if let Some(floor) = low {
                notes.push(json!({"words":format!("The disk is nearly full, so only the newest version of each file keeps a copy until {} is free again.",file_size(*floor)),"tone":"warning"}));
            }
        }
        Err(words) => {
            let mut outputs = titled("outputs", "Outputs", vec![json!({"id":"copies","title":words,"kind":"status","tone":"warning"})]);
            outputs["note"] = json!(OUTPUTS);
            groups.push(outputs);
        }
    }
    // Clean up: old sessions, by age; sessions' worktrees safe to remove; archived sessions; Kuvo's logs.
    let days = read.days;
    let since = AGES.iter().find(|(each, _)| *each == days).map_or("90 days", |(_, words)| words).to_lowercase();
    let mut clean = vec![json!({"id":"older-than","title":"Sessions not used for","kind":"choice","value":days.to_string(),"can":true,
        "choices":AGES.iter().map(|(days, words)| json!({"id":days.to_string(),"title":words})).collect::<Vec<_>>()})];
    match &read.old {
        None => {}
        Some(Ok(Sessions { each: old, asks })) => {
            let words = sessions_words(old.len());
            let mut row = json!({"id":"old-sessions","title":if old.is_empty() { format!("No sessions older than {since}") } else { format!("{words} not used in {since}") },
                "line":"Pinned sessions, bots’ sessions and ones at work always stay.","kind":"actions","value":old,
                "actions":[{"id":"clean-up","title":"Delete…","style":"destructive","can":true,
                    "confirm":{"title":format!("Delete {words} not used in {since}?"),"body":format!("{} Pinned sessions, bots’ sessions, ones at work and the files in your projects stay.", asks["message"].as_str().unwrap_or_default()),"button":"Delete"}}]});
            if old.is_empty() {
                row["actions"][0]["can"] = json!({"why":format!("None older than {since}.")});
                row["actions"][0].as_object_mut().expect("an action").remove("confirm");
            }
            clean.push(row);
        }
        Some(Err(words)) => clean.push(json!({"id":"old-sessions","title":"Old sessions","line":words,"kind":"status","tone":"warning"})),
    }
    match &read.trees {
        None => {}
        Some(Ok(trees)) => clean.push(trees_row(trees, read.measuring, &where_)),
        Some(Err(words)) => clean.push(json!({"id":"worktrees-safe","title":"Worktrees","line":words,"kind":"status","tone":"warning"})),
    }
    match &read.archived {
        None => {}
        Some(Ok(archived)) => clean.push(archived_row(archived, read.measuring)),
        Some(Err(words)) => clean.push(json!({"id":"archived-sessions","title":"Archived sessions","line":words,"kind":"status","tone":"warning"})),
    }
    match &read.downloads {
        None => clean.push(json!({"id":"browser-downloads","title":"Browser downloads","kind":"status"})),
        Some(Err(words)) => clean.push(json!({"id":"browser-downloads","title":"Browser downloads","line":words,"kind":"status","tone":"warning"})),
        Some(Ok(downloads)) => {
            let size = file_size(downloads.bytes);
            let line = match downloads.other {
                Some(bytes) => format!("Kuvo keeps {} of files it couldn’t verify.", file_size(bytes)),
                None => "Kuvo keeps completed downloads until you delete them.".to_owned(),
            };
            clean.push(json!({"id":"browser-downloads","title":"Browser downloads","line":line,"kind":"actions",
                "aside":size,"value":downloads.revision,
                "actions":[{"id":"delete","title":"Delete…","style":"destructive",
                    "can":if downloads.count == 0 {json!({"why":"No verified downloads to delete."})} else {json!(true)},
                    "confirm":{"title":format!("Delete completed downloads on {where_}?"),
                        "body":format!("You can undo this in Storage for 7 days. The files use {size} until then. Files in use and unverified files stay."),
                        "button":"Delete Downloads"}}]}));
            if let Some((bytes, revision)) = &downloads.deleted {
                clean.push(
                    json!({"id":"deleted-downloads","title":"Deleted downloads","kind":"actions",
                    "line":"Undo restores all downloads deleted in the last 7 days.",
                    "aside":file_size(*bytes),"value":revision,
                    "actions":[{"id":"undo","title":"Undo","can":true}]}),
                );
            }
        }
    }
    let logs = read.logs;
    clean.push(json!({"id":"logs","title":"Logs","line":if logs == 0 { "None now.".to_owned() } else { format!("{} now. What Kuvo and its engine write down as they run, to find what went wrong.", file_size(logs)) },"kind":"actions","value":logs,
        "actions":[{"id":"delete","title":"Delete…","style":"destructive","can":if logs > 0 {json!(true)} else {json!({"why":"None now."})},
            "confirm":{"title":format!("Delete Kuvo’s logs on {where_}?"),"body":"Logs being written start again from nothing. Your sessions, settings and files stay.","button":"Delete Logs"}}]}));
    groups.push(titled("clean-up", "Clean Up", clean));
    let mut page = made("storage", "Storage", groups);
    if !notes.is_empty() {
        page["notes"] = json!(notes);
    }
    page
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("used", Some("refresh")),
    super::marks::does("older-than", None),
    super::marks::does("deleted-downloads", Some("undo")),
    super::marks::asks("older-budget", None),
    super::marks::asks("older-copies", Some("clear")),
    super::marks::asks("old-sessions", Some("clean-up")),
    super::marks::asks("worktrees-safe", Some("remove-safe")),
    super::marks::asks("archived-sessions", Some("delete-archived")),
    super::marks::asks("browser-downloads", Some("delete")),
    super::marks::asks("logs", Some("delete")),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_librarys_copies_are_said_with_their_limit() {
        assert_eq!(part_words("library", 1_200_000_000, 5 * 1024 * 1024 * 1024), "1.2 GB of 5.4 GB");
        assert_eq!(part_words("browser", 300_000_000, 5 * 1024 * 1024 * 1024), "300 MB");
    }

    fn read(measured: bool) -> Read {
        let tree = |name: &str, bytes: Option<u64>, safe: bool| Tree { removal: json!({"path": format!("/trees/{name}"), "was": {"uncommitted": false, "ahead": 0}}), bytes, safe: Some(safe) };
        Read {
            computer: "This Mac".into(),
            measured: measured.then(|| Measured { minutes_ago: Some(5), total: 9_000_000_000, parts: vec![Part { id: "made".into(), title: "What agents made".into(), bytes: 400_000_000, folders: Vec::new() }] }),
            measuring: !measured,
            problem: None,
            unmeasured: false,
            home: Folder { shown: "~/.kuvo-code".into(), bytes: None, opens: None },
            outside: Vec::new(),
            made: Ok(Made { copies: 1_200_000_000, budget: 1_000_000_000, older: 805_000_000, low: None }),
            days: AGE,
            old: Some(Ok(Sessions::default())),
            trees: Some(Ok(Trees {
                trees: vec![
                    tree("a", measured.then_some(3_000_000_000), true),
                    tree("b", measured.then_some(800_000_000), true),
                    tree("c", measured.then_some(1_800_000_000), false),
                ],
                ready: true,
            })),
            archived: Some(Ok(Archived {
                sessions: Sessions {
                    each: vec![json!({"id": "ses_a", "was": {"updated": 1, "archived": true, "running": false}})],
                    asks: json!({"title": "Delete “Earlier work”?", "message": "The changes kept to restore its worktree are deleted too.", "label": "Delete"}),
                },
                bytes: measured.then_some(310_000_000),
            })),
            logs: 0,
            downloads: Some(Ok(Downloads::default())),
            library_limit: 5_000_000_000,
        }
    }

    fn row<'a>(page: &'a Value, id: &str) -> &'a Value {
        page["groups"].as_array().unwrap().iter().flat_map(|g| g["rows"].as_array().unwrap()).find(|r| r["id"] == id).unwrap_or_else(|| panic!("no row {id}"))
    }

    /// Outputs: a card with its size in the note, and two rows that each do something.
    #[test]
    fn outputs_are_a_card_of_two_rows_that_do_something() {
        let page = page(&read(true));
        let outputs = page["groups"].as_array().unwrap().iter().find(|g| g["id"] == "outputs").expect("an Outputs card");
        assert_eq!(outputs["title"], "Outputs");
        assert!(outputs["note"].as_str().unwrap().starts_with("1.2 GB. Each version"), "{outputs}");
        let rows: Vec<&str> = outputs["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(rows, ["older-copies", "older-budget"]);
        assert_eq!(row(&page, "older-copies")["title"], "Older versions");
        assert_eq!(row(&page, "older-copies")["unit"]["name"], "MB");
        assert_eq!(row(&page, "older-budget")["title"], "Keep older versions up to");
        // The meter's part says Outputs, even from a measurement an older box kept.
        assert_eq!(row(&page, "used")["parts"][0]["title"], "Outputs");
        let text = page.to_string().to_lowercase();
        assert!(!text.contains("what agents made") && !text.contains("agents-made"), "{text}");
    }

    /// Clean Up removes the worktrees safe to remove and deletes archived sessions right there;
    /// no row only sends you to another page.
    #[test]
    fn worktrees_and_archived_sessions_act_in_clean_up() {
        let page = page(&read(true));
        let trees = row(&page, "worktrees-safe");
        assert_eq!(trees["title"], "2 worktrees safe to remove");
        assert_eq!(trees["aside"], "3.8 GB");
        assert!(trees["line"].as_str().unwrap().ends_with("The other 1 (1.8 GB) is in use or has work not merged yet."), "{trees}");
        assert_eq!(trees["value"].as_array().unwrap().len(), 2, "only the safe ones go");
        assert_eq!(trees["actions"][0]["confirm"]["title"], "Remove 2 worktrees?");
        let archived = row(&page, "archived-sessions");
        assert_eq!(archived["title"], "1 archived session");
        assert_eq!(archived["aside"], "310 MB");
        // Asked first in the words deleting them has everywhere, the saved changes that go said.
        assert_eq!(archived["actions"][0]["confirm"], json!({"title": "Delete “Earlier work”?", "body": "The changes kept to restore its worktree are deleted too.", "button": "Delete"}));
        assert!(page["groups"].as_array().unwrap().iter().all(|g| g["id"] != "manage"));
        assert!(!page.to_string().contains("\"section\""), "no row opens another section");
    }

    /// Old sessions' saved changes are said before they're deleted too; with none, nothing is asked.
    #[test]
    fn old_sessions_say_what_goes_with_them() {
        let mut some = read(true);
        some.old = Some(Ok(Sessions { each: vec![json!({"id": "ses_old", "was": {}})], asks: json!({"title": "Delete “Old”?", "message": "Its worktree and changes that weren’t committed are deleted too.", "label": "Delete"}) }));
        let body = row(&page(&some), "old-sessions")["actions"][0]["confirm"]["body"].as_str().unwrap().to_owned();
        assert!(body.starts_with("Its worktree and changes that weren’t committed are deleted too. Pinned sessions"), "{body}");
        assert!(row(&page(&read(true)), "old-sessions")["actions"][0].get("confirm").is_none());
    }

    /// While it's first measured, the meter has no title: Measuring… beside Refresh says it. Once
    /// measured, its title is the size.
    #[test]
    fn the_meter_being_measured_has_no_title() {
        let measuring = page(&read(false));
        let used = row(&measuring, "used");
        assert_eq!((used["title"].as_str(), used["busy"].as_str()), (Some(""), Some("Measuring…")));
        assert_eq!(used["actions"][0]["title"], "Refresh");
        assert_eq!(row(&page(&read(true)), "used")["title"], "9 GB used by Kuvo");
    }

    /// Before they're measured, their sizes say so: never 0.
    #[test]
    fn unmeasured_sizes_in_clean_up_are_measuring() {
        let page = page(&read(false));
        assert_eq!(row(&page, "worktrees-safe")["aside"], "Measuring…");
        assert!(!row(&page, "worktrees-safe")["line"].as_str().unwrap().contains('('), "no size for the others");
        assert_eq!(row(&page, "archived-sessions")["aside"], "Measuring…");
        let mut shown = read(false);
        shown.home.opens = Some("file:///Users/sam/.kuvo-code".into());
        assert_eq!(row(&super::page(&shown), "home-folder")["aside"], "Measuring…");
        assert!(!row(&page, "worktrees-safe")["actions"][0]["confirm"]["body"].as_str().unwrap().contains("0 bytes"));
    }

    #[test]
    fn a_measurement_says_how_long_ago_it_was() {
        assert_eq!(measured_words(0), "Measured just now");
        assert_eq!(measured_words(59), "Measured 59 min ago");
        assert_eq!(measured_words(119), "Measured 1 hour ago");
        assert_eq!(measured_words(180), "Measured 3 hours ago");
    }
}
