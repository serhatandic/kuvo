//! What's news in a conversation's events (NOTIFY_RULE), said as your notifications say it: a
//! permission or a question asked, a run that failed, and a reply that answers you.

use std::{path::Path, sync::LazyLock};

use kuvo_engine::BotEngine;
use kuvo_store::bot_turns::{self, Says};
use kuvo_store::message_origin::persons_word;
use kuvo_services::{
    git::ProjectNames,
    vault::{VaultNeed, VaultWaiting},
};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::{
    Notice,
    mask::{masked, shows_all},
    words::{SENTENCE_LONGEST, one_sentence, permission_line, reason_words, short_words},
};
use crate::work::watch::{
    started_by,
    turns::{summary_row_at_end, turn_in},
};

/// The events that can be news.
pub const NEWS: &[&str] = &[
    "permission.asked",
    "form.created",
    "session.execution.succeeded",
    "session.execution.failed",
];

fn strings(value: &Value) -> Vec<String> {
    let items = value.as_array().into_iter().flatten();
    items.filter_map(Value::as_str).map(str::to_owned).collect()
}

/// A folder outside the project as people know it ("~/notes", not "/Users/me/notes/*").
pub fn outside_shown(pattern: &str, home: Option<&str>) -> String {
    let mut path = pattern.trim();
    if path == "*" || path == "**" {
        return "Any folder".to_owned();
    }
    for glob in ["/**", "/*"] {
        if let Some(cut) = path.strip_suffix(glob) {
            path = if cut.is_empty() { "/" } else { cut };
            break;
        }
    }
    while path.len() > 1 && path.ends_with('/') {
        path = &path[..path.len() - 1];
    }
    let own = home.map(|home| {
        if home.len() > 1 {
            home.trim_end_matches('/')
        } else {
            home
        }
    });
    let rest = if path == "~" {
        Some("")
    } else if let Some(rest) = path.strip_prefix("~/") {
        Some(rest)
    } else {
        own.and_then(|own| {
            if path == own {
                Some("")
            } else {
                path.strip_prefix(own)
                    .and_then(|rest| rest.strip_prefix('/'))
            }
        })
    };
    match rest {
        None => path.to_owned(),
        Some("") => "~".to_owned(),
        Some(rest) => format!("~/{rest}"),
    }
}

// Whether Always saves only what a permission's notice shows.
fn offers_always(resources: &Value, save: &Value) -> bool {
    let shown = strings(resources);
    let saved = if save.is_array() {
        strings(save)
    } else {
        shown.clone()
    };
    !saved.is_empty()
        && !saved.iter().any(|each| each == "*")
        && saved.iter().all(|each| shown.contains(each))
}

const ALWAYS_LONGEST: usize = 24;

/// What a permission's Always saves, as its button says it: "Always Allow Edits", "Always Allow
/// git push", "Always Allow ~/notes".
pub fn always_title(action: &str, resources: &Value, save: &Value, home: Option<&str>) -> String {
    let asked = strings(resources);
    let saved = if save.is_array() {
        strings(save)
    } else {
        asked.clone()
    };
    // The line asked about, saved beside its kind: the kind says what it lets through.
    let kinds: Vec<String> = saved
        .iter()
        .filter(|each| !asked.contains(each))
        .cloned()
        .collect();
    let patterns = if kinds.is_empty() { saved } else { kinds };
    let kind = |pattern: &str| {
        pattern
            .strip_suffix(" *")
            .or(pattern.strip_suffix("/*"))
            .unwrap_or(pattern)
            .to_owned()
    };
    let short = |text: &str| {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() > ALWAYS_LONGEST {
            format!(
                "{}…",
                chars[..ALWAYS_LONGEST - 1].iter().collect::<String>()
            )
        } else {
            text.to_owned()
        }
    };
    let only = |named: String| format!("Always Allow {named}");
    match action {
        "edit" | "patch" | "write" => "Always Allow Edits".to_owned(),
        "shell" | "bash" => match patterns.as_slice() {
            [] => "Always Allow Commands".to_owned(),
            [one] if one == "*" => "Always Allow Commands".to_owned(),
            [one] => only(short(&kind(one))),
            _ => "Always Allow These Commands".to_owned(),
        },
        "external_directory" => match patterns.as_slice() {
            [one] => {
                let shown = outside_shown(one, home);
                let named = if shown.chars().count() > ALWAYS_LONGEST {
                    let base = Path::new(&shown)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    format!("…/{}", base.unwrap_or_default())
                } else {
                    shown
                };
                only(short(&named))
            }
            _ => "Always Allow These Folders".to_owned(),
        },
        _ => match patterns.as_slice() {
            [one] if one != "*" => only(short(&kind(one))),
            _ => "Always Allow".to_owned(),
        },
    }
}

