//! What a conversation is told of the sessions it started, line by line (`[Session finished] …`,
//! `failed`, `asks`, `stopped`), and what it shows for them.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use kuvo_engine::SessionCatalog;
use serde_json::{Map, Value};

use super::{question::Question, turns::cut};
use crate::work::Work;

/// What a stopped session's line starts with.
pub const STOPPED_OPENING: &str = "[Session stopped]";
pub(super) const FINISHED_OPENING: &str = "[Session finished]";
pub(super) const FAILED_OPENING: &str = "[Session failed]";

/// How long a run took, in words.
fn took(ms: u64) -> String {
    let minutes = (ms as f64 / 60_000.0).round() as u64;
    match minutes {
        0 => "under a minute".into(),
        1..90 => format!("{minutes} min"),
        _ => format!("{} h", (minutes as f64 / 60.0).round() as u64),
    }
}

/// A session's folder.
pub fn folder_of(session: &Value) -> &str {
    let folder = session["location"]["directory"].as_str();
    folder.or(session["directory"].as_str()).unwrap_or_default()
}

/// `Work::project_name`, each of its files read once at most.
pub(crate) struct ProjectNames {
    home: PathBuf,
    chats: PathBuf,
    list: SessionCatalog,
    projects: OnceLock<Vec<Map<String, Value>>>,
}

impl ProjectNames {
    pub(super) fn of(&self, session: &Value) -> Option<String> {
        let folder = folder_of(session);
        if folder.is_empty() {
            return None;
        }
        if Path::new(folder).starts_with(&self.chats) {
            return Some("Chats".into());
        }
        let list = &self.list;
        let id = session["id"].as_str().unwrap_or_default();
        let filed = list
            .row(id)
            .and_then(|row| row.text("project"))
            .unwrap_or(folder)
            .to_owned();
        if let Some(name) = list.project_name(&filed).filter(|name| !name.is_empty()) {
            return Some(name.to_owned());
        }
        let projects = self.projects.get_or_init(|| kuvo_services::git::read_projects(&self.home).unwrap_or_default());
        // (A project can be kept without a name, as one moved from 0.7.2: its folder names it.)
        let named = projects
            .iter()
            .find(|each| each.get("directory").and_then(Value::as_str) == Some(filed.as_str()));
        let named = named.and_then(|each| each.get("name")).and_then(Value::as_str);
        kuvo_store::projects::project_name(named, &filed).map(str::to_owned)
    }
}

impl Work {
    /// The project a session's folder is filed under, by its name: as the session list files it
    /// (its worktrees and other folders too), else as the box's projects name it.
    pub(crate) fn project_name(&self, session: &Value) -> Option<String> {
        self.project_names().of(session)
    }

    /// The projects' names as they are now, for any number of sessions.
    pub(super) fn project_names(&self) -> ProjectNames {
        ProjectNames { chats: self.home.join("chats"), home: self.home.clone(), list: self.sessions.catalog(), projects: OnceLock::new() }
    }

    /// A session as a line to its lead names it: `"Title" in project (address ses_…)`.
    pub(super) fn named_of(&self, session: &Value) -> String {
        let title = session["title"]
            .as_str()
            .filter(|title| !title.is_empty())
            .unwrap_or("New Session");
        let folder = folder_of(session);
        let place = match self.project_name(session) {
            Some(project) => project,
            None => Path::new(folder)
                .file_name()
                .map_or(folder.to_owned(), |base| {
                    base.to_string_lossy().into_owned()
                }),
        };
        let id = session["id"].as_str().unwrap_or_default();
        format!("\"{title}\" in {place} (address {id})")
    }

    /// What a conversation is told of a summary it asked of a session that failed.
    pub(super) fn not_summarized_line(&self, session: &Value, why: Option<&str>) -> String {
        let why = why
            .filter(|why| !why.is_empty())
            .map(|why| cut(why.trim_end_matches('.'), 400));
        let why = why.unwrap_or_else(|| "It couldn't".into());
        let named = self.named_of(session);
        format!(
            "[Session not summarized] {named}: {why}. Its conversation and work are as they were."
        )
    }

    /// What a lead is told of one of its sessions that the user stopped: only that, so it doesn't
    /// wait on a session that won't finish now, and what it `said` that wasn't told yet.
    pub fn stopped_line(&self, session: &Value, said: Option<&str>) -> String {
        let named = self.named_of(session);
        let rest = "Nothing more comes from it unless it's written to again: don't start it or its work again unless the user asks.";
        said_before(format!("{STOPPED_OPENING} {named} was stopped by the user. {rest}"), said)
    }

