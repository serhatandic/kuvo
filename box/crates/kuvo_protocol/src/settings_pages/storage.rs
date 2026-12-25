//! Storage's page: how much is free on a computer and how much of it Kuvo takes, what can go to
//! make room, and where new worktrees go. A size that isn't known is never said as one.

use std::hash::{Hash, Hasher};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::{file_size, in_words, page as made, titled};

/// The ages old sessions go by, in days.
pub const AGES: [(u64, &str); 3] = [(30, "Not used for 30 days"), (90, "Not used for 90 days"), (365, "Not used for a year")];
/// What older versions and downloads take before they get a row.
pub const WORTH_A_ROW: u64 = 500_000_000;
/// Something Kuvo doesn't clear itself is named once it takes this much.
pub const WORTH_NAMING: u64 = 1_000_000_000;

/// The disk Kuvo's own folder is on.
#[derive(Clone, Copy, Debug)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
    pub almost_full: bool,
}

/// What Kuvo takes, as last measured.
#[derive(Clone, Debug, Default)]
pub struct Measured {
    /// Those put away since aren't in it any more.
    pub kuvo: u64,
    pub minutes_ago: u64,
}

/// How a worktree stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stands {
    Done,
    /// Used lately, so many minutes ago. (None: that isn't known.)
    Lately(Option<u64>),
    AtWork,
    /// It can't go now, and why.
    Stays(String),
    /// It's asked to go, and hasn't yet.
    Going,
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub path: String,
    /// Its session's title, or its branch.
    pub title: String,
    pub project: String,
    pub bytes: Option<u64>,
    pub stands: Stands,
}

#[derive(Clone, Debug, Default)]
pub struct Trees {
    pub trees: Vec<Tree>,
    /// Git was asked which of them are merged.
    pub ready: bool,
    /// Those put away whose session was deleted.
    pub alone: Vec<Alone>,
}

/// A worktree put away that no session goes on in: it's kept for a week from then.
#[derive(Clone, Debug, Default)]
pub struct Alone {
    pub path: String,
    pub branch: String,
    pub project: String,
    /// What it took on the disk.
    pub bytes: Option<u64>,
    /// How long it's still kept.
    pub hours: u64,
}

/// What the page was asked to put away, as far as it is.
#[derive(Clone, Debug, Default)]
pub struct Room {
    pub going: bool,
    pub of: usize,
    pub done: usize,
    pub bytes: u64,
    /// Those that stayed: each one's title, and why.
    pub stayed: Vec<(String, String)>,
}

/// The sessions here not used for an age, and what deleting them takes.
#[derive(Clone, Debug, Default)]
pub struct Old {
    pub days: u64,
    /// Each as read (`id`, `was`): one changed since is left.
    pub each: Vec<Value>,
    pub bytes: Option<u64>,
    /// What goes with them, in words (`kuvo/sessions/deletes`).
    pub message: String,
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

/// Something large that's the person's to clear.
#[derive(Clone, Debug)]
pub struct Yours {
    pub id: String,
    pub title: String,
    pub icon: &'static str,
    pub bytes: u64,
    /// The address the app beside it opens it at, where it can show it.
    pub opens: Option<String>,
}

/// Where new worktrees go.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Place {
    /// The folder chosen, as it's kept; empty for the default.
    pub chosen: String,
    /// Where they go now, as it's shown (`~/…`).
    pub shown: String,
    /// Why it can't be changed here.
    pub why: Option<String>,
    /// What's wrong with it.
    pub problem: Option<String>,
}

/// What Storage's page is made from. None: not read (a search reads only what's quick).
#[derive(Clone, Debug)]
pub struct Read {
    /// This computer's title for who asks ("This Mac").
    pub computer: String,
    pub disk: Option<Disk>,
    pub measured: Option<Measured>,
    pub measuring: bool,
    /// Why it couldn't be measured last.
    pub problem: Option<String>,
    pub room: Option<Room>,
    pub trees: Option<Result<Trees, String>>,
    /// For each age, the shortest first.
    pub old: Option<Result<Vec<Old>, String>>,
    /// What older versions of files take.
    pub older: Option<Result<u64, String>>,
    /// The most they may take.
    pub older_most: u64,
    pub downloads: Option<Result<Downloads, String>>,
    pub yours: Vec<Yours>,
    /// Older versions and downloads get a row once they take this much (`WORTH_A_ROW`).
    pub worth_a_row: u64,
    pub place: Option<Result<Place, String>>,
}

