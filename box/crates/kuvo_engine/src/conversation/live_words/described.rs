//! An agent's own description of a command, its verb in both tenses.

use super::Words;
use super::names::secret;

/// Each verb a description opens with, as it's done and once it was. Never more than that it ended:
/// "Fix" is "Worked on", for nobody knows yet whether it's fixed.
const VERBS: &[(&str, &str, &str)] = &[
    ("Add", "Adding", "Added"),
    ("Apply", "Applying", "Applied"),
    ("Build", "Building", "Built"),
    ("Check", "Checking", "Checked"),
    ("Clean", "Cleaning", "Cleaned"),
    ("Commit", "Committing", "Committed"),
    ("Compare", "Comparing", "Compared"),
    ("Compile", "Compiling", "Compiled"),
    ("Confirm", "Checking", "Checked"),
    ("Copy", "Copying", "Copied"),
    ("Count", "Counting", "Counted"),
    ("Create", "Creating", "Created"),
    ("Delete", "Deleting", "Deleted"),
    ("Download", "Downloading", "Downloaded"),
    ("Drop", "Dropping", "Dropped"),
    ("Ensure", "Checking", "Checked"),
    ("Extract", "Extracting", "Extracted"),
    ("Fetch", "Fetching", "Fetched"),
    ("Find", "Looking for", "Looked for"),
    ("Fix", "Fixing", "Worked on"),
    ("Format", "Tidying", "Tidied"),
    ("Generate", "Generating", "Generated"),
    ("Get", "Getting", "Got"),
    ("Inspect", "Inspecting", "Inspected"),
    ("Install", "Installing", "Installed"),
    ("Keep", "Keeping", "Kept"),
    ("List", "Listing", "Listed"),
    ("Locate", "Looking for", "Looked for"),
    ("Log", "Logging", "Logged"),
    ("Look", "Looking", "Looked"),
    ("Make", "Making", "Made"),
    ("Mark", "Marking", "Marked"),
    ("Measure", "Measuring", "Measured"),
    ("Merge", "Merging", "Merged"),
    ("Move", "Moving", "Moved"),
    ("Note", "Noting", "Noted"),
    ("Open", "Opening", "Opened"),
    ("Outline", "Outlining", "Outlined"),
    ("Peek", "Looking", "Looked"),
    ("Print", "Printing", "Printed"),
    ("Push", "Pushing", "Pushed"),
    ("Re-run", "Running", "Ran"),
    ("Read", "Reading", "Read"),
    ("Rebuild", "Building", "Built"),
    ("Record", "Recording", "Recorded"),
    ("Remove", "Removing", "Removed"),
    ("Rename", "Renaming", "Renamed"),
    ("Render", "Rendering", "Rendered"),
    ("Replace", "Replacing", "Replaced"),
    ("Rerun", "Running", "Ran"),
    ("Restart", "Restarting", "Restarted"),
    ("Restore", "Restoring", "Restored"),
    ("Revert", "Reverting", "Reverted"),
    ("Review", "Reviewing", "Reviewed"),
    ("Rewrite", "Rewriting", "Rewrote"),
    ("Run", "Running", "Ran"),
    ("Save", "Saving", "Saved"),
    ("Scan", "Scanning", "Scanned"),
    ("Search", "Searching", "Searched"),
    ("See", "Looking at", "Looked at"),
    ("Send", "Sending", "Sent"),
    ("Show", "Showing", "Showed"),
    ("Stage", "Staging", "Staged"),
    ("Start", "Starting", "Started"),
    ("Stop", "Stopping", "Stopped"),
    ("Summarize", "Summarizing", "Summarized"),
    ("Survey", "Looking over", "Looked over"),
    ("Take", "Taking", "Took"),
    ("Test", "Testing", "Tested"),
    ("Trace", "Tracing", "Traced"),
    ("Update", "Updating", "Updated"),
    ("Use", "Using", "Used"),
    ("Verify", "Checking", "Checked"),
    ("View", "Looking at", "Looked at"),
    ("Wait", "Waiting", "Waited"),
    ("Watch", "Watching", "Watched"),
    ("Write", "Writing", "Wrote"),
];

/// What makes the word before it a verb: "log it and look at both".
const TAKES: &[&str] = &["the", "it", "its", "a", "an", "all", "both", "each", "every", "what", "how", "whether", "why", "where", "at", "for", "if"];

/// The longest description said; a longer one is a note, not a line.
const LONGEST: usize = 110;

fn verb(word: &str) -> Option<(&'static str, &'static str)> {
    VERBS.iter().find(|(verb, _, _)| *verb == word).map(|(_, doing, did)| (*doing, *did))
}

/// Whether an agent's words can be shown: no address, nobody's name at a computer, no secret.
pub(super) fn safe(said: &str) -> bool {
    !said.contains("://")
        && !secret(said)
        && !said.split_whitespace().any(|word| {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            secret(word) || word.split_once('@').is_some_and(|(before, after)| !before.is_empty() && !after.is_empty())
        })
}

/// The words of a description, where it is one and not the command over again.
pub(super) fn words(said: &str, command: &str) -> Option<Words> {
    let line = said.lines().next()?.trim().trim_end_matches(['.', ':', '…']);
    let again = !command.is_empty() && (command.trim() == line || line.len() > 12 && command.trim().starts_with(line));
    let shell = line.contains(['`', '$', '|', ';', '<', '>', '\\', '{', '}']) || line.contains("&&");
    if line.is_empty() || line.chars().count() > LONGEST || again || shell || !safe(line) {
        return None;
    }
    let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
    let Some((doing, did)) = verb(first) else {
        return Some(Words::new("", "", line));
    };
    // ("Search for x" keeps its "for"; "Looking for" has its own.)
    let rest = if doing.ends_with(" for") { rest.strip_prefix("for ").unwrap_or(rest) } else { rest };
    let (now, then) = turned(rest);
    let mut words = Words::new(doing, did, now);
    words.object_did = (then != words.object).then_some(then);
    Some(words)
}

/// What follows the first verb, with the verbs after an "and" in both tenses too.
fn turned(rest: &str) -> (String, String) {
    let words: Vec<&str> = rest.split(' ').collect();
    let (mut now, mut then) = (Vec::new(), Vec::new());
    for (at, word) in words.iter().enumerate() {
        let joined = at > 0 && (matches!(words[at - 1], "and" | "then") || words[at - 1].ends_with(','));
        let takes = words.get(at + 1).is_some_and(|next| TAKES.contains(next));
        let mut capital = word.chars();
        let as_first: String = capital.next().into_iter().flat_map(char::to_uppercase).chain(capital).collect();
        let lower = word.starts_with(|c: char| c.is_ascii_lowercase());
        match verb(&as_first).filter(|_| joined && takes && lower) {
            Some((doing, did)) => {
                now.push(doing.to_lowercase());
                then.push(did.to_lowercase());
            }
            None => {
                now.push((*word).to_owned());
                then.push((*word).to_owned());
            }
        }
    }
    (now.join(" "), then.join(" "))
}