fn shown_fields(form: &Value) -> Vec<&Value> {
    let fields = form["fields"].as_array().into_iter().flatten();
    fields
        .filter(|field| {
            field["hidden"] != true && field["when"].as_array().is_none_or(Vec::is_empty)
        })
        .collect()
}

// A question's one field and its choices, as answered from a notification.
fn single_question(form: &Value) -> Option<&Value> {
    if form["metadata"]["kind"] != "question" {
        return None;
    }
    match shown_fields(form).as_slice() {
        [one] if one["type"] == "string" => Some(*one),
        _ => None,
    }
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

/// What a form asks, as a notification says it.
pub fn describe_form(form: &Value) -> String {
    let (kind, fields) = (&form["metadata"]["kind"], &form["fields"][0]);
    if kind == "mcp-elicitation" {
        let said = text(&form["metadata"]["message"])
            .or(text(&fields["description"]))
            .or(text(&fields["title"]));
        return said.unwrap_or("Needs your answer.").to_owned();
    }
    if kind != "question" {
        return "Needs your answer.".to_owned();
    }
    match single_question(form) {
        Some(field) => text(&field["description"])
            .or(text(&field["title"]))
            .or(text(&form["title"]))
            .unwrap_or("Has a question for you.")
            .to_owned(),
        None => "Has a question for you.".to_owned(),
    }
}

pub use kuvo_store::bot_note::is_bot;

pub(crate) fn hidden_run(session: &Value) -> bool {
    let kuvo = &session["metadata"]["kuvo"];
    ["engineFor", kuvo_engine::old_seat::NOTE, "reviewPart", "skillDraft"]
        .iter()
        .any(|key| super::super::work::watch::truthy(&kuvo[*key]))
}

/// What began a session's latest turn: you (your message, or your answer, approval or pick passed
/// on), another agent (its letter or work for it), the session's own accord (its wake-up or
/// watch), what it left running or started (`Follow`), or `Unknown`, its start out of reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Began {
    You,
    Agent,
    Own,
    Follow,
    Unknown,
}

// COMPAT(2027-03-11): ("still working" came only from older boxes: still read, in conversations that have it.)
// Goes when supported upgrades, restores and rollbacks no longer need the old records.
static SESSION_NEWS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\[Session (?:finished|still working|failed|asks|stopped)\] ""#)
        .expect("a pattern")
});

fn began_with(message: &Value) -> Began {
    if message["type"] != "user" {
        return Began::Follow;
    }
    if persons_word(message) {
        return Began::You;
    }
    let text = message["text"].as_str().unwrap_or_default();
    let kuvo = &message["metadata"]["kuvo"];
    let wake = kuvo["wake"]["summary"]
        .as_str()
        .is_some_and(|summary| !summary.trim().is_empty());
    if wake || text.starts_with("[Wake-up]") {
        return Began::Own;
    }
    if kuvo["questionAnswer"]["by"].is_string()
        || text.starts_with("[Message from ")
        || text.starts_with("[Work from ")
    {
        return Began::Agent;
    }
    // A note the box wrote: who it's from.
    let note = &kuvo["note"];
    let from = match (note["from"].as_str(), note["line"].is_string()) {
        (Some(from), true) => Some(from),
        _ if SESSION_NEWS.is_match(text) => Some("Its sessions"),
        _ => None,
    };
    match from {
        Some("Its sessions") => Began::Follow,
        _ => Began::Own,
    }
}

