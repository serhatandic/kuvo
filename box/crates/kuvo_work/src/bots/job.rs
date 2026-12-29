//! A bot's job, kept in its folder (`job.json`): what it does in a few words (what shows under its
//! name) and all of it. One from before bots kept it there is taken once from its memory's Job
//! section, or else from its description.

use std::{io, path::Path};

use serde_json::{Map, Value, json};
use unicode_segmentation::UnicodeSegmentation;

use super::here::{BotHere, change_description, plain_name};

const JOB_FILE: &str = "job.json";

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Job {
    pub line: String,
    pub details: String,
}

impl Job {
    fn of(value: &Value) -> Option<Self> {
        let kept = value.as_object()?;
        Some(Self {
            line: kept
                .get("line")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            details: kept
                .get("details")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }
}

fn checked(value: &Value, canonical: bool) -> io::Result<Job> {
    let fields = value.as_object().ok_or(io::ErrorKind::InvalidData)?;
    for key in ["line", "details"] {
        if fields.get(key).is_some_and(|value| !value.is_string())
            || canonical && !fields.contains_key(key)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The bot's saved job can't be read"));
        }
    }
    Job::of(value).ok_or(io::ErrorKind::InvalidData.into())
}

fn read_job(folder: &Path) -> io::Result<Option<Job>> {
    kuvo_store::files::read(&folder.join(JOB_FILE))?.map(|bytes| {
        checked(&serde_json::from_slice(&bytes)?, false)
    }).transpose()
}

/// The time now as Swift writes dates: to the second.
pub fn stamp() -> String {
    // This is a formatted calendar timestamp, not an epoch number.
    jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// A bot's job as its files have it.
pub(super) fn as_kept(id: &str, job: &Job) -> Job {
    if super::primary::is_primary(id) { super::primary::kept_job(job) } else { job.clone() }
}

/// The job and its old-client summary belong to the same description commit.
pub(super) fn set_job(description: &mut Map<String, Value>, job: &Job) {
    let job = as_kept(description.get("id").and_then(Value::as_str).unwrap_or_default(), job);
    // Filling an empty job or clearing a given one ends its introduction.
    // A later change back mustn't start it again.
    if let Some(given) = description.get("startingJob").and_then(Value::as_bool)
        && given == (job.line.is_empty() && job.details.is_empty())
    {
        description.remove("startingJob");
    }
    description.insert("job".into(), json!(job.line));
    description.insert("offlineJob".into(), json!({"line": job.line, "details": job.details}));
}

/// The old job file is only a projection of the canonical description.
pub fn project_job(folder: &Path, job: &Job) -> io::Result<()> {
    let file = folder.join(JOB_FILE);
    if read_job(folder).is_ok_and(|kept| kept.as_ref() == Some(job)) {
        return kuvo_store::files::sync_file_through(&file, folder);
    }
    let value = json!({ "line": job.line, "details": job.details, "updated": stamp() });
    kuvo_store::files::write_atomic_through(&file, &serde_json::to_vec_pretty(&value)?, folder)
}

/// On startup the caller holds the bot's claim. A completed projection and
/// matching copy need no repair. A pending job still needs its barriers,
/// even if the last attempt made the new bytes visible.
pub(super) fn repair_job(here: &BotHere) -> io::Result<()> {
    let Some(job) = here.described.get("offlineJob") else { return Ok(()) };
    if here.described.get("jobPending") != Some(&Value::Bool(true))
        && here.described.get("jobProjected") == Some(job)
        && read_job(&here.folder)? == Some(checked(job, true)?)
    {
        return Ok(());
    }
    project_saved_job(&here.folder).map(drop)
}

/// Reconcile the projection from a fresh description under its writer lock.
pub(super) fn project_saved_job(folder: &Path) -> io::Result<Job> {
    let _lock = kuvo_store::locks::OwnedLock::acquire(&folder.join(".bot.lock"), std::time::Duration::from_secs(10))?;
    let file = folder.join("bot.json");
    let bytes = kuvo_store::files::read(&file)?.ok_or(io::ErrorKind::NotFound)?;
    let mut description: Map<String, Value> = serde_json::from_slice(&bytes)?;
    if description.get("kuvo").and_then(Value::as_u64) != Some(super::here::DESCRIPTION)
        || description.get("id").and_then(Value::as_str) != folder.file_name().and_then(|name| name.to_str())
        || !description.get("name").is_some_and(Value::is_string)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let canonical = description.get("offlineJob").ok_or(io::ErrorKind::InvalidData)?.clone();
    let mut job = checked(&canonical, true)?;
    let pending = description.get("jobPending") == Some(&Value::Bool(true));
    if !pending && description.get("jobProjected") == Some(&canonical) {
        // Once both names were sealed, a differing valid job file can only
        // be a later edit (e.g. an artifact restored by the user).
        if let Some(external) = read_job(folder)? && external != job {
            let fields: Vec<&str> = [
                (job.line != external.line, "jobLine"),
                (job.details != external.details, "jobDetails"),
            ].into_iter().filter_map(|(changed, field)| changed.then_some(field)).collect();
            let modified = std::fs::metadata(folder.join(JOB_FILE))?.modified()?
                .duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?.as_millis()
                .min(i64::MAX as u128) as i64;
            let at: Map<String, Value> = fields.iter().map(|field| ((*field).into(), json!(modified))).collect();
            let mut times = super::edit::times_of(folder, &description)?;
            super::edit::note_edited(&mut times, &fields, Some(&at));
            description.insert("edited".into(), Value::Object(times));
            set_job(&mut description, &external);
            job = checked(&description["offlineJob"], true)?;
            description.insert("jobPending".into(), Value::Bool(true));
            kuvo_store::files::write_atomic_through(&file, &serde_json::to_vec_pretty(&description)?, folder)?;
        }
    }
    project_job(folder, &job)?;
    if description.get("jobPending") != Some(&Value::Bool(true))
        && description.get("jobProjected") != description.get("offlineJob")
    {
        description.insert("jobProjected".into(), description["offlineJob"].clone());
        kuvo_store::files::write_atomic_through(&file, &serde_json::to_vec_pretty(&description)?, folder)?;
    }
    Ok(job)
}

/// The instructions use one committed description, not a second projection
/// pass that could adopt another job after the caller read its pending state.
pub(super) fn committed_job(here: &BotHere) -> io::Result<Job> {
    if let Some(atomic) = here.described.get("offlineJob") {
        checked(atomic, true).map(|kept| of_kept(here, kept))
    } else {
        job_checked(here)
    }
}

fn of_kept(here: &BotHere, kept: Job) -> Job {
    if super::primary::is_primary(&here.id) { super::primary::job_of_kept(kept, here) } else { kept }
}

pub(crate) fn job_checked(here: &BotHere) -> io::Result<Job> {
    kept_checked(here).map(|kept| of_kept(here, kept))
}

/// As its files have it.
fn kept_checked(here: &BotHere) -> io::Result<Job> {
    if let Some(atomic) = here.described.get("offlineJob") {
        let canonical = checked(atomic, true)?;
        if here.described.get("jobPending") != Some(&Value::Bool(true))
            && here.described.get("jobProjected") == Some(atomic)
            && let Ok(Some(external)) = read_job(&here.folder)
        {
            return Ok(external);
        }
        return Ok(canonical);
    }
    if let Some(kept) = read_job(&here.folder)? {
        return Ok(kept);
    }
    let memory = match here.memory(u64::MAX) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    Ok(match job_in_memory(&memory) {
        Some(memory) => Job {
            details: details_beyond(&memory.line, &memory.section),
            line: memory.line,
        },
        None => Job {
            line: plain_name(here.field("job").unwrap_or_default()),
            details: String::new(),
        },
    })
}

/// Upgrade a memory-only job once, never over a concurrent canonical edit.
fn migrate_job(here: &BotHere, job: &Job) -> io::Result<()> {
    let mut committed = job.clone();
    change_description(&here.folder, |now| {
        let Some(mut now) = now else { return Err(io::ErrorKind::NotFound.into()) };
        if let Some(atomic) = now.get("offlineJob") {
            committed = checked(atomic, true)?;
            return Ok(None);
        }
        if let Some(kept) = read_job(&here.folder)? {
            committed = kept;
        }
        set_job(&mut now, &committed);
        Ok(Some(now))
    }, true)?;
    project_saved_job(&here.folder).map(drop)
}

pub(super) fn reconcile_job(here: &BotHere) -> io::Result<()> {
    if here.described.contains_key("offlineJob") {
        project_saved_job(&here.folder).map(drop)
    } else {
        let job = job_checked(here)?;
        migrate_job(here, &job)
    }
}

pub(super) fn settle_job(here: &BotHere) -> io::Result<()> {
    change_description(&here.folder, |now| {
        let Some(mut now) = now else { return Err(io::ErrorKind::NotFound.into()) };
        if now.get("offlineJob") != here.described.get("offlineJob") {
            return Err(io::Error::other("The bot's job changed meanwhile"));
        }
        if now.remove("jobPending").is_none() { return Ok(None) }
        now.insert("jobProjected".into(), now["offlineJob"].clone());
        Ok(Some(now))
    }, true)
}

/// A bot's job for display. An unreadable job is never used to replace its durable source.
pub fn job_of(here: &BotHere, save: bool) -> Job {
    match job_checked(here) {
        Ok(job) => {
            if save && !here.moving() && !here.described.contains_key("offlineJob")
                && !here.folder.join(JOB_FILE).exists()
            {
                // COMPAT(2027-03-11): Listing may discover a legacy job while the mover or
                // deletion is claiming this bot. Do not write through that fence.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                if let Some(home) = here.folder.parent().and_then(Path::parent) {
                    let claims = home.join("run/bots-deleting");
                    if let Ok(_claim) = kuvo_store::locks::OwnedLock::acquire(
                        &claims.join(format!("{}.lock", here.id)), std::time::Duration::ZERO,
                    ) && !here.moving()
                        && matches!(claims.join(format!("{}.json", here.id)).try_exists(), Ok(false))
                        && let Err(error) = migrate_job(here, &job)
                    {
                        eprintln!("Kuvo could not keep the bot's old job: {error}");
                    }
                }
            }
            job
        }
        Err(error) => {
            eprintln!("Kuvo could not read the bot's job: {error}");
            Job::default()
        }
    }
}

fn is_space(ch: char) -> bool {
    ch == '\t' || is_zs(ch)
}

fn is_zs(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// Spaces and tabs trimmed off both ends.
fn spaces(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Separators and line ends trimmed off both ends.
pub fn trimmed(text: &str) -> &str {
    text.trim_matches(|ch: char| {
        is_zs(ch)
            || matches!(
                ch,
                '\u{2028}' | '\u{2029}' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}'
            )
    })
}

fn heading_level(line: &str) -> Option<usize> {
    let text = spaces(line);
    let marks = text.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&marks) {
        return None;
    }
    let after = &text[marks..];
    (after.is_empty() || after.starts_with(' ')).then_some(marks)
}

fn is_job_heading(line: &str) -> bool {
    let text = spaces(line);
    if !text.starts_with('#') {
        return false;
    }
    let title = spaces(text.trim_start_matches('#')).to_lowercase();
    if matches!(title.as_str(), "job" | "my job" | "the job") || title.starts_with("job:") {
        return true;
    }
    let Some(rest) = title.strip_prefix("job ") else {
        return false;
    };
    spaces(rest)
        .chars()
        .next()
        .is_some_and(|first| "-–—:(".contains(first))
}

fn job_in_heading(line: &str) -> Option<(String, bool)> {
    let title = spaces(spaces(line).trim_start_matches('#'));
    if !title.to_lowercase().starts_with("job") {
        return None;
    }
    let mut rest = spaces(title.get(3..)?);
    let mark = rest.chars().next()?;
    if !":-–—(".contains(mark) {
        return None;
    }
    rest = spaces(&rest[mark.len_utf8()..]);
    if mark == '(' && rest.ends_with(')') {
        rest = spaces(&rest[..rest.len() - 1]);
    }
    (!rest.is_empty()).then(|| (rest.to_owned(), mark == ':'))
}

/// A job as a memory kept it: its line, and its section, all of it.
pub struct MemoryJob {
    pub line: String,
    pub section: String,
}

pub fn job_in_memory(text: &str) -> Option<MemoryJob> {
    let all: Vec<&str> = text.split('\n').collect();
    let start = all.iter().position(|line| is_job_heading(line))?;
    let level = heading_level(all[start]).unwrap_or(1);
    let mut end = all.len();
    let mut in_code = false;
    for (index, line) in all.iter().enumerate().skip(start + 1) {
        let spaced = spaces(line);
        if spaced.starts_with("```") || spaced.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if !in_code && heading_level(line).is_some_and(|other| other <= level) {
            end = index;
            break;
        }
    }
    let mut section = trimmed(&all[start + 1..end].join("\n")).to_owned();
    if let Some((inline, colon)) = job_in_heading(all[start])
        && (colon || section.is_empty())
    {
        section = [inline, section]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    }
    let first = section
        .split('\n')
        .map(spaces)
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    Some(MemoryJob {
        line: job_line(first),
        section,
    })
}

/// A job's line as it shows under a bot's name: no list mark, bold or "Job:", its first sentence
/// when it goes on, without the sentence's end.
pub fn job_line(text: &str) -> String {
    let mut line = spaces(text).to_owned();
    for mark in ["- ", "* ", "> "] {
        if let Some(rest) = line.strip_prefix(mark) {
            line = rest.to_owned();
        }
    }
    line = line.replace("**", "").replace("__", "");
    if line.to_lowercase().starts_with("job:") {
        line = line[4..].to_owned();
    }
    let mut line = spaces(&line).to_owned();
    if line.graphemes(true).count() > 48
        && let Some(end) = line.find(". ")
    {
        line.truncate(end);
    }
    if line.ends_with('.') && !line.ends_with("..") {
        line.pop();
    }
    line
}

/// A bot's job as the first message to it, for your composer: what it does in a few words, then
/// how, then to start; empty for no job at all.
pub fn first_message_of(line: &str, details: &str) -> String {
    let job = trimmed(line);
    let rest = details_beyond(job, details);
    if job.is_empty() && rest.is_empty() {
        return String::new();
    }
    let start = "Start now: ask me for anything you need first, do the first round, and if it repeats or keeps an eye on something, set that up.";
    [
        if job.is_empty() {
            String::new()
        } else {
            format!("Your job, in a few words: {job}.")
        },
        rest,
        start.to_owned(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n")
}

/// A job's details without its line, for details that begin with it: said once.
pub fn details_beyond(job: &str, details: &str) -> String {
    let mut lines: Vec<String> = trimmed(details).split('\n').map(str::to_owned).collect();
    if job.is_empty() || job_line(&lines[0]) != job {
        return lines.join("\n");
    }
    let first = lines[0].clone();
    match first.find(". ") {
        Some(end) if !spaces(&first[end + 2..]).is_empty() && job_line(&first[..end]) == job => {
            lines[0] = spaces(&first[end + 2..]).to_owned();
        }
        _ => {
            lines.remove(0);
        }
    }
    trimmed(&lines.join("\n")).to_owned()
}

/// A job as a bot or Edit Bot gives it (`{line, details}`), or why it can't be.
pub fn given_job(given: &Value) -> Result<Job, &'static str> {
    let shape = "A job is {line, details}: what it does in a few words, and the details.";
    let given = given.as_object().ok_or(shape)?;
    let line = given.get("line").and_then(Value::as_str).ok_or(shape)?;
    let details = match given.get("details") {
        None => "",
        Some(Value::String(details)) => details,
        Some(_) => return Err(shape),
    };
    let job = Job {
        line: job_line(&plain_name(line)),
        details: trimmed(details).to_owned(),
    };
    if job.line.is_empty() && (!line.is_empty() || !job.details.is_empty()) {
        return Err("Provide a non-empty job line, or explicitly clear the job.");
    }
    if job.line.chars().count() > 200 {
        return Err("Say what it does in a few words: that line is too long.");
    }
    if job.details.chars().count() > 8_000 {
        return Err("That job is too long to keep: shorten its details.");
    }
    Ok(job)
}

/// The job fields Edit Bot gives (`jobLine`, `jobDetails`), each only where given.
pub fn given_job_fields(
    fields: &Map<String, Value>,
) -> Result<(Option<String>, Option<String>), &'static str> {
    let line = match fields.get("jobLine") {
        None => None,
        Some(Value::String(line)) => {
            let line = job_line(&plain_name(line));
            if line.chars().count() > 200 {
                return Err(kuvo_protocol::bot_words::SHORTEN_JOB);
            }
            Some(line)
        }
        Some(_) => return Err("Job must be text."),
    };
    let details = match fields.get("jobDetails") {
        None => None,
        Some(Value::String(details)) => {
            let details = trimmed(details).to_owned();
            if details.chars().count() > 8_000 {
                return Err(kuvo_protocol::bot_words::SHORTEN_INSTRUCTIONS);
            }
            Some(details)
        }
        Some(_) => return Err("Instructions must be text."),
    };
    Ok((line, details))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_assignment_and_clearing_a_starting_job_both_end_the_notes() {
        let job = Job { line: "Releases".into(), details: "Watch the board.".into() };
        for given in [true, false] {
            let mut bot = Map::from_iter([("startingJob".to_owned(), json!(given))]);
            let empty = Job::default();
            set_job(&mut bot, if given { &job } else { &empty });
            assert_eq!(bot["startingJob"], given);
            set_job(&mut bot, if given { &empty } else { &job });
            assert!(!bot.contains_key("startingJob"));
            set_job(&mut bot, &job);
            assert!(!bot.contains_key("startingJob"));
        }
    }

    #[test]
    fn a_job_from_a_memory_from_before() {
        let memory =
            "# Ada\n\n## Job\n- **Keeps the build green.** Every morning.\n\nMore.\n\n## Notes\nx";
        let job = job_in_memory(memory).unwrap();
        assert_eq!(job.line, "Keeps the build green. Every morning");
        let inline = job_in_memory("## Job: Watches the news\nDaily").unwrap();
        assert_eq!(inline.line, "Watches the news");
        assert_eq!(inline.section, "Watches the news\nDaily");
        assert!(job_in_memory("# Jobs\nnone").is_none());
    }

    #[test]
    fn lines_and_first_messages() {
        assert_eq!(
            job_line("Job: Keeps the build green."),
            "Keeps the build green"
        );
        assert_eq!(
            job_line("Reads the news every morning and tells me what matters. Then more."),
            "Reads the news every morning and tells me what matters"
        );
        assert_eq!(first_message_of("", ""), "");
        assert_eq!(
            first_message_of("Reads news", "Reads news.\nEvery day."),
            "Your job, in a few words: Reads news.\n\nEvery day.\n\nStart now: ask me for anything you need first, do the first round, and if it repeats or keeps an eye on something, set that up."
        );
    }
}
