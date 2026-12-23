//! An agent's own description of a command, its verb in both tenses. It's said only where it's
//! plain words about one thing.

use super::Words;
use super::names::only_words;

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
    ("Fix", "Fixing", "Worked on"),
    ("Format", "Tidying", "Tidied"),
    ("Generate", "Generating", "Generated"),
    ("Get", "Getting", "Got"),
    ("Inspect", "Inspecting", "Inspected"),
    ("Install", "Installing", "Installed"),
    ("Keep", "Keeping", "Kept"),
    ("List", "Listing", "Listed"),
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

/// Those whose past says only that it ended.
const ONLY_ENDED: &[&str] = &[
    "Checked", "Compared", "Counted", "Inspected", "Listed", "Looked", "Looked at", "Looked over", "Measured", "Printed", "Ran", "Reviewed", "Scanned", "Showed", "Tested",
    "Traced", "Used", "Waited", "Watched", "Worked on",
];

/// The longest description said; a longer one is a note, not a line.
const LONGEST: usize = 80;

fn verb(word: &str) -> Option<(&'static str, &'static str)> {
    VERBS.iter().find(|(verb, doing, _)| *verb == word || *doing == word).map(|(_, doing, did)| (*doing, *did))
}

/// Whether it's told to look for something ("Search for x", "Check for x"): what for is never said.
pub(super) fn looks_for(said: &str) -> bool {
    let mut words = said.split_whitespace().map(str::to_lowercase);
    let first = words.next().unwrap_or_default();
    ["search", "find", "locat", "grep"].iter().any(|verb| first.starts_with(verb)) || !first.starts_with("wait") && words.next().is_some_and(|word| word == "for")
}

/// The words of a description: one thing done, said with a verb Kuvo knows and in plain words only.
pub(super) fn words(said: &str) -> Option<Words> {
    let line = said.lines().next()?.trim().trim_end_matches(['.', '…']);
    if line.chars().count() > LONGEST || !only_words(line) || looks_for(line) {
        return None;
    }
    let (first, rest) = line.split_once(' ')?;
    let (doing, did) = verb(first)?;
    // (Two things in one: neither holds for the whole.)
    let words: Vec<&str> = rest.split(' ').collect();
    let more = words.windows(2).any(|pair| {
        let mut letters = pair[1].trim_end_matches(',').chars();
        let as_first: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
        (matches!(pair[0], "and" | "then" | "or") || pair[0].ends_with(',')) && verb(&as_first).is_some()
    });
    if more {
        return None;
    }
    let mut words = Words::new(doing, did, rest);
    words.ended = ONLY_ENDED.contains(&did).then(|| (did.to_owned(), rest.to_owned()));
    Some(words)
}