/// What began the latest turn in `messages` (newest first): any word of yours in it makes it
/// yours; else what began it. `whole`: they reach back to its start.
pub fn turn_for(messages: &[Value], whole: bool) -> Began {
    let rows: Vec<Value> = messages
        .iter()
        .filter(|row| row["type"].is_string())
        .cloned()
        .collect();
    let (from, end) = turn_in(&rows);
    let turn = &rows[from.min(rows.len())..end.unwrap_or(rows.len())];
    let kinds: Vec<Began> = turn
        .iter()
        .filter(|row| row["type"] == "user" || row["type"] == "synthetic")
        .map(began_with)
        .collect();
    if kinds.contains(&Began::You) {
        return Began::You;
    }
    if end.is_none() && !whole {
        return Began::Unknown;
    }
    kinds.last().copied().unwrap_or(Began::You)
}

/// Whether the turn that just ended (`rows`, newest first) answered you, in a conversation
/// another agent started: as the box noted when it ended (`time.replied`, your dot's too), which
/// is all you're told of it but what it asks you. None for any other conversation.
fn another_agents_reply(session: &Value, rows: &[Value]) -> Option<bool> {
    if is_bot(session) || started_by(session).is_none() {
        return None;
    }
    let ended = rows.iter().find(|row| row["type"] == "idle").and_then(|row| row["time"]["created"].as_u64());
    Some(ended.is_some() && session["time"]["replied"].as_u64() == ended)
}

/// NOTIFY_RULE: whether a reply is news for you, in a conversation of yours (`another_agents_reply`
/// for one an agent started, `kuvo_store::bot_turns` for a bot's). A reply to you is; one to
/// another agent, or of the session's own accord, isn't. What it left running or started coming
/// back is, and so is a turn whose start is out of reach.
fn answers_you(began: Began) -> bool {
    matches!(began, Began::You | Began::Follow | Began::Unknown)
}

/// News of an event: its notice, and whether nobody asked for it (what a bot says or fails at of
/// its own accord), which its limits hold (`notify::past_limit`).
pub struct Heard {
    pub notice: Notice,
    pub unasked: bool,
}

impl From<Notice> for Heard {
    fn from(notice: Notice) -> Self {
        Self { notice, unasked: false }
    }
}

/// The running sessions (of `folder`) with a tool of MCP server `server` under way.
async fn waiting_on_server(engine: &BotEngine, server: &str, folder: Option<&str>) -> Vec<String> {
    let ids: Vec<String> = engine
        .agent_sessions()
        .await
        .into_iter()
        .filter(|(_, running)| *running)
        .filter_map(|(header, _)| header["id"].as_str().map(str::to_owned))
        .collect();
    let name: String = server
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut found = Vec::new();
    for id in ids {
        let Ok(candidate) = engine.session_data(&id).await else {
            continue;
        };
        if folder.is_some_and(|folder| candidate["location"]["directory"] != folder) {
            continue;
        }
        let rows = crate::work::watch::turns::newest(engine, &id, 8)
            .await
            .unwrap_or_default();
        let steps = rows.iter().filter(|row| row["type"] == "assistant");
        let mut blocks =
            steps.flat_map(|row| row["content"].as_array().cloned().unwrap_or_default());
        let runs = blocks.any(|block| {
            block["type"] == "tool"
                && block["state"]["status"] == "running"
                && (block["name"]
                    .as_str()
                    .is_some_and(|tool| tool.starts_with(&format!("{name}_")))
                    || (block["name"] == "execute"
                        && block["state"]["input"]["code"]
                            .as_str()
                            .is_some_and(|code| code.contains(server))))
        });
        if runs {
            found.push(id);
        }
    }
    found
}