/// What's wrong with the folder new worktrees go in (`kuvo/worktrees/where`), for one project or all.
pub fn place_problem(places: &Value) -> Option<String> {
    let projects: Vec<&Value> = places["projects"].as_array().into_iter().flatten().collect();
    let unmade = |place: &&Value| place["exists"] == false && place["canMake"] == false;
    let inside = |place: &&Value| place["inside"] == true && place["ignored"] != true;
    if let Some(place) = projects.iter().copied().find(unmade) {
        let shown = place["folder"].as_str().unwrap_or("it");
        return Some(format!("Kuvo can’t make {shown}. Choose another folder."));
    }
    let names: Vec<_> = projects.iter().copied().filter(inside).filter_map(|place| place["name"].as_str()).collect();
    let whose = match names.as_slice() {
        [] => return None,
        [one] => format!("{one}’s repository"),
        [one, rest @ ..] => format!("the repositories of {one} and {} more", rest.len()),
    };
    Some(format!("It’s inside {whose}, so Git would list each worktree as new files there. Choose a folder outside it."))
}

/// A worktree's id on the page, from its folder's path (a route segment, not a path).
pub fn tree_id(path: &str) -> String {
    format!("tree-{}", URL_SAFE_NO_PAD.encode(path))
}

/// The folder a worktree's id names.
pub fn tree_path(id: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(id.strip_prefix("tree-")?).ok()?;
    String::from_utf8(bytes).ok()
}

