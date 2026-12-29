//! An agent's own description of a command, as what it's doing. It's said only where it's short,
//! and plain words about one thing.

use super::Words;
use super::names::words_and_names;

/// Each verb a description opens with, and as it's being done.
const VERBS: &[(&str, &str)] = &[
    ("Add", "Adding"),
    ("Apply", "Applying"),
    ("Build", "Building"),
    ("Check", "Checking"),
    ("Clean", "Cleaning"),
    ("Commit", "Committing"),
    ("Compare", "Comparing"),
    ("Compile", "Compiling"),
    ("Confirm", "Checking"),
    ("Copy", "Copying"),
    ("Count", "Counting"),
    ("Create", "Creating"),
    ("Delete", "Deleting"),
    ("Download", "Downloading"),
    ("Drop", "Dropping"),
    ("Ensure", "Checking"),
    ("Extract", "Extracting"),
    ("Fetch", "Fetching"),
    ("Fix", "Fixing"),
    ("Format", "Tidying"),
    ("Generate", "Generating"),
    ("Get", "Getting"),
    ("Inspect", "Inspecting"),
    ("Install", "Installing"),
    ("Keep", "Keeping"),
    ("List", "Listing"),
    ("Log", "Logging"),
    ("Look", "Looking"),
    ("Make", "Making"),
    ("Mark", "Marking"),
    ("Measure", "Measuring"),
    ("Merge", "Merging"),
    ("Move", "Moving"),
    ("Note", "Noting"),
    ("Open", "Opening"),
    ("Outline", "Outlining"),
    ("Peek", "Looking"),
    ("Print", "Printing"),
    ("Push", "Pushing"),
    ("Re-run", "Running"),
    ("Read", "Reading"),
    ("Rebuild", "Building"),
    ("Record", "Recording"),
    ("Remove", "Removing"),
    ("Rename", "Renaming"),
    ("Render", "Rendering"),
    ("Replace", "Replacing"),
    ("Rerun", "Running"),
    ("Restart", "Restarting"),
    ("Restore", "Restoring"),
    ("Revert", "Reverting"),
    ("Review", "Reviewing"),
    ("Rewrite", "Rewriting"),
    ("Run", "Running"),
    ("Save", "Saving"),
    ("Scan", "Scanning"),
    ("See", "Looking at"),
    ("Send", "Sending"),
    ("Show", "Showing"),
    ("Stage", "Staging"),
    ("Start", "Starting"),
    ("Stop", "Stopping"),
    ("Summarise", "Summarising"),
    ("Summarize", "Summarising"),
    ("Survey", "Looking over"),
    ("Take", "Taking"),
    ("Test", "Testing"),
    ("Trace", "Tracing"),
    ("Update", "Updating"),
    ("Use", "Using"),
    ("Verify", "Checking"),
    ("View", "Looking at"),
    ("Wait", "Waiting"),
    ("Watch", "Watching"),
    ("Write", "Writing"),
];

/// The longest description said; a longer one is a note, not a line, and is never
/// cut.
const LONGEST: usize = super::LONGEST;

fn verb(word: &str) -> Option<&'static str> {
    VERBS.iter().find(|(verb, doing)| *verb == word || *doing == word).map(|(_, doing)| *doing)
}

/// The words of a description: one thing done, said with a verb Kuvo knows and in plain words only.
pub(super) fn words(said: &str) -> Option<Words> {
    let line = said.lines().next()?.trim().trim_end_matches(['.', '…']);
    if line.chars().count() > LONGEST || !words_and_names(line) {
        return None;
    }
    let (first, rest) = line.split_once(' ')?;
    let doing = verb(first)?;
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
    Some(Words::new(doing, rest))
}