/// Where news is looked up: the coding agents' conversations, and this computer's projects for
/// their names.
pub struct News<'a> {
    pub engine: &'a BotEngine,
    pub home: &'a Path,
    pub names: &'a ProjectNames,
}

/// `notice` of something asked in a group chat's turn: it names the group and opens it.
fn asked_in(mut notice: Notice, group: Option<&str>, name: Option<&str>) -> Notice {
    if let Some(group) = group {
        if let Some(name) = name {
            notice.subtitle = Some(name.to_owned());
        }
        notice.data.insert("group".into(), json!(group));
        notice.data.insert("open".into(), json!(format!("group:{group}")));
    }
    notice
}

/// The notice of what a group chat itself asks. It's answered in the chat, where it opens.
pub(crate) fn group_chat_notice(ask: &crate::group_chats::OpenAsk) -> Notice {
    let chat = &ask.group_chat;
    Notice {
        title: ask.chat.clone(),
        body: Some(masked(&ask.words)),
        category: if ask.work { "permission" } else { "question" }.into(),
        thread: Some(chat.id.to_string()),
        data: Map::from_iter([
            ("request".into(), json!(ask.id)),
            ("requestSession".into(), json!(chat.id)),
            ("always".into(), json!("0")),
            ("answerable".into(), json!("0")),
            ("open".into(), json!(format!("group_chat:{}:{}", chat.id, chat.host))),
        ]),
        ..Notice::default()
    }
}