fn count(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// A sum of sizes, where every one of them was measured.
fn total(sizes: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    sizes.into_iter().try_fold(0u64, |sum, bytes| Some(sum + bytes?))
}

/// A size at a row's end: in words, or that it's being measured. Not known: nothing is said.
fn size(row: &mut Value, bytes: Option<u64>, measuring: bool) {
    match bytes {
        Some(bytes) => row["aside"] = json!(file_size(bytes)),
        None if measuring => row["measuring"] = json!(true),
        None => {}
    }
}

/// How long ago something was used.
fn ago(minutes: u64) -> String {
    match minutes {
        0 => "just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        1440..2880 => "yesterday".into(),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// A reason's sentence, as part of another.
fn within(why: &str) -> String {
    let mut letters = why.trim_end_matches('.').chars();
    letters.next().map(|first| first.to_lowercase().chain(letters).collect()).unwrap_or_default()
}

/// A size of the whole disk's order: what's under a gigabyte says nothing beside it.
pub(super) fn about(bytes: u64) -> String {
    const GB: u64 = 1_000_000_000;
    file_size(if bytes >= 10 * GB { (bytes + GB / 2) / GB * GB } else { bytes })
}

/// A card of its own with no heading over it.
pub(super) fn apart(id: &str, rows: Vec<Value>) -> Value {
    json!({"id":id,"apart":true,"rows":rows})
}

/// How much is free, and whose the rest is. What isn't measured yet isn't told apart.
fn meter(read: &Read, disk: &Disk) -> Value {
    let used = disk.total.saturating_sub(disk.free);
    let part = |id: &str, title: &str, bytes: u64| json!({"id":id,"title":title,"value":bytes,"words":about(bytes)});
    let mut meter = json!({"id":"used","title":format!("{} free", about(disk.free)),"kind":"meter","whole":disk.total});
    meter["parts"] = match &read.measured {
        Some(measured) => json!([part("kuvo", "Kuvo", measured.kuvo), part("rest", "Everything else", used.saturating_sub(measured.kuvo))]),
        None => json!([part("rest", "In use", used)]),
    };
    if disk.almost_full {
        meter["tone"] = json!("warning");
    }
    let old = read.measured.as_ref().is_some_and(|measured| measured.minutes_ago >= 60);
    let line = match (&read.problem, &read.measured) {
        (_, None) if read.measuring => Some("Measuring what Kuvo takes. The first time takes about a minute.".to_owned()),
        (_, Some(measured)) if read.measuring && old => Some(format!("What Kuvo takes was measured {}. Measuring again…", ago(measured.minutes_ago))),
        (Some(problem), _) if !read.measuring => Some(format!("What Kuvo takes couldn’t be measured just now: {problem}")),
        _ => None,
    };
    if let Some(line) = line {
        meter["line"] = json!(line);
    }
    meter
}

/// What putting them away is at, or came to.
fn room_row(room: &Room) -> Value {
    if room.going {
        let title = if room.of == 1 { "Putting away 1 worktree".to_owned() } else { format!("Putting away {} of {} worktrees", (room.done + room.stayed.len() + 1).min(room.of), room.of) };
        let mut row = json!({"id":"putting-away","title":title,"line":"You can leave this page.","kind":"status","state":"going"});
        if room.bytes > 0 {
            row["aside"] = json!(format!("{} so far", file_size(room.bytes)));
        }
        return row;
    }
    let mut stayed = room.stayed.iter().take(2).map(|(title, why)| format!("“{title}” ({})", within(why))).collect::<Vec<_>>();
    if room.stayed.len() > 2 {
        stayed.push(format!("{} more", room.stayed.len() - 2));
    }
    let stayed = match stayed.as_slice() {
        [] => None,
        [one] => Some(format!("1 stayed: {one}.")),
        [rest @ .., last] => Some(format!("{} stayed: {} and {last}.", room.stayed.len(), rest.join(", "))),
    };
    if room.done == 0 {
        return json!({"id":"putting-away","title":"Nothing was put away","line":stayed,"kind":"status"});
    }
    let back = if room.done == 1 { "It comes back when you continue its session." } else { "Each comes back when you continue its session." };
    json!({"id":"putting-away","title":format!("{} put away", count(room.done, "worktree")),"line":stayed.unwrap_or_else(|| back.into()),
        "kind":"status","state":"done","aside":file_size(room.bytes)})
}

/// The worktrees still in use, as a list to pick from: those at work can't be picked.
fn in_use(trees: &[&Tree], measuring: bool, where_: &str) -> Value {
    let mut sorted = trees.to_vec();
    sorted.sort_by(|one, other| other.bytes.cmp(&one.bytes).then_with(|| one.title.cmp(&other.title)));
    let items = sorted.into_iter().map(|tree| {
        let line = match &tree.stands {
            Stands::AtWork => format!("{}, at work now", tree.project),
            Stands::Stays(why) => format!("{}, {}", tree.project, within(why)),
            Stands::Lately(Some(minutes)) => format!("{}, used {}", tree.project, ago(*minutes)),
            _ => tree.project.clone(),
        };
        let mut item = json!({"id":tree_id(&tree.path),"title":tree.title,"line":line,"can":true});
        match &tree.stands {
            Stands::AtWork => {
                item["can"] = json!({"why":"An agent works in it."});
                item["state"] = json!("going");
            }
            Stands::Stays(why) => item["can"] = json!({"why":why}),
            _ => {}
        }
        if let Some(bytes) = tree.bytes {
            item["value"] = json!(bytes);
        }
        size(&mut item, tree.bytes, measuring);
        item
    });
    let mut row = json!({"id":"worktrees-in-use","title":format!("{} still in use", count(trees.len(), "worktree")),"kind":"open",
        "actions":[{"id":"put-away","title":"Put Away"}],
        "pick":{"title":"Worktrees in Use","action":"put-away",
            "line":"A worktree is a session’s own copy of a project. Putting one away keeps your changes, but not build files or installed packages.",
            "none":"Largest first.","some":format!("{{size}} on {where_}"),"button":"Put Away","buttonSome":"Put {n} Away",
            "items":items.collect::<Vec<_>>()}});
    size(&mut row, total(trees.iter().map(|tree| tree.bytes)), measuring);
    row
}

fn tree_rows(read: &Trees, measuring: bool, where_: &str) -> Vec<Value> {
    let (done, others): (Vec<&Tree>, Vec<&Tree>) = read.trees.iter().filter(|tree| tree.stands != Stands::Going).partition(|tree| tree.stands == Stands::Done);
    let mut rows = Vec::new();
    if !done.is_empty() {
        let back = if done.len() == 1 { "It comes back when you continue its session." } else { "Each comes back when you continue its session." };
        let line = if read.ready { format!("Merged, or not used for a day. {back}") } else { format!("Not used for a day. {back} Looking for merged ones…") };
        // (A yes is to these ones: with others among them, the row is another.)
        let mut ids: Vec<String> = done.iter().map(|tree| tree_id(&tree.path)).collect();
        ids.sort_unstable();
        let mut row = json!({"id":"worktrees-done","title":format!("{} you’re done with", count(done.len(), "worktree")),"line":line,"kind":"actions",
            "value":ids,"actions":[{"id":"put-away","title":"Put Away"}]});
        size(&mut row, total(done.iter().map(|tree| tree.bytes)), measuring);
        rows.push(row);
    } else if !read.ready {
        rows.push(json!({"id":"worktrees-done","title":"Looking for worktrees you’re done with…","kind":"status","state":"going"}));
    }
    if !others.is_empty() {
        rows.push(in_use(&others, measuring, where_));
    }
    rows
}

/// The worktrees of deleted sessions that can still come back, those that go first at the top.
fn alone_row(alone: &[Alone]) -> Value {
    let mut sorted: Vec<&Alone> = alone.iter().collect();
    sorted.sort_by(|one, other| one.hours.cmp(&other.hours).then_with(|| one.branch.cmp(&other.branch)));
    let items = sorted.into_iter().map(|tree| {
        let goes = match tree.hours {
            0..24 => "goes within a day".to_owned(),
            hours => format!("goes in {}", count(hours.div_ceil(24) as usize, "day")),
        };
        let mut item = json!({"id":tree_id(&tree.path),"title":tree.branch,"line":format!("{}, {goes}", tree.project),"can":true});
        if let Some(bytes) = tree.bytes {
            item["value"] = json!(bytes);
        }
        size(&mut item, tree.bytes, false);
        item
    });
    let line = if alone.len() == 1 { "It was put away, and its session is deleted. It goes after a week." } else { "They were put away, and their sessions are deleted. Each goes after a week." };
    json!({"id":"worktrees-alone","title":format!("{} without a session", count(alone.len(), "worktree")),"line":line,"kind":"open",
        "actions":[{"id":"put-back","title":"Put Back"}],
        "pick":{"title":"Worktrees of Deleted Sessions","action":"put-back",
            "line":"One you put back has your changes again, in the folder it was in. Start a session there to go on. Installed packages and build files don’t come back.",
            "none":"Those that go first are at the top.","some":"They took {size}.","button":"Put Back","buttonSome":"Put {n} Back",
            "items":items.collect::<Vec<_>>()}})
}

/// What goes with the sessions besides their conversations, from the words deleting them has.
fn goes_too(message: &str) -> String {
    let message = message.strip_prefix("Their messages and undo snapshots go too.").unwrap_or(message);
    message.strip_suffix("This can’t be undone.").unwrap_or(message).trim().to_owned()
}

/// What stands for the sessions listed and how each was read: the form's revision holds it, so a
/// dialog is only ever for the sessions it counted.
fn stamp(each: &[Value]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    json!(each).to_string().hash(&mut hasher);
    hasher.finish()
}

fn old_row(ages: &[Old], measuring: bool, where_: &str) -> Option<Value> {
    let first = ages.first().filter(|old| !old.each.is_empty())?;
    let choices = ages.iter().map(|old| {
        let title = AGES.iter().find(|(days, _)| *days == old.days).map_or("", |(_, words)| words);
        let n = old.each.len();
        let mut choice = json!({"id":old.days.to_string(),"title":title});
        if n == 0 {
            choice["aside"] = json!("None");
            choice["can"] = json!({"why":"None"});
            return choice;
        }
        choice["aside"] = json!(match old.bytes {
            Some(bytes) => format!("{}, {}", count(n, "session"), file_size(bytes)),
            None => count(n, "session"),
        });
        choice["submit"] = json!(format!("Delete {}", if n == 1 { "1 Session".to_owned() } else { format!("{n} Sessions") }));
        let too = goes_too(&old.message);
        if !too.is_empty() {
            choice["note"] = json!(too);
        }
        choice
    });
    let mut row = json!({"id":"old-sessions","title":format!("{} not used for {} days", count(first.each.len(), "session"), first.days),"kind":"actions",
        "value":first.each,
        "actions":[{"id":"delete","title":"Delete…","itemChanged":stamp(&first.each),"form":{
            "title":"Delete old sessions?","submit":"Delete Sessions","style":"destructive",
            "line":format!("Their conversations are deleted from {where_} for good. Pinned sessions and bots’ sessions stay."),
            "fields":[{"id":"days","title":"","kind":"choice","look":"rows","value":first.days.to_string(),"choices":choices.collect::<Vec<_>>()}]}}]});
    size(&mut row, first.bytes, measuring);
    Some(row)
}

fn couldnt(id: &str, title: &str, words: &str) -> Value {
    json!({"id":id,"title":title,"line":words,"kind":"status","tone":"warning"})
}

pub fn page(read: &Read) -> Value {
    let where_ = in_words(&read.computer);
    let mut groups = Vec::new();
    match &read.disk {
        Some(disk) => groups.push(apart("computer", vec![meter(read, disk)])),
        None => groups.push(apart("computer", vec![couldnt("used", "Free space not known", &format!("Kuvo couldn’t ask {where_} how much is free."))])),
    }

    let mut rows = Vec::new();
    // (Everything was read, and none of it takes much.)
    let mut known = !read.measuring && read.measured.is_some();
    if let Some(room) = &read.room {
        rows.push(room_row(room));
    }
    match &read.trees {
        Some(Ok(trees)) => {
            known &= trees.ready;
            rows.extend(tree_rows(trees, read.measuring, &where_));
        }
        Some(Err(words)) => rows.push(couldnt("worktrees-done", "Worktrees", words)),
        None => known = false,
    }
    match &read.old {
        Some(Ok(ages)) => rows.extend(old_row(ages, read.measuring, &where_)),
        Some(Err(words)) => rows.push(couldnt("old-sessions", "Old sessions", words)),
        None => known = false,
    }
    match &read.older {
        Some(Ok(bytes)) if *bytes >= read.worth_a_row => rows.push(json!({"id":"older-copies","title":"Older versions of files agents changed","kind":"actions","value":bytes,
            "line":format!("Kuvo keeps up to {} of them. A deleted file’s last copy goes after 30 days, unless it’s pinned or an agent showed it to you.", file_size(read.older_most)),"aside":file_size(*bytes),
            "actions":[{"id":"clear","title":"Delete…","confirm":{"title":"Delete older versions?",
                "body":"You can’t go back to how a file was before. The files themselves and their newest version stay.","button":"Delete Older Versions"}}]})),
        Some(Ok(_)) => {}
        Some(Err(words)) => rows.push(couldnt("older-copies", "Older versions of files agents changed", words)),
        None => known = false,
    }
    match &read.downloads {
        Some(Ok(downloads)) => {
            if downloads.bytes >= read.worth_a_row && downloads.count > 0 {
                rows.push(json!({"id":"browser-downloads","title":"Browser downloads","kind":"actions","aside":file_size(downloads.bytes),"value":downloads.revision,
                    "actions":[{"id":"delete","title":"Delete…","confirm":{"title":"Delete browser downloads?",
                        "body":"You can undo this for 7 days, so the space comes free after that.","button":"Delete Downloads"}}]}));
            }
            if let Some((bytes, revision)) = &downloads.deleted {
                rows.push(json!({"id":"deleted-downloads","title":"Browser downloads deleted","line":"Their space comes free after 7 days. You can undo it until then.","kind":"actions","state":"done",
                    "aside":file_size(*bytes),"value":revision,"actions":[{"id":"undo","title":"Undo"}]}));
            }
        }
        Some(Err(words)) => rows.push(couldnt("browser-downloads", "Browser downloads", words)),
        None => known = false,
    }
    if !rows.is_empty() {
        groups.push(titled("make-room", "Make Room", rows));
    } else if known && read.yours.is_empty() {
        groups.push(apart("make-room", vec![json!({"id":"nothing","title":"Nothing here is worth clearing","line":"What Kuvo keeps here is in use.","kind":"status","state":"done"})]));
    }

    if let Some(Ok(trees)) = &read.trees
        && !trees.alone.is_empty()
    {
        groups.push(titled("kept", "Kept for a Week", vec![alone_row(&trees.alone)]));
    }

    if !read.yours.is_empty() {
        groups.push(titled("yours", "Only You Can Clear These", read.yours.iter().map(|yours| {
            let mut row = json!({"id":yours.id,"title":yours.title,"icon":yours.icon,"plainIcon":true,"kind":"status","aside":file_size(yours.bytes)});
            if let Some(opens) = &yours.opens {
                row["kind"] = json!("actions");
                row["actions"] = json!([{"id":"show","title":"Show","opens":opens}]);
            }
            row
        }).collect()));
    }

    groups.push(apart("place", vec![match &read.place {
        None => json!({"id":"worktrees-folder","title":"New worktrees go in","kind":"status","busy":"Reading…"}),
        Some(Ok(place)) => {
            let mut row = json!({"id":"worktrees-folder","title":"New worktrees go in","line":place.problem.as_deref().unwrap_or(&place.shown),"kind":"folder","value":place.chosen,"placeholder":place.shown,
                "folder":{"choose":"Choose a Folder…","clear":"Default Folder","prompt":"Choose","message":"Choose where new worktrees go. Each one is a folder in it.","button":"Change…"},
                "can":place.why.as_ref().map_or(json!(true), |why| json!({"why":why}))});
            if place.problem.is_some() {
                row["tone"] = json!("warning");
            }
            row
        }
        Some(Err(words)) => couldnt("worktrees-folder", "New worktrees go in", words),
    }]));
    made("storage", "Storage", groups)
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("deleted-downloads", Some("undo")),
    super::marks::asks("worktrees-folder", None),
    super::marks::asks("worktrees-done", Some("put-away")),
    super::marks::asks("worktrees-in-use", Some("put-away")),
    super::marks::asks("worktrees-alone", Some("put-back")),
    super::marks::asks("old-sessions", Some("delete")),
    super::marks::asks("older-copies", Some("clear")),
    super::marks::asks("browser-downloads", Some("delete")),
];

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn tree(name: &str, bytes: Option<u64>, stands: Stands) -> Tree {
        Tree { path: format!("/trees/{name}"), title: name.into(), project: "app".into(), bytes, stands }
    }

    fn read() -> Read {
        Read {
            computer: "studio-mini".into(),
            disk: Some(Disk { free: 76 * GB, total: 494 * GB, almost_full: false }),
            measured: Some(Measured { kuvo: 98 * GB, minutes_ago: 3 }),
            measuring: false,
            problem: None,
            room: None,
            trees: Some(Ok(Trees {
                trees: vec![
                    tree("done", Some(3 * GB), Stands::Done),
                    tree("merged", Some(GB / 2), Stands::Done),
                    tree("small", Some(GB), Stands::Lately(Some(240))),
                    tree("large", Some(4 * GB), Stands::AtWork),
                    tree("held", Some(2 * GB), Stands::Stays("Its session is paused.".into())),
                ],
                ready: true,
                alone: Vec::new(),
            })),
            old: Some(Ok(vec![
                Old { days: 30, each: vec![json!({"id":"a","was":{}}), json!({"id":"b","was":{}})], bytes: Some(GB), message: "Their messages and undo snapshots go too. The worktree they were in is deleted too, with changes that weren’t committed. This can’t be undone.".into() },
                Old { days: 90, ..Default::default() },
            ])),
            older: Some(Ok(120_000_000)),
            older_most: 1_000_000_000,
            downloads: Some(Ok(Downloads::default())),
            worth_a_row: WORTH_A_ROW,
            yours: Vec::new(),
            place: Some(Ok(Place { shown: "~/.kuvo-code".into(), ..Default::default() })),
        }
    }

    fn row<'a>(page: &'a Value, id: &str) -> Option<&'a Value> {
        page["groups"].as_array().unwrap().iter().flat_map(|g| g["rows"].as_array().unwrap()).find(|r| r["id"] == id)
    }

    #[test]
    fn the_meter_stays_while_the_worktrees_folder_is_checked() {
        let mut facts = read();
        let before = page(&facts);
        facts.place = None;
        let checking = page(&facts);
        assert_eq!(row(&checking, "used"), row(&before, "used"));
        let folder = row(&checking, "worktrees-folder").unwrap();
        assert!(folder["busy"].is_string() && folder.get("can").is_none());
    }

    #[test]
    fn a_yes_to_the_worktrees_done_with_is_to_those_ones() {
        let mut facts = read();
        let before = row(&page(&facts), "worktrees-done").unwrap()["value"].clone();
        assert_eq!(before.as_array().unwrap().len(), 2);
        // (Another in place of one: as many, and as large.)
        facts.trees.as_mut().unwrap().as_mut().unwrap().trees[0] = tree("another", Some(3 * GB), Stands::Done);
        let after = page(&facts);
        assert_ne!(row(&after, "worktrees-done").unwrap()["value"], before);
    }

    #[test]
    fn whats_done_with_goes_with_one_press_and_the_rest_is_picked_largest_first() {
        let page = page(&read());
        let meter = row(&page, "used").unwrap();
        assert_eq!((meter["title"].as_str(), meter["whole"].as_u64()), (Some("76 GB free"), Some(494 * GB)));
        assert_eq!(meter["parts"][1]["words"], "320 GB");
        let done = row(&page, "worktrees-done").unwrap();
        assert_eq!((done["title"].as_str(), done["aside"].as_str()), (Some("2 worktrees you’re done with"), Some("3.5 GB")));
        assert!(done["actions"][0].get("confirm").is_none(), "each comes back, so nothing is asked");
        let used = row(&page, "worktrees-in-use").unwrap();
        assert_eq!((used["title"].as_str(), used["aside"].as_str()), (Some("3 worktrees still in use"), Some("7 GB")));
        let items = used["pick"]["items"].as_array().unwrap();
        assert_eq!(items.iter().map(|item| item["line"].as_str().unwrap()).collect::<Vec<_>>(), ["app, at work now", "app, its session is paused", "app, used 4 h ago"]);
        assert_eq!(items.iter().map(|item| item["can"] == true).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!(tree_path(items[0]["id"].as_str().unwrap()).as_deref(), Some("/trees/large"));
    }

    #[test]
    fn those_of_deleted_sessions_can_be_put_back_until_their_week_is_over() {
        let mut read = read();
        assert!(row(&page(&read), "worktrees-alone").is_none());
        let alone = |branch: &str, hours| Alone { path: format!("/trees/{branch}"), branch: branch.into(), project: "app".into(), bytes: Some(GB), hours };
        let Some(Ok(trees)) = &mut read.trees else { unreachable!() };
        trees.alone = vec![alone("later", 150), alone("last", 3), alone("next", 24)];
        let page = page(&read);
        let kept = row(&page, "worktrees-alone").unwrap();
        assert_eq!(kept["title"], "3 worktrees without a session");
        let items = kept["pick"]["items"].as_array().unwrap();
        assert_eq!(items.iter().map(|item| item["line"].as_str().unwrap()).collect::<Vec<_>>(), ["app, goes within a day", "app, goes in 1 day", "app, goes in 7 days"]);
        assert_eq!(tree_path(items[0]["id"].as_str().unwrap()).as_deref(), Some("/trees/last"));
    }

    #[test]
    fn small_things_have_no_row_and_with_nothing_large_it_says_so() {
        let mut read = read();
        assert!(row(&page(&read), "older-copies").is_none() && row(&page(&read), "browser-downloads").is_none());
        read.trees = Some(Ok(Trees { ready: true, ..Default::default() }));
        read.old = Some(Ok(vec![Old { days: 30, ..Default::default() }]));
        assert!(row(&page(&read), "nothing").is_some());
        // Not all of it read: that isn't said.
        for unknown in [
            Read { measuring: true, ..read.clone() },
            Read { trees: Some(Ok(Trees::default())), ..read.clone() },
            Read { trees: Some(Err("They can’t be read.".into())), ..read.clone() },
            Read { old: None, ..read.clone() },
        ] {
            assert!(row(&page(&unknown), "nothing").is_none());
        }
        read.older = Some(Ok(3_600_000_000));
        assert_eq!(row(&page(&read), "older-copies").unwrap()["aside"], "3.6 GB");
    }

    #[test]
    fn a_size_not_measured_yet_is_never_a_number() {
        let mut read = Read { measured: None, measuring: true, ..read() };
        let Some(Ok(trees)) = &mut read.trees else { unreachable!() };
        trees.trees[0].bytes = None;
        let page = page(&read);
        assert_eq!(row(&page, "used").unwrap()["parts"].as_array().unwrap().len(), 1, "what’s Kuvo’s isn’t told apart");
        assert_eq!((&row(&page, "worktrees-done").unwrap()["aside"], &row(&page, "worktrees-done").unwrap()["measuring"]), (&Value::Null, &json!(true)));
        assert_eq!(row(&page, "worktrees-done").unwrap()["actions"][0]["id"], "put-away", "it can go already");
        assert_eq!(row(&super::page(&Read { disk: None, ..read }), "used").unwrap()["title"], "Free space not known");
    }

    #[test]
    fn putting_away_says_how_far_it_is_and_what_stayed_and_why() {
        let said = |room: Room| {
            let row = room_row(&room);
            (row["title"].as_str().unwrap().to_owned(), row["line"].as_str().unwrap().to_owned())
        };
        let going = Room { going: true, of: 62, done: 17, bytes: 4 * GB, stayed: vec![] };
        assert_eq!(said(going.clone()).0, "Putting away 18 of 62 worktrees");
        assert_eq!(room_row(&going)["aside"], "4 GB so far");
        let stayed = |n: usize| (0..n).map(|at| (format!("T{at}"), "An agent works in it.".to_owned())).collect::<Vec<_>>();
        assert_eq!(said(Room { of: 1, done: 1, ..Default::default() }), ("1 worktree put away".into(), "It comes back when you continue its session.".into()));
        assert_eq!(said(Room { of: 3, done: 2, stayed: stayed(1), ..Default::default() }).1, "1 stayed: “T0” (an agent works in it).");
        assert_eq!(said(Room { of: 9, done: 5, stayed: stayed(4), ..Default::default() }).1, "4 stayed: “T0” (an agent works in it), “T1” (an agent works in it) and 2 more.");
        assert_eq!(said(Room { of: 1, stayed: stayed(1), ..Default::default() }).0, "Nothing was put away");
    }

    #[test]
    fn each_age_says_how_many_go_and_what_goes_with_them() {
        let page = page(&read());
        let form = &row(&page, "old-sessions").unwrap()["actions"][0]["form"];
        let choices = &form["fields"][0]["choices"];
        assert_eq!(choices[0]["aside"], "2 sessions, 1 GB");
        assert_eq!(choices[0]["submit"], "Delete 2 Sessions");
        assert_eq!(choices[0]["note"], "The worktree they were in is deleted too, with changes that weren’t committed.");
        assert_eq!((choices[1]["aside"].as_str(), choices[1]["can"]["why"].as_str()), (Some("None"), Some("None")));
    }

    #[test]
    fn a_folder_that_doesnt_work_says_why_and_for_which_project() {
        let place = |name: &str, more: Value| {
            let mut place = json!({"name":name,"folder":"/trees","exists":true});
            place.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            place
        };
        let said = |projects: Vec<Value>| place_problem(&json!({"projects":projects}));
        assert_eq!(said(vec![place("app", json!({})), place("site", json!({"inside":true,"ignored":true}))]), None);
        assert_eq!(said(vec![place("app", json!({"exists":false,"canMake":false}))]).unwrap(), "Kuvo can’t make /trees. Choose another folder.");
        let inside = || json!({"inside":true});
        assert!(said(vec![place("app", inside())]).unwrap().starts_with("It’s inside app’s repository, so"));
        assert!(said(vec![place("app", inside()), place("site", inside())]).unwrap().contains("app and 1 more"));
    }

    #[test]
    fn a_worktrees_id_names_its_folder_and_back() {
        let id = tree_id("/Users/sam/.kuvo-code/data/opencode/worktree/kuvo/fix");
        assert!(!id[5..].contains('/'));
        assert_eq!(tree_path(&id).as_deref(), Some("/Users/sam/.kuvo-code/data/opencode/worktree/kuvo/fix"));
        assert_eq!(tree_path("tree-*"), None);
    }
}