    /// A finished session's line: its report, whole (`turns::Request::report`), and what still runs.
    pub(super) fn finished_line(
        &self,
        session: &Value,
        reply: Option<String>,
        running: &[String],
    ) -> String {
        let named = self.named_of(session);
        let reply = reply.unwrap_or_else(|| "(It ended without a reply.)".into());
        let left = match running {
            [] => String::new(),
            running => format!(
                "\n(Still running: {}. You'll get its final report once that ends. See Activity to stop it.)",
                running.join(", ")
            ),
        };
        format!("{FINISHED_OPENING} {named}{}:\n{reply}{left}", self.since_line(session))
    }

    /// How long ago a session started, as a line says it: ", after 14 min".
    fn since_line(&self, session: &Value) -> String {
        let created = session["time"]["created"].as_f64().map(|at| at as u64);
        created
            .map(|at| format!(", after {}", took(super::told::now().saturating_sub(at))))
            .unwrap_or_default()
    }

    pub(super) fn paused_line(&self, session: &Value, resume: &kuvo_engine::LimitResume) -> String {
        let named = self.named_of(session);
        let when = match resume {
            kuvo_engine::LimitResume::Reset(at) => kuvo_engine::reset_time(&self.home, *at),
            kuvo_engine::LimitResume::Check | kuvo_engine::LimitResume::WentOn => None,
        };
        let when = when.map(|time| format!(" at {time}")).unwrap_or_default();
        format!("[Session paused] {named} reached its usage limit. It will continue automatically when the limit resets{when}. You'll get its report when it finishes.")
    }

    /// A failed session's line: why, and what to do; one at its account or its limit fails the same
    /// way again there, so it says which model can't answer now.
    pub(super) fn failed_line(
        &self,
        session: &Value,
        why: Option<&str>,
        held: Option<String>,
    ) -> String {
        let named = self.named_of(session);
        if let Some(held) = held {
            let next = "Starting it again there fails the same way: start it again on a model that can, from list_models, or tell the user.";
            return format!("{FAILED_OPENING} {named} stopped: {held}. {next}");
        }
        let why = why
            .filter(|why| !why.is_empty())
            .map(|why| format!(": {}", cut(why.trim_end_matches('.'), 400)));
        let next = "Read it with read_conversation, then start it again, try another way, or tell the user.";
        format!(
            "{FAILED_OPENING} {named} stopped with an error{}. {next}",
            why.unwrap_or_default()
        )
    }

    /// A permission a session asks, as its lead is told it.
    pub(super) fn permission_line(&self, session: &Value, asked: &Value) -> String {
        let what = describe_permission(asked);
        let what = what
            .strip_prefix("Wants to ")
            .map_or(what.clone(), |rest| format!("asks to {rest}"));
        let (named, id) = (
            self.named_of(session),
            asked["id"].as_str().unwrap_or_default(),
        );
        let what = what.strip_suffix('.').unwrap_or(&what);
        format!(
            "[Session asks] {named} {what} (ask {id}). Answer with answer_ask if it's yours to allow, or give it to the user with it (decision: user) and carry on."
        )
    }

    /// A question a session asks, as its lead is told it: every part, with its choices, and how
    /// to answer them.
    pub(super) fn form_line(&self, session: &Value, form: &Value) -> String {
        let (named, id) = (
            self.named_of(session),
            form["id"].as_str().unwrap_or_default(),
        );
        let question = Question::of(form);
        let how = question.how_to_answer();
        format!(
            "[Session asks] {named} asks (ask {id}): {}\n{how}, or give it to the user with it (decision: user) and carry on.",
            question.whole()
        )
    }
}

/// A permission, as a notice says it: "Wants to edit files: a.txt · b.txt".
pub fn describe_permission(asked: &Value) -> String {
    let action = asked["action"].as_str().unwrap_or_default();
    let what = match action {
        "edit" | "write" | "patch" => "edit files",
        "shell" | "bash" => "run a command",
        "read" => "read a file",
        "external_directory" => "work outside the project",
        "webfetch" => "open a web page",
        other => other,
    };
    let resources = asked["resources"].as_array().into_iter().flatten();
    let shown: Vec<String> = resources
        .filter(|each| each.as_str() != Some("*"))
        .map(|each| {
            each.as_str()
                .map_or_else(|| each.to_string(), str::to_owned)
        })
        .collect();
    if shown.is_empty() {
        return format!("Wants to {what}.");
    }
    let more = match shown.len() {
        count if count > 4 => format!(" · and {} more", count - 4),
        _ => String::new(),
    };
    let first: Vec<&str> = shown.iter().take(4).map(String::as_str).collect();
    format!("Wants to {what}: {}{more}", first.join(" · "))
}