impl News<'_> {
    // A subagent's request shows in the session that started it.
    async fn shown(&self, id: &str) -> Option<Value> {
        let mut current = self.engine.session_data(id).await.ok()?;
        for _ in 0..5 {
            let Some(parent) = current["parentID"]
                .as_str()
                .filter(|parent| !parent.is_empty())
            else {
                break;
            };
            current = self.engine.session_data(parent).await.ok()?;
        }
        Some(current)
    }

    fn project_of(&self, session: &Value) -> Option<String> {
        let folder = session["location"]["directory"]
            .as_str()
            .unwrap_or_default();
        let chats = self.home.join("chats");
        let in_chats = Path::new(folder) == chats
            || std::fs::canonicalize(folder)
                .ok()
                .zip(std::fs::canonicalize(&chats).ok())
                .is_some_and(|(a, b)| a == b);
        if in_chats && !folder.is_empty() {
            return Some("Chats".to_owned());
        }
        self.names
            .name_of(self.home, folder, &session["metadata"]["kuvo"]["filed"])
    }

    /// A notice about `shown`: its title (`untitled` for none), its project, where it opens.
    /// `answerable` false: its buttons would answer what it can't show, so it has none.
    pub fn about(
        &self,
        shown: &Value,
        category: &str,
        body: String,
        extra: Map<String, Value>,
        answerable: bool,
        untitled: &str,
    ) -> Notice {
        let bot = is_bot(shown);
        let mut data = Map::from_iter([("session".to_owned(), shown["id"].clone())]);
        data.extend(extra);
        if !answerable {
            data.insert("answerable".to_owned(), json!("0"));
        }
        Notice {
            title: text(&shown["title"]).unwrap_or(untitled).to_owned(),
            subtitle: if bot { None } else { self.project_of(shown) },
            body: Some(body),
            category: category.to_owned(),
            thread: shown["id"].as_str().map(str::to_owned),
            data,
        }
    }

    /// A session's latest messages, newest first, as far back as its latest turn begins, and
    /// whether they reach back to its start (or there's nothing older).
    async fn latest_turn(&self, id: &str) -> (Vec<Value>, bool) {
        const MOST: u32 = crate::work::watch::turns::TURN_READ;
        let Some(rows) = self.engine.agent_recent(id, MOST).await else {
            return (Vec::new(), true);
        };
        let whole = rows.len() < MOST as usize || turn_in(&rows).1.is_some();
        (rows, whole)
    }

    /// Whether the sessions that ask something in the news a bot's `rows` (newest first) last had
    /// of any are here. (What one on another computer asks has no notice here.)
    async fn asked_here(&self, rows: &[Value]) -> bool {
        let asking = |row: &Value| -> Vec<String> {
            let lines = row["text"].as_str().unwrap_or_default().lines().filter(|line| line.starts_with(bot_turns::SESSION_ASKS));
            lines.filter_map(|line| crate::work::watch::address_in(line)).map(str::to_owned).collect()
        };
        let Some(sessions) = rows.iter().map(asking).find(|sessions| !sessions.is_empty()) else { return false };
        for session in sessions {
            if !matches!(self.engine.session_here(&session).await, Ok(Some(_))) {
                return false;
            }
        }
        true
    }

    /// A notice about what a group chat's turn asks: it names the group after its bot and opens
    /// the group, where it's answered too (`data.group`, `data.open`).
    async fn in_group(&self, notice: Notice, asked: &Value) -> Notice {
        let mut notice = notice;
        let Some(session) = notice.data.get("session").and_then(Value::as_str).map(str::to_owned) else {
            return notice;
        };
        let at = asked["time"]["created"].as_u64().unwrap_or_default();
        if let Some(group) = self.engine.asked_group(&session, at).await {
            if let Some(name) = group.name {
                notice.subtitle = Some(name);
            }
            notice.data.insert("group".to_owned(), json!(group.id));
            notice.data.insert("open".to_owned(), json!(format!("group:{}", group.id)));
        }
        notice
    }

    /// A Vault ask's notice, as the other asks have theirs: an item to give is a `question`, one
    /// to use a `permission`. It says who asks for what by name, never a value (and what the agent
    /// wrote is masked as a notice's words are). It's answered on its card, where it opens.
    pub async fn vault_notice(&self, ask: &VaultWaiting) -> Option<Notice> {
        let shown = self.shown(&ask.session).await?;
        if hidden_run(&shown) {
            return None;
        }
        let line = masked(ask.title.trim());
        let why = ask.why.as_deref().map(str::trim).filter(|why| !why.is_empty());
        // ("Scout needs the deploy token: deploy the release.": its reason read on from its line,
        // a name in its first word, like "GitHub", left as written.)
        let body = match why {
            Some(why) => {
                let mut letters = why.chars();
                let reason = match (letters.next(), letters.next()) {
                    (Some(first), Some(second)) if first.is_uppercase() && second.is_lowercase() => {
                        first.to_lowercase().chain(why.chars().skip(1)).collect()
                    }
                    _ => why.to_owned(),
                };
                format!("{line}: {}", masked(&reason))
            }
            None => format!("{line}."),
        };
        let mut extra = Map::new();
        if shown["id"] != ask.session {
            extra.insert("requestSession".to_owned(), json!(ask.session));
        }
        extra.insert("request".to_owned(), json!(ask.id));
        extra.insert("always".to_owned(), json!("0"));
        let category = match ask.need {
            VaultNeed::Item => "question",
            VaultNeed::Use => "permission",
        };
        let notice = self.about(&shown, category, body, extra, false, "Kuvo Code");
        Some(asked_in(notice, ask.group.as_deref(), ask.group_name.as_deref()))
    }

    /// The notice of what a tool asks before it acts (a project, a limit reset): `title` as its
    /// card says it. It's answered on its card, where it opens.
    pub async fn work_notice(&self, ask: &Value, title: &str) -> Option<Notice> {
        let session = ask["session"].as_str()?;
        let shown = self.shown(session).await?;
        if hidden_run(&shown) {
            return None;
        }
        let mut extra = Map::new();
        if shown["id"] != session {
            extra.insert("requestSession".to_owned(), json!(session));
        }
        extra.insert("request".to_owned(), ask["id"].clone());
        extra.insert("always".to_owned(), json!("0"));
        let title = masked(title);
        let body = if title.ends_with('?') { title } else { format!("{title}.") };
        let notice = self.about(&shown, "permission", body, extra, false, "Kuvo Code");
        Some(asked_in(notice, ask["group"].as_str(), ask["groupName"].as_str()))
    }

    /// The notice for an event, or none for one that isn't news.
    pub async fn notice_for(&self, kind: &str, data: &Value, location: &Value) -> Option<Heard> {
        let request_session = |shown: &Value, asker: &str| {
            let mut extra = Map::new();
            if shown["id"] != asker {
                extra.insert("requestSession".to_owned(), json!(asker));
            }
            extra
        };
        match kind {
            "permission.asked" => {
                let asker = data["sessionID"].as_str()?;
                let shown = self.shown(asker).await?;
                if hidden_run(&shown) || self.engine.is_starters_ask(&shown, data["id"].as_str().unwrap_or_default()).await {
                    return None;
                }
                // In a few plain words, never the command or the paths (the card shows them).
                let action = data["action"].as_str().unwrap_or_default();
                let (body, whole) = permission_line(action, &strings(&data["resources"]));
                let mut extra = request_session(&shown, asker);
                extra.insert("request".to_owned(), data["id"].clone());
                if !offers_always(&data["resources"], &data["save"]) {
                    extra.insert("always".to_owned(), json!("0"));
                }
                let home = std::env::var("HOME").ok();
                let title =
                    always_title(action, &data["resources"], &data["save"], home.as_deref());
                extra.insert("alwaysTitle".to_owned(), json!(masked(&title)));
                let answerable = whole && shows_all(&body);
                Some(self.in_group(self.about(&shown, "permission", body, extra, answerable, "Kuvo Code"), data).await.into())
            }
            "form.created" => {
                let form = if data["form"].is_object() {
                    &data["form"]
                } else {
                    data
                };
                let folder = location["directory"].as_str();
                let asker = match form["sessionID"].as_str()? {
                    "global" => {
                        let server = form["metadata"]["server"].as_str()?;
                        waiting_on_server(self.engine, server, folder)
                            .await
                            .into_iter()
                            .next()?
                    }
                    asker => asker.to_owned(),
                };
                let shown = self.shown(&asker).await?;
                // A global MCP request has no starter for the watcher to wake.
                if hidden_run(&shown) || (form["sessionID"] != "global" && self.engine.is_starters_ask(&shown, form["id"].as_str().unwrap_or_default()).await) {
                    return None;
                }
                let body = short_words(&describe_form(form), SENTENCE_LONGEST);
                let choices = single_question(form).and_then(|field| field["options"].as_array());
                let choices_shown = choices.into_iter().flatten().all(|option| {
                    let label = match &option["label"] {
                        Value::String(label) => label.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    shows_all(&label)
                });
                let mut extra =
                    request_session(&shown, form["sessionID"].as_str().unwrap_or_default());
                extra.insert("request".to_owned(), form["id"].clone());
                let answerable = !body.ends_with('…') && shows_all(&body) && choices_shown;
                Some(self.in_group(self.about(&shown, "question", body, extra, answerable, "Kuvo Code"), form).await.into())
            }
            "session.execution.succeeded" | "session.execution.failed" => {
                let id = data["sessionID"].as_str()?;
                let ended = self.engine.session_data(id).await.ok()?;
                // A subagent's run is part of its parent's.
                if ended["parentID"]
                    .as_str()
                    .is_some_and(|parent| !parent.is_empty())
                    || hidden_run(&ended)
                {
                    return None;
                }
                let (rows, whole) = self.latest_turn(id).await;
                let answered = another_agents_reply(&ended, &rows);
                if answered == Some(false) {
                    return None;
                }
                // (A bot's turn that ended is one of its page's: the same decision says both.)
                let end = rows.iter().position(|row| row["type"] == "idle").filter(|_| is_bot(&ended));
                let unasked = end.is_some_and(|end| !bot_turns::asked_for(&rows, end));
                let heard = |category: &str, body: String| {
                    Some(Heard { notice: self.about(&ended, category, body, Map::new(), true, "New Session"), unasked })
                };
                // Only a summary it was asked for: that it failed, whichever way its run ended.
                let summary = summary_row_at_end(&rows).and_then(|row| row["status"].as_str());
                if summary == Some("failed") {
                    return Some(Heard { unasked: false, ..heard("failed", "Couldn't summarize the conversation.".to_owned())? });
                }
                if kind == "session.execution.failed" {
                    let error = &data["error"];
                    let reason = reason_words(
                        error["message"]
                            .as_str()
                            .or(error.as_str())
                            .unwrap_or_default(),
                    );
                    return heard("failed", if reason.is_empty() {
                        "Stopped with an error.".to_owned()
                    } else {
                        format!("Stopped with an error: {reason}")
                    });
                }
                if summary == Some("completed") {
                    return None;
                }
                if let Some(end) = end {
                    if bot_turns::says(&rows, end, whole) != Says::Message {
                        return None;
                    }
                    // (What it left open is the person's now: told as what it is, once.)
                    if bot_turns::only_of_asks(&rows, end, whole) && self.asked_here(&rows).await {
                        return None;
                    }
                    let said = one_sentence(&bot_turns::last_words(&rows, end), SENTENCE_LONGEST);
                    return heard("report", if said.is_empty() { "Finished.".to_owned() } else { said });
                }
                if !answered.unwrap_or_else(|| answers_you(turn_for(&rows, whole))) {
                    return None;
                }
                // What it said first, in a sentence.
                let replies = rows.iter().filter(|row| row["type"] == "assistant");
                let reply = replies
                    .map(|row| {
                        let parts = row["content"].as_array().into_iter().flatten();
                        let texts = parts.filter(|part| part["type"] == "text");
                        let said: Vec<&str> =
                            texts.filter_map(|part| part["text"].as_str()).collect();
                        one_sentence(&said.join("\n\n"), SENTENCE_LONGEST)
                    })
                    .find(|reply| !reply.is_empty());
                let category = if is_bot(&ended) { "report" } else { "finished" };
                heard(category, reply.unwrap_or_else(|| "Finished.".to_owned()))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Value {
        json!({ "type": "user", "text": text })
    }

    #[test]
    fn a_turn_is_yours_where_a_word_of_yours_began_it() {
        let idle = json!({ "type": "idle" });
        let reply = json!({ "type": "assistant" });
        assert_eq!(turn_for(&[reply.clone(), user("Fix it")], true), Began::You);
        assert_eq!(
            turn_for(
                &[
                    reply.clone(),
                    user("[Wake-up] look"),
                    idle.clone(),
                    user("old")
                ],
                true
            ),
            Began::Own
        );
        assert_eq!(
            turn_for(
                &[reply.clone(), user("[Message from Mira · ses_1] hi")],
                true
            ),
            Began::Agent
        );
        assert_eq!(
            turn_for(&[reply.clone(), json!({ "type": "synthetic" })], false),
            Began::Unknown
        );
        assert!(answers_you(Began::Unknown));
        assert!(!answers_you(Began::Own));
    }

    #[test]
    fn always_says_what_it_saves() {
        let home = Some("/Users/me");
        assert_eq!(
            always_title(
                "bash",
                &json!(["git push origin main"]),
                &json!(["git push *"]),
                home
            ),
            "Always Allow git push"
        );
        assert_eq!(
            always_title("edit", &json!(["a.md"]), &Value::Null, home),
            "Always Allow Edits"
        );
        assert_eq!(
            always_title(
                "external_directory",
                &json!(["/Users/me/notes/*"]),
                &Value::Null,
                home
            ),
            "Always Allow ~/notes"
        );
        assert!(!offers_always(
            &json!(["git push origin main"]),
            &json!(["git push *"])
        ));
        assert_eq!(
            describe_form(
                &json!({ "metadata": { "kind": "question" }, "fields": [{ "type": "string", "title": "Which one?" }] })
            ),
            "Which one?"
        );
    }
}
