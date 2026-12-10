//! Storage's page: how much Kuvo keeps on a computer, by part and by folder; how much older
//! versions of what agents made keep; and what can be cleaned up.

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

/// What agents made, as the box keeps it (`kuvo/artifacts/storage`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Made {
    pub copies: u64,
    pub budget: u64,
    pub older: u64,
    /// The space to be free again, where the disk is nearly full.
    pub low: Option<u64>,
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
    /// What agents made, or why it couldn't be read, in words.
    pub made: Result<Made, String>,
    /// Clean Up's age.
    pub days: u64,
    /// The sessions older than it, each as read (`id`, `was`), or why they couldn't be read, in
    /// words; none where they weren't read (a search).
    pub old: Option<Result<Vec<Value>, String>>,
    /// The size of Kuvo's logs.
    pub logs: u64,
    /// How much of the Library's pictures is kept at most.
    pub library_limit: u64,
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

/// The meter before anything's measured: measuring, never a size of nothing.
pub fn unmeasured_meter() -> Value {
    json!({"id":"used","title":"Measuring what Kuvo keeps…","kind":"meter","busy":"Measuring…","actions":[{"id":"refresh","title":"Refresh"}]})
}

fn measured_words(minutes: u64) -> String {
    match minutes {
        0 => "Measured just now".into(),
        1..60 => format!("Measured {minutes} min ago"),
        60..120 => "Measured 1 hour ago".into(),
        _ => format!("Measured {} hours ago", minutes / 60),
    }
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
            let mut part = json!({"id":p.id,"title":p.title,"value":p.bytes,"words":part_words(&p.id, p.bytes, read.library_limit)});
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
            groups.push(titled("agents-made", "What Agents Made", vec![
                json!({"id":"copies","title":"Copies of what agents made","line":"Each version of the files agents write or change, so you can see what changed and put one back. Never what looks like a secret, and only the changes for code git keeps.","kind":"status","value":copies,"unit":unit(copies)}),
                json!({"id":"older-budget","title":"Older versions keep up to","line":"Past it, the oldest go first. The newest version of each file, memory, skills and what’s kept always stay.","kind":"number","value":budget,"unit":unit_budget,"min":0,"can":true,"suggestions":[{"value":250000000,"title":"0.25 GB"},{"value":500000000,"title":"0.5 GB"},{"value":1000000000,"title":"1 GB"},{"value":2000000000u64,"title":"2 GB"},{"value":5000000000u64,"title":"5 GB"},{"value":10000000000u64,"title":"10 GB"}],"confirmBelow":{"value":older,"confirm":{"title":confirmation.title,"body":confirmation.body,"button":confirmation.button}}}),
                json!({"id":"older-copies","title":"Older versions","line":if older == 0 {"None kept.".into()}else{format!("{} now.",file_size(older))},"kind":"actions","value":older,"actions":[{"id":"clear","title":"Clear…","style":"destructive","can":if older > 0 {json!(true)} else {json!({"why":"None kept."})},"confirm":{"title":"Clear older versions?","body":"Their copies go; each stays listed, without one. The newest version of each file, memory, skills and what’s kept stay.","button":"Clear"}}]}),
            ]));
            if let Some(floor) = low {
                notes.push(json!({"words":format!("The disk is nearly full, so only the newest version of each file keeps a copy until {} is free again.",file_size(*floor)),"tone":"warning"}));
            }
        }
        Err(words) => groups.push(titled("agents-made", "What Agents Made", vec![json!({"id":"copies","title":words,"kind":"status","tone":"warning"})])),
    }
    // Clean up: old sessions, by age; Kuvo's logs.
    let days = read.days;
    let since = AGES.iter().find(|(each, _)| *each == days).map_or("90 days", |(_, words)| words).to_lowercase();
    let mut clean = vec![json!({"id":"older-than","title":"Sessions not used for","kind":"choice","value":days.to_string(),"can":true,
        "choices":AGES.iter().map(|(days, words)| json!({"id":days.to_string(),"title":words})).collect::<Vec<_>>()})];
    match &read.old {
        None => {}
        Some(Ok(old)) => {
            let words = sessions_words(old.len());
            let mut row = json!({"id":"old-sessions","title":if old.is_empty() { format!("No sessions older than {since}") } else { format!("{words} not used in {since}") },
                "line":"Pinned sessions, bots’ sessions and ones at work always stay.","kind":"actions","value":old,
                "actions":[{"id":"clean-up","title":"Delete…","style":"destructive","can":true,
                    "confirm":{"title":format!("Delete {words} not used in {since}?"),"body":format!("Their conversations, wake-ups and watches go from {where_}, for good. Pinned sessions, bots’ sessions, ones at work and the files in your projects stay."),"button":"Delete"}}]});
            if old.is_empty() {
                row["actions"][0]["can"] = json!({"why":format!("None older than {since}.")});
            }
            clean.push(row);
        }
        Some(Err(words)) => clean.push(json!({"id":"old-sessions","title":"Old sessions","line":words,"kind":"status","tone":"warning"})),
    }
    let logs = read.logs;
    clean.push(json!({"id":"logs","title":"Logs","line":if logs == 0 { "None now.".to_owned() } else { format!("{} now. What Kuvo and its engine write down as they run, to find what went wrong.", file_size(logs)) },"kind":"actions","value":logs,
        "actions":[{"id":"delete","title":"Delete…","style":"destructive","can":if logs > 0 {json!(true)} else {json!({"why":"None now."})},
            "confirm":{"title":format!("Delete Kuvo’s logs on {where_}?"),"body":"Logs being written start again from nothing. Your sessions, settings and files stay.","button":"Delete Logs"}}]}));
    groups.push(titled("clean-up", "Clean Up", clean));
    groups.push(titled("manage", "Manage", vec![
        json!({"id":"manage-worktrees","title":"Worktrees","line":"Sessions’ own copies of a project, and where they go.","kind":"open","section":"worktrees"}),
        json!({"id":"manage-archived","title":"Archived Sessions","line":"Bring sessions back, or delete them for good.","kind":"open","section":"archived"}),
    ]));
    let mut page = made("storage", "Storage", groups);
    if !notes.is_empty() {
        page["notes"] = json!(notes);
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_librarys_copies_are_said_with_their_limit() {
        assert_eq!(part_words("library", 1_200_000_000, 5 * 1024 * 1024 * 1024), "1.2 GB of 5.4 GB");
        assert_eq!(part_words("browser", 300_000_000, 5 * 1024 * 1024 * 1024), "300 MB");
    }

    #[test]
    fn a_measurement_says_how_long_ago_it_was() {
        assert_eq!(measured_words(0), "Measured just now");
        assert_eq!(measured_words(59), "Measured 59 min ago");
        assert_eq!(measured_words(119), "Measured 1 hour ago");
        assert_eq!(measured_words(180), "Measured 3 hours ago");
    }
}