/// A question, as a notice says it.
pub fn describe_form(form: &Value) -> String {
    Question::of(form).summary()
}

/// `line`, of a session that was stopped or failed, with what it `said` before that.
pub(super) fn said_before(line: String, said: Option<&str>) -> String {
    match said {
        Some(said) => format!("{line}\nWhat it said before that:\n{said}"),
        None => line,
    }
}

/// What goes to a conversation, from the lines gathered for it.
pub fn wake_text(lines: &[String]) -> String {
    lines.join("\n\n")
}

/// What a conversation shows for the lines told it, in place of them: each session and what it did
/// last, in the order they came ("“Sign-in” finished · “Plan” asks something"), the first two
/// and how many more (#5632).
pub fn wake_line_shown(lines: &[String]) -> String {
    let mut latest: Vec<(Option<&str>, &str)> = Vec::new();
    for line in lines {
        let session = super::address_in(line);
        match latest.iter_mut().find(|(each, _)| session.is_some() && *each == session) {
            Some(found) => found.1 = line,
            None => latest.push((session, line)),
        }
    }
    let shown: Vec<String> = latest.iter().map(|(_, line)| line_shown(line)).collect();
    match shown.as_slice() {
        [] => "News from a session".into(),
        [one] => one.clone(),
        [first, second] => format!("{first} · {second}"),
        [first, second, rest @ ..] => format!("{first} · {second} and {} more", rest.len()),
    }
}

/// One line, as it's shown: "“Sign-in” finished".
fn line_shown(line: &str) -> String {
    let Some(rest) = line.strip_prefix("[Session ") else {
        return "News from a session".into();
    };
    let kinds = [
        ("finished", "finished"),
        ("paused", "paused at a usage limit"),
        ("failed", "stopped with an error"),
        ("stopped", "stopped by you"),
        ("asks", "asks something"),
    ];
    for (kind, said) in kinds {
        let Some(title) = rest
            .strip_prefix(kind)
            .and_then(|rest| rest.strip_prefix("] \""))
        else {
            continue;
        };
        let Some(end) = title
            .find(['"', '\n'])
            .filter(|end| title[*end..].starts_with('"'))
        else {
            return "News from a session".into();
        };
        let title = if end == 0 {
            "New Session"
        } else {
            &title[..end]
        };
        return format!("“{title}” {said}");
    }
    "News from a session".into()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_a_conversation_shows_for_its_sessions_news() {
        let line = |text: &str| vec![text.to_owned()];
        assert_eq!(
            wake_line_shown(&line(
                "[Session finished] \"Build\" in app (address ses_1):\nDone"
            )),
            "“Build” finished"
        );
        assert_eq!(
            wake_line_shown(&line("[Session failed] \"\" in app")),
            "“New Session” stopped with an error"
        );
        assert_eq!(
            wake_line_shown(&line("[Session stopped] \"Plan\" in app")),
            "“Plan” stopped by you"
        );
        assert_eq!(
            wake_line_shown(&line("Something else")),
            "News from a session"
        );
        // Each session once, as its latest says, in the order they came (#5632).
        let asks = "[Session asks] \"Build\" in app (address ses_1) asks (ask frm_1): Which?";
        let done = "[Session finished] \"Build\" in app (address ses_1):\nDone";
        assert_eq!(
            wake_line_shown(&[asks.into(), done.into()]),
            "“Build” finished"
        );
        let plan = "[Session stopped] \"Plan\" in app (address ses_2) was stopped by the user.";
        assert_eq!(
            wake_line_shown(&[asks.into(), plan.into(), done.into()]),
            "“Build” finished · “Plan” stopped by you"
        );
        let more = |id: &str| format!("[Session finished] \"{id}\" in app (address {id}):\nDone");
        assert_eq!(
            wake_line_shown(&[done.into(), plan.into(), more("ses_3"), more("ses_4")]),
            "“Build” finished · “Plan” stopped by you and 2 more"
        );
    }

    #[test]
    fn a_permission_and_a_question_as_a_notice_says_them() {
        let files = json!({"action": "edit", "resources": ["a", "b", "c", "d", "e", "*"]});
        assert_eq!(
            describe_permission(&files),
            "Wants to edit files: a · b · c · d · and 1 more"
        );
        assert_eq!(
            describe_permission(&json!({"action": "bash", "resources": ["*"]})),
            "Wants to run a command."
        );
        let question = json!({"metadata": {"kind": "question"}, "fields": [{"type": "string", "title": "Which?"}]});
        assert_eq!(describe_form(&question), "Which?");
        assert_eq!(
            describe_form(&json!({"metadata": {"kind": "other"}})),
            "Needs your answer."
        );
    }
}
