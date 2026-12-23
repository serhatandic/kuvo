//! Live questions and permissions from a conversation and its local descendants.

mod elicitation;
mod shape;
use elicitation::Elicitation;

use kuvo_os::timer_fires::{self, Timer};
use std::{borrow::Cow, io, time::Duration};

use http::{Method, StatusCode};
use kuvo_protocol::routes::{
    get_kuvo_sessions_id_asks as read, get_kuvo_sessions_id_asks_events as events,
    post_kuvo_sessions_id_asks_ask as reply,
};
use http_body_util::BodyExt;
use kuvo_server::{Access, DispatchRequest, Dispatcher, JsonLine, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    Engine, ExternalAskKind, ExternalCard, ExternalDecision, ExternalReply, LocalSessions, api,
    sessions::{Session, id, typed},
};

#[derive(Deserialize)]
struct Permission {
    id: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    resources: Vec<String>,
    save: Option<Vec<String>>,
    message: Option<String>,
    #[serde(default)]
    metadata: Value,
    #[serde(default)]
    source: Value,
    #[serde(default)]
    time: Value,
}

#[derive(Deserialize)]
struct Form {
    id: String,
    title: Option<String>,
    #[serde(default)]
    metadata: Value,
    #[serde(default)]
    time: Value,
    #[serde(default)]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    key: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    title: Option<String>,
    description: Option<String>,
    format: Option<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    when: Vec<Value>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    custom: bool,
    #[serde(default)]
    options: Vec<OptionText>,
    #[serde(default)]
    default: Value,
}

#[derive(Deserialize)]
struct OptionText {
    label: Option<String>,
    value: Option<String>,
    description: Option<String>,
}

#[derive(Serialize)]
struct OptionShown {
    value: String,
    label: String,
    description: Option<String>,
}

#[derive(Serialize)]
struct Question {
    key: String,
    title: Option<String>,
    question: String,
    options: Vec<OptionShown>,
    multiple: bool,
    custom: bool,
    required: bool,
}

enum Answer {
    Permission,
    WebSearchConsent,
    Questions(Vec<Field>, Vec<Question>),
    Elicitation(Elicitation),
    Dismiss,
    External(ExternalAskKind),
}

struct Ask {
    id: String,
    session: String,
    at: u64,
    card: Value,
    answer: Answer,
    /// The tool call an integration's form came from, where its agent said.
    call: Option<String>,
    shared_folder: Option<String>,
}

/// Where a conversation runs, its asks read and answered there: the coding agents' routes
/// (`kuvo/agents/…`), through this box's own dispatcher as asked.
struct Target<'a>(&'a Dispatcher, &'a DispatchRequest);

impl Target<'_> {
    async fn raw(
        &self,
        engine: &Engine,
        method: Method,
        path: &str,
        body: Option<&Value>,
        headers: http::HeaderMap,
        wait: Duration,
    ) -> Result<Value, api::Error> {
        let Self(dispatcher, asked) = self;
        let _ = (engine, wait);
        let request = DispatchRequest {
            method,
            path: format!("kuvo/agents/{path}"),
            headers,
            body: body.map(|body| body.to_string().into()).unwrap_or_default(),
            caller: asked.caller.clone(),
        };
        let reply = dispatcher.dispatch(request, Default::default()).await;
        let bytes = reply.body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
        let value = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
        if !reply.status.is_success() {
            let message = value["message"].as_str().map_or_else(
                || format!("It answered {}.", reply.status.as_u16()),
                str::to_owned,
            );
            return Err(api::Error::Status(reply.status, message));
        }
        Ok(value)
    }

    async fn call<T: DeserializeOwned>(&self, engine: &Engine, path: &str) -> Result<T, api::Error> {
        let mut value = self.raw(engine, Method::GET, path, None, Default::default(), api::WAIT).await?;
        if let Some(data) = value.get_mut("data").filter(|data| !data.is_null()) {
            value = data.take();
        }
        serde_json::from_value(value).map_err(api::Error::Invalid)
    }
}

impl Form {
    // OpenCode asks for provider consent separately from the tool permission.
    // It saves the selected provider. Cancellation declines just this search.
    fn web_search_field(&self, key: &str) -> Option<&Field> {
        let [field] = self.fields.as_slice() else { return None };
        (self.metadata["kind"] == "websearch.provider"
            && field.key.as_deref() == Some(key)
            && field.kind == "string"
            && !field.hidden && field.when.is_empty() && !field.custom
            && field.format.is_none() && !field.options.is_empty()).then_some(field)
    }

    fn web_search_consent(&self, title: &str) -> Option<Value> {
        let field = self.web_search_field("choice")?;
        let label = |value: &str| field.options.iter()
            .find(|option| option.value.as_deref() == Some(value))?.label.as_deref();
        let choices = [
            choice("once", label("choose")?, None, None, None, None),
            choice("always", label("allow")?, None, None, None, None),
            choice("reject", "Don’t Allow", None, None, None, None),
        ];
        Some(json!({"kind":"permission","title":field.description.as_deref().unwrap_or(title),
            "message":"OpenCode remembers your choice of search provider.",
            "command":null,"files":[],"resources":[],"choices":choices}))
    }

    fn questions(&self) -> Option<Vec<Question>> {
        if (self.metadata["kind"] != "question" && self.web_search_field("provider").is_none())
            || self.fields.iter().any(|field| {
                field.kind != "multiselect"
                    && (field.kind != "string" || field.format.as_deref() == Some("password"))
            })
        {
            return None;
        }
        let shown = self
            .fields
            .iter()
            .filter(|field| !field.hidden)
            .map(|field| {
                let key = field.key.clone().filter(|_| field.when.is_empty())?;
                let options = field
                    .options
                    .iter()
                    .map(|option| OptionShown {
                        value: option
                            .value
                            .clone()
                            .or_else(|| option.label.clone())
                            .unwrap_or_default(),
                        label: option
                            .label
                            .clone()
                            .or_else(|| option.value.clone())
                            .unwrap_or_default(),
                        description: option.description.clone(),
                    })
                    .collect();
                Some(Question {
                    key,
                    title: field.title.clone(),
                    question: field
                        .description
                        .clone()
                        .or_else(|| field.title.clone())
                        .or_else(|| self.title.clone())
                        .unwrap_or_default(),
                    options,
                    multiple: field.kind == "multiselect",
                    custom: field.custom || (field.kind == "string" && field.options.is_empty()),
                    required: field.required,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        (!shown.is_empty()).then_some(shown)
    }

    fn describe(&self) -> &str {
        match self.metadata["kind"].as_str() {
            Some("mcp-elicitation") => self.metadata["message"]
                .as_str()
                .or(self
                    .fields
                    .first()
                    .and_then(|field| field.description.as_deref().or(field.title.as_deref())))
                .unwrap_or("Needs your answer."),
            Some("question") => {
                let mut shown = self
                    .fields
                    .iter()
                    .filter(|field| !field.hidden && field.when.is_empty());
                match (shown.next(), shown.next()) {
                    (Some(field), None) if field.kind == "string" => field
                        .description
                        .as_deref()
                        .or(field.title.as_deref())
                        .or(self.title.as_deref())
                        .unwrap_or("Has a question for you."),
                    _ => "Has a question for you.",
                }
            }
            _ => "Needs your answer.",
        }
    }

    fn card(self, session: &str) -> Ask {
        let title = self
            .title
            .as_deref()
            .filter(|title| !title.is_empty())
            .unwrap_or("Question");
        let (card, answer) = if let Some(card) = self.web_search_consent(title) {
            (card, Answer::WebSearchConsent)
        } else if let Some(questions) = self.questions() {
            (
                json!({"kind":"question","title":title,"questions":questions,"posted":self.metadata["posted"] == true}),
                Answer::Questions(self.fields, questions),
            )
        } else if let Some((card, request)) = elicitation::card(&self, title) {
            (card, Answer::Elicitation(request))
        } else {
            (
                json!({"kind":"other","title":title,"message":self.describe(),"dismiss":true}),
                Answer::Dismiss,
            )
        };
        let call = self.metadata["tool"]["id"].as_str().map(str::to_owned);
        Ask { call, ..Ask::new(self.id, session, self.time, card, answer) }
    }
}

impl Ask {
    fn new(id: String, session: &str, time: Value, mut card: Value, answer: Answer) -> Self {
        card["id"] = json!(id);
        card["session"] = json!(session);
        Self {
            id,
            session: session.to_owned(),
            at: time["created"].as_u64().unwrap_or_default(),
            card,
            answer,
            call: None,
            shared_folder: None,
        }
    }

    fn response(&self, given: &Value) -> Result<(Method, String, Option<Value>), Refusal> {
        let at = if self.shared_folder.is_some() {
            "api/session/global".to_owned()
        } else {
            format!("api/session/{}", api::segment(&self.session))
        };
        let ask = api::segment(&self.id);
        let form = format!("{at}/form/{ask}");
        let answer = match &self.answer {
            Answer::Permission => {
                let decision = match given["answer"].as_str() {
                    Some(answer @ ("once" | "always" | "reject")) => json!({"decision":answer}),
                    Some("instead") => {
                        let words = given["message"]
                            .as_str()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .ok_or_else(|| invalid("Say what it should do instead."))?;
                        json!({"decision":"reject","message":words})
                    }
                    _ => return Err(invalid("Answer once, always, reject or instead.")),
                };
                return Ok((
                    Method::POST,
                    format!("{at}/permission/{ask}/reply"),
                    Some(decision),
                ));
            }
            Answer::Elicitation(request) => match (given["answer"].as_str(), given["dismiss"] == true) {
                (Some("accept"), false) => request.accept(given).map_err(invalid)?,
                (Some("decline"), false) => return Ok((Method::DELETE, form, None)),
                (Some("cancel"), _) | (None, true) => {
                    return Ok((Method::DELETE, format!("{form}?message=cancel"), None));
                }
                _ => return Err(invalid("Accept, decline or cancel this request.")),
            },
            _ if given["dismiss"] == true => return Ok((Method::DELETE, form, None)),
            // There is no one-off provider grant. The non-persistent choice
            // opens the provider picker. Never map a rejection to global disable.
            Answer::WebSearchConsent => match given["answer"].as_str() {
                Some("once") => Map::from_iter([("choice".into(), json!("choose"))]),
                Some("always") => Map::from_iter([("choice".into(), json!("allow"))]),
                Some("reject") => return Ok((Method::DELETE, form, None)),
                _ => return Err(invalid("Pick a web search option.")),
            },
            Answer::Questions(fields, questions) => {
                question_answer(fields, questions, &given["answers"])?
            }
            Answer::Dismiss => {
                return Err(invalid(
                    "This one is answered where it was asked: only dismissing it goes from here.",
                ));
            }
            Answer::External(_) => return Err(gone()),
        };
        Ok((
            Method::POST,
            format!("{form}/reply"),
            Some(json!({"answer":answer})),
        ))
    }
}

fn question_answer(
    fields: &[Field],
    questions: &[Question],
    given: &Value,
) -> Result<Map<String, Value>, Refusal> {
    let given = given
        .as_object()
        .ok_or_else(|| invalid("Send the answers, by each question's key."))?;
    let mut answer = fields
        .iter()
        .filter_map(|field| {
            let key = field.key.as_ref()?;
            (!field.default.is_null()).then(|| (key.clone(), field.default.clone()))
        })
        .collect::<Map<_, _>>();
    for (key, value) in given {
        let question = questions
            .iter()
            .find(|question| question.key == *key)
            .ok_or_else(|| invalid(format!("It doesn't ask \"{key}\".")))?;
        let title = question.title.as_deref().unwrap_or(key);
        let picked = match (question.multiple, value) {
            (true, Value::String(_)) => json!([value]),
            _ => value.clone(),
        };
        let words = if question.multiple {
            picked.as_array().map(Vec::as_slice)
        } else {
            Some(std::slice::from_ref(&picked))
        };
        let words = words
            .filter(|words| words.iter().all(Value::is_string))
            .ok_or_else(|| {
                let want = if question.multiple {
                    "a list of words"
                } else {
                    "words"
                };
                invalid(format!("Answer \"{title}\" with {want}."))
            })?;
        if !question.custom
            && !question.options.is_empty()
            && !words
                .iter()
                .all(|word| question.options.iter().any(|option| *word == option.value))
        {
            return Err(invalid(format!("Pick one of the choices for \"{title}\".")));
        }
        answer.insert(key.clone(), picked);
    }
    for question in questions.iter().filter(|question| question.required) {
        let answered = answer.get(&question.key).is_some_and(|value| match value {
            Value::Array(values) => !values.is_empty(),
            Value::String(words) => !words.trim().is_empty(),
            _ => true,
        });
        if !answered {
            let title = question.title.as_deref().unwrap_or(&question.question);
            return Err(invalid(format!("Answer \"{title}\": it needs an answer.")));
        }
    }
    Ok(answer)
}

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message)
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "The engine isn't answering.",
    )
}

fn gone() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "It isn't waiting any more.")
}

fn relative<'a>(folder: &str, file: &'a str) -> Cow<'a, str> {
    if !folder.is_empty() {
        #[cfg(windows)]
        if let Ok(rest) = std::path::Path::new(file).strip_prefix(folder)
            && !rest.as_os_str().is_empty()
        {
            return Cow::Owned(rest.to_string_lossy().replace('\\', "/"));
        }
        if let Some(rest) = file
            .strip_prefix(folder.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
        {
            return Cow::Borrowed(rest);
        }
    }
    Cow::Borrowed(file)
}

fn outside(pattern: &str, home: &str) -> String {
    let path = pattern.trim();
    if matches!(path, "*" | "**") {
        return "Any folder".into();
    }
    let path = path
        .strip_suffix("/**")
        .or_else(|| path.strip_suffix("/*"))
        .unwrap_or(path);
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    if trimmed == home {
        return "~".into();
    }
    if trimmed == "~" || trimmed.starts_with("~/") {
        return trimmed.into();
    }
    let short = relative(home, trimmed);
    if short == trimmed {
        short.into()
    } else {
        format!("~/{short}")
    }
}

fn spoken_folder(shown: &str) -> String {
    match shown {
        "/" => "The whole disk".into(),
        "~" => "Home".into(),
        "Any folder" => shown.into(),
        _ => shown
            .split('/')
            .filter(|part| !part.is_empty())
            .map(|part| if part == "~" { "Home" } else { part })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn short(word: &str) -> String {
    let mut letters = word.graphemes(true);
    let head = letters.by_ref().take(23).collect::<String>();
    if letters.nth(1).is_some() {
        format!("{head}…")
    } else {
        word.to_owned()
    }
}

fn choice(
    answer: &str,
    title: &str,
    named: Option<String>,
    placeholder: Option<&str>,
    help: Option<String>,
    spoken: Option<String>,
) -> Value {
    json!({"answer":answer,"title":title,"named":named,"placeholder":placeholder,"help":help,"spoken":spoken})
}

impl Permission {
    fn always(&self, home: &str, for_conversation: bool) -> Value {
        let saved = self.save.as_ref().unwrap_or(&self.resources);
        let kinds = saved
            .iter()
            .filter(|name| !self.resources.contains(name))
            .collect::<Vec<_>>();
        let patterns = if kinds.is_empty() {
            saved.iter().collect()
        } else {
            kinds
        };
        let bare = patterns
            .iter()
            .map(|word| {
                word.strip_suffix(" *")
                    .or_else(|| word.strip_suffix("/*"))
                    .unwrap_or(word)
            })
            .collect::<Vec<_>>();
        let whole = patterns.len() == 1 && patterns[0] == "*";
        let here = if for_conversation {
            "in this conversation"
        } else {
            "in this project"
        };
        let (title, named, help, spoken) = match self.action.as_str() {
            "edit" | "patch" | "write" => (
                "Always Allow Edits",
                None,
                format!("Don’t ask again before changing files {here}"),
                format!("Always allow edits {here}"),
            ),
            "shell" | "bash" if bare.is_empty() || whole => (
                "Always Allow Commands",
                None,
                format!("Don’t ask again before running commands {here}"),
                format!("Always allow commands {here}"),
            ),
            "shell" | "bash" if bare.len() == 1 => {
                let kind = bare[0];
                let words = if patterns[0].ends_with(" *") {
                    format!("{kind} commands")
                } else {
                    kind.to_owned()
                };
                (
                    "Always Allow",
                    Some(short(kind)),
                    format!("Don’t ask again before running {words} {here}"),
                    format!("Always allow {words}"),
                )
            }
            "shell" | "bash" => {
                let words = bare.join(", ");
                (
                    "Always Allow These Commands",
                    None,
                    format!("Don’t ask again {here} before running: {words}"),
                    format!("Always allow these commands: {words}"),
                )
            }
            "external_directory" => {
                let folders = patterns
                    .iter()
                    .map(|pattern| outside(pattern, home))
                    .collect::<Vec<_>>();
                let spoken = folders
                    .iter()
                    .map(|folder| spoken_folder(folder))
                    .collect::<Vec<_>>()
                    .join("; ");
                let named = (folders.len() == 1).then(|| {
                    let name = &folders[0];
                    if name.graphemes(true).count() > 24 {
                        short(&format!("…/{}", name.rsplit('/').next().unwrap_or(name)))
                    } else {
                        name.clone()
                    }
                });
                let title = if named.is_some() {
                    "Always Allow"
                } else {
                    "Always Allow These Folders"
                };
                (
                    title,
                    named,
                    format!("Don’t ask again before working in {}", folders.join(", ")),
                    format!("Always allow working in {spoken}"),
                )
            }
            _ if bare.len() == 1 && !whole => {
                let kind = bare[0];
                (
                    "Always Allow",
                    Some(short(kind)),
                    format!("Don’t ask again for {kind} {here}"),
                    format!("Always allow {kind}"),
                )
            }
            _ => (
                "Always Allow",
                None,
                format!("Don’t ask again for this kind of request {here}"),
                format!("Always allow this kind of request {here}"),
            ),
        };
        choice("always", title, named, None, Some(help), Some(spoken))
    }

    fn card(
        self,
        session: &str,
        folder: &str,
        home: &str,
        command: Option<String>,
        for_conversation: bool,
    ) -> Ask {
        let mut subject = self.resources.first().map_or_else(
            || "this".into(),
            |first| relative(folder, first).into_owned(),
        );
        if self.resources.len() > 1 {
            subject.push_str(&format!(" and {} more", self.resources.len() - 1));
        }
        let title = match self.action.as_str() {
            "edit" | "patch" => format!("Edit {subject}?"),
            "write" => format!("Write {subject}?"),
            "read" => format!("Read {subject}?"),
            "shell" | "bash" if self.resources.len() > 1 && command.is_none() => {
                "Run these commands?".into()
            }
            "shell" | "bash" => "Run this command?".into(),
            "external_directory" => "Work outside the project?".into(),
            "subagent" => format!("Start the {subject} agent?"),
            "webfetch" => format!("Fetch {subject}?"),
            action => format!("Allow {}?", action.replace('_', " ")),
        };
        let about = match self.action.as_str() {
            "edit" | "patch" | "write" => "files",
            "shell" | "bash" => "command",
            "external_directory" => "folder",
            "webfetch" | "websearch" => "page",
            _ => "other",
        };
        let files = self.metadata["files"].as_array().into_iter().flatten().filter_map(|row| {
            let file = row["file"].as_str()?;
            let status = row["status"].as_str().filter(|status| matches!(*status, "added" | "deleted" | "modified"));
            Some(json!({"file":file,"patch":row["patch"].as_str().unwrap_or_default(),
                "additions":row["additions"].as_i64().unwrap_or_default(), "deletions":row["deletions"].as_i64().unwrap_or_default(),"status":status}))
        }).collect::<Vec<_>>();
        let resources = self
            .resources
            .iter()
            .map(|each| {
                if self.action == "external_directory" {
                    outside(each, home)
                } else {
                    relative(folder, each).into()
                }
            })
            .collect::<Vec<_>>();
        let choices = [
            choice("once", "Allow Once", None, None, None, None),
            self.always(home, for_conversation),
            choice("reject", "Don’t Allow", None, None, None, None),
            choice(
                "instead",
                "Something Else…",
                None,
                Some("Tell it what to do instead…"),
                None,
                None,
            ),
        ];
        Ask::new(
            self.id,
            session,
            self.time,
            json!({"kind":"permission","title":title,"message":self.message,
            "command":command,"files":files,"resources":resources,"choices":choices,
            // (Why, only as the agent said it. `message` can be words its program makes.)
            "shown":{"title":title,"about":about,"why":self.metadata["why"]}}),
            Answer::Permission,
        )
    }

    async fn command(&self, engine: &Engine, target: &Target<'_>, at: &str) -> Option<String> {
        if !matches!(self.action.as_str(), "bash" | "shell") {
            return None;
        }
        let id = self.source["id"].as_str()?;
        let message = self.source["messageID"].as_str();
        let messages = target
            .call::<Vec<Value>>(engine, &format!("{at}/message?limit=30&order=desc"))
            .await
            .ok()?;
        let part = messages
            .iter()
            .filter(|row| message.is_none_or(|id| row["id"] == id))
            .filter_map(|row| row["content"].as_array())
            .flatten()
            .find(|part| part["type"] == "tool" && part["id"] == id)?;
        part["state"]["input"]["command"]
            .as_str()
            .map(str::to_owned)
    }
}

/// How long what a session asks is only its starter's to answer, before it also shows there.
fn starter_first() -> u64 {
    cfg!(debug_assertions)
        .then(|| std::env::var("KUVO_TEST_STARTER_FIRST_MS").ok()?.parse().ok())
        .flatten()
        .unwrap_or(60_000)
}

/// A session this one started, which asks something its starter hasn't answered.
struct Started {
    session: String,
    top: Session,
    who: shape::Asker,
}

/// What waits anywhere on this computer but in `session`: where, and since when.
fn waiting_elsewhere(engine: &Engine, session: &str) -> Vec<(String, u64)> {
    let mut all = Vec::new();
    if let Some(asks) = engine.agent_source().and_then(|source| source.waiting()) {
        all.extend(asks.borrow().iter().map(|ask| (ask.session.clone(), ask.at)));
    }
    if let Some(asks) = engine.external_asks.as_ref().map(|source| source.waiting()) {
        all.extend(asks.borrow().iter().filter(|ask| !ask.posted || ask.kind == ExternalAskKind::Vault).map(|ask| (ask.session.clone(), ask.at)));
    }
    all.retain(|(asker, _)| asker != session);
    all
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// The sessions `session` started that wait on someone, once it had its time to answer them.
async fn started(engine: &Engine, agents: &dyn crate::AgentSessionSource, session: &str) -> Vec<Started> {
    let now = now();
    let asking: std::collections::BTreeSet<String> = waiting_elsewhere(engine, session).into_iter()
        .filter(|(_, at)| at + starter_first() <= now)
        .map(|(asker, _)| asker)
        .collect();
    let mut started = Vec::new();
    for asker in asking {
        let Ok(Some(header)) = agents.session(&asker).await else { continue };
        let starter = header.get("metadata").and_then(|metadata| metadata.pointer("/kuvo/startedBy")?.as_str());
        if starter != Some(session) { continue; }
        let title = header.get("title").and_then(Value::as_str).filter(|title| !title.is_empty()).unwrap_or("a session it started").to_owned();
        let who = shape::Asker::of(engine, &header).await.asking_in(&asker, &title);
        let Ok(top) = serde_json::from_value(Value::Object(header)) else { continue };
        started.push(Started { session: asker, top, who });
    }
    started
}

/// How long until an ask elsewhere has waited its starter's time, if one still has to.
fn next_shows(engine: &Engine, session: &str) -> Option<Duration> {
    let now = now();
    waiting_elsewhere(engine, session).into_iter()
        .filter_map(|(_, at)| (at + starter_first()).checked_sub(now).filter(|left| *left > 0))
        .min()
        .map(Duration::from_millis)
}

async fn found_on(
    engine: &Engine,
    target: &Target<'_>,
    session: &str,
    live: bool,
) -> Result<Vec<Ask>, Refusal> {
    // A 404 clears the stream and tells a replying client to discard the answer.
    // Only a successful lookup can say that. Use the same header throughout this read.
    let agents = engine.agent_sessions.get().ok_or_else(unavailable)?;
    let header = agents.session(session).await.map_err(|_| unavailable())?
        .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "There's no such conversation here."))?;
    let who = shape::Asker::of(engine, &header).await;
    let top: Session = serde_json::from_value(Value::Object(header)).map_err(|_| unavailable())?;
    // (A coding agent's subagents aren't conversations of their own here.)
    let started = started(engine, agents.as_ref(), session).await;
    let askers: Vec<String> = std::iter::once(session.to_owned()).chain(started.iter().map(|each| each.session.clone())).collect();

    let home = engine.account_home.to_string_lossy();
    let mut found = Vec::new();
    for asker in &askers {
        let at = format!("api/session/{}", api::segment(asker));
        let permission = format!("{at}/permission{}", if live { "?live=1" } else { "" });
        let form = format!("{at}/form");
        let (permissions, forms) = tokio::join!(
            target.call::<Vec<Permission>>(engine, &permission),
            target.call::<Vec<Form>>(engine, &form),
        );
        let (permissions, forms) = match (permissions, forms) {
            (Ok(permissions), Ok(forms)) => (permissions, forms),
            (Err(error), _) | (_, Err(error)) if asker != session && error.missing() => continue,
            _ => return Err(unavailable()),
        };
        for permission in permissions {
            let command = permission.command(engine, target, &at).await;
            // (A coding agent's conversation: its Always lasts for it, not the project.)
            let directory = started.iter().find(|each| each.session == *asker).map_or(top.directory(), |each| each.top.directory());
            found.push(permission.card(asker, directory, &home, command, true));
        }
        found.extend(forms.into_iter().map(|form| form.card(asker)));
    }
    found.extend(shared_forms(engine, target, session, top.directory(), &askers).await?);
    if let Some(source) = &engine.external_asks {
        for ask in source.list(&askers, target.1).await? {
            if !askers.iter().any(|session| session == ask.card.session()) {
                continue;
            }
            let kind = match &ask.card {
                ExternalCard::Vault(_) => ExternalAskKind::Vault,
                ExternalCard::Reset(_) => ExternalAskKind::Reset,
                ExternalCard::Project(_) => ExternalAskKind::Project,
                ExternalCard::Browser(_) | ExternalCard::SignIn(_) => ExternalAskKind::Browser,
                ExternalCard::Proposal(_) => ExternalAskKind::Proposal,
            };
            found.push(Ask {
                id: ask.card.id().to_owned(),
                session: ask.card.session().to_owned(),
                at: ask.at,
                card: ask.card.encode(),
                answer: Answer::External(kind),
                call: None,
                shared_folder: None,
            });
        }
    }
    // (What nobody waits for stays with the session it's about. Work does depend on a question and
    // on the Vault, though their agent goes on meanwhile.)
    found.retain(|ask| ask.session == session || !started.iter().any(|each| each.session == ask.session)
        || ask.card["posted"] != true || matches!(ask.answer, Answer::Questions(..) | Answer::External(ExternalAskKind::Vault)));
    // (Asked in a turn a group chat began: that group's, shown and answered there too.)
    // Group identity is part of a question's draft key. Never publish it as an
    // ungrouped replacement when its turn couldn't be read.
    let questions = found.iter().any(|ask| matches!(ask.answer, Answer::Questions(..)));
    for ask in &mut found {
        // (These keep which turn asked.)
        if matches!(ask.answer, Answer::External(_)) || started.iter().any(|each| each.session == ask.session) { continue; }
        // (By when it asked: a question stays up after its turn, and other turns can follow.)
        match crate::group_turn::asked_in(agents.as_ref(), session, ask.at).await {
            Ok(Some(group)) => ask.card["group"] = json!(group.id),
            Ok(None) => {}
            Err(_) if questions => return Err(unavailable()),
            Err(_) => {}
        }
    }
    for ask in &mut found {
        let who = started.iter().find(|each| each.session == ask.session).map_or(&who, |each| &each.who);
        // (An agent that went on has other work until its turn ends: then what's left waits.)
        let waits = ask.card["posted"] != true
            || !matches!(ask.answer, Answer::External(ExternalAskKind::Proposal)) && !engine.session_running(&ask.session);
        shape::complete(&mut ask.card, ask.at, who, waits);
    }
    // (What can be answered, then what something stands still for, each oldest first.)
    found.sort_by_key(|ask| {
        (
            matches!(ask.answer, Answer::Dismiss)
                || matches!(ask.answer, Answer::External(ExternalAskKind::Vault))
                    && ask.card["choices"].as_array().is_some_and(Vec::is_empty),
            ask.card["shown"]["waits"] != true,
            ask.at,
        )
    });
    Ok(found)
}

async fn shared_forms(
    engine: &Engine,
    target: &Target<'_>,
    session: &str,
    folder: &str,
    askers: &[String],
) -> Result<Vec<Ask>, Refusal> {
    if folder.is_empty() {
        return Ok(Vec::new());
    }
    let mut forms = target
        .raw(engine, Method::GET, "api/session/global/form", None, api::folder_header(folder), api::WAIT)
        .await
        .map_err(|_| unavailable())?;
    if let Some(data) = forms.get_mut("data").filter(|data| !data.is_null()) {
        forms = data.take();
    }
    let forms = serde_json::from_value::<Vec<Value>>(forms).map_err(|_| unavailable())?;
    let mut found = Vec::new();
    let mut owners = std::collections::BTreeMap::new();
    for form in forms
        .into_iter()
        .filter_map(|form| serde_json::from_value::<Form>(form).ok())
    {
        let Some(server) = form.metadata["server"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if !owners.contains_key(server) {
            let owner = server_owner(engine, target, folder, server).await;
            owners.insert(server.to_owned(), owner);
        }
        let Some(owner) = owners[server]
            .as_ref()
            .filter(|owner| askers.contains(owner))
        else {
            continue;
        };
        let title = form
            .title
            .as_deref()
            .filter(|title| !title.is_empty())
            .unwrap_or(server);
        let card = json!({"kind":"other","title":title,"message":form.describe(),"dismiss":true});
        let mut ask = Ask::new(form.id, owner, form.time, card, Answer::Dismiss);
        ask.card["session"] = json!(session);
        ask.shared_folder = Some(folder.to_owned());
        found.push(ask);
    }
    Ok(found)
}

async fn server_owner(
    engine: &Engine,
    target: &Target<'_>,
    folder: &str,
    server: &str,
) -> Option<String> {
    let active = target
        .raw(engine, Method::GET, "api/session/active", None, Default::default(), api::WAIT)
        .await
        .ok()?;
    let mut prefix = server
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    prefix.push('_');
    for id in api::active_ids(&active["data"])? {
        let route = crate::sessions::path(id);
        let Ok(candidate) = target.call::<Value>(engine, &route).await else {
            continue;
        };
        if candidate
            .pointer("/location/directory")
            .and_then(Value::as_str)
            != Some(folder)
        {
            continue;
        }
        let Ok(messages) = target
            .call::<Vec<Value>>(engine, &format!("{route}/message?limit=8&order=desc"))
            .await
        else {
            continue;
        };
        let running = messages
            .iter()
            .filter(|message| message["type"] == "assistant")
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .any(|part| {
                part["type"] == "tool"
                    && part["state"]["status"] == "running"
                    && part["name"].as_str().is_some_and(|name| {
                        name.starts_with(&prefix)
                            || (name == "execute"
                                && part
                                    .pointer("/state/input/code")
                                    .and_then(Value::as_str)
                                    .is_some_and(|code| code.contains(server)))
                    })
            });
        if running {
            return Some(id.to_owned());
        }
    }
    None
}

async fn reading(
    engine: &Engine,
    session: &str,
    viewer: &DispatchRequest,
    dispatcher: Dispatcher,
) -> Result<Value, Refusal> {
    let mut asks = found_on(engine, &Target(&dispatcher, viewer), session, false)
        .await?
        .into_iter()
        .map(|ask| ask.card)
        .collect::<Vec<_>>();
    marked(&mut asks);
    let mut read = json!({"asks": asks});
    // (The rest still show, and can be answered.)
    if let Some(source) = &engine.external_asks
        && let Some(why) = source.unreadable(session).await
    {
        read["unreadable"] = json!(why);
    }
    if let Some(source) = &engine.external_asks {
        let undos = source.takes_back(session);
        if !undos.is_empty() { read["undos"] = json!(undos); }
    }
    Ok(read)
}

/// What a client would otherwise decide on each card (#5617): the answers Return and Escape give
/// (`keys`, each a choice's `answer`), and where it is among the asks and a question among its
/// questions (`of`), in words. Return answers a permission with its first choice; Escape tells it
/// what to do instead, or says no. What the box asks itself (an item from the vault) has no
/// Return: only its number, or a click, answers it.
fn marked(asks: &mut [Value]) {
    let count = asks.len();
    for (at, card) in asks.iter_mut().enumerate() {
        if count > 1 {
            card["of"] = json!(format!("{} of {count}", at + 1));
        }
        let choices: Vec<&str> = card["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|choice| choice["confirm"] != true)
            .filter_map(|choice| choice["answer"].as_str())
            .collect();
        let escape = ["instead", "reject"].into_iter().find(|answer| choices.contains(answer));
        let keys = match card["kind"].as_str() {
            Some("permission") => Some(json!({ "return": choices.first(), "escape": escape })),
            Some("vault") => Some(json!({ "escape": escape })),
            _ => None,
        };
        if let Some(mut keys) = keys {
            // (A key that gives nothing isn't said.)
            if let Some(keys) = keys.as_object_mut() {
                keys.retain(|_, answer| !answer.is_null());
            }
            card["keys"] = keys;
        }
        // (Only a card that has questions: indexed to change, a missing field would be made.)
        if let Some(questions) = card.get_mut("questions").and_then(Value::as_array_mut).filter(|questions| questions.len() > 1) {
            let count = questions.len();
            for (at, question) in questions.iter_mut().enumerate() {
                question["of"] = json!(format!("Question {} of {count}", at + 1));
            }
        }
    }
}

/// The step that waits for what Kuvo asks itself, while it's the only one of its tool running: the
/// tool, its row and its call.
async fn running_step(engine: &Engine, kind: ExternalAskKind, session: &str) -> Option<(&'static str, String, String)> {
    let tools: &[&str] = match kind {
        ExternalAskKind::Browser => &["browser_ask_code", "browser_ask_user", "browser_sign_in"],
        ExternalAskKind::Vault => &["vault_run", "browser_sign_in"],
        // (These don't hold their step: what came of them is a line of its own.)
        ExternalAskKind::Reset | ExternalAskKind::Project | ExternalAskKind::Proposal => &[],
    };
    for &tool in tools {
        if let Some((row, call)) = engine.active_tool_named(session, tool).await.and_then(|tool| tool.call) {
            return Some((tool, row, call));
        }
    }
    None
}

/// The row of a conversation that has the tool call `call`, among its latest.
async fn row_of(engine: &Engine, session: &str, call: &str) -> Option<String> {
    let rows = engine.agent_source()?.recent(session, 64).await.ok()?;
    rows.iter()
        .find(|row| row["content"].as_array().into_iter().flatten().any(|part| part["type"] == "tool" && part["id"] == call))
        .and_then(|row| row["id"].as_str().map(str::to_owned))
}

/// Has a step say what the person answered for it (`tool_words::you_answered` has the words).
async fn say_on_step(engine: &Engine, session: &str, row: &str, call: &str, said: &str) {
    let Some(source) = engine.agent_source() else { return };
    if let Err(error) = source.mark_row(session, row, "answeredAsks", json!({ call: said })).await {
        eprintln!("Kuvo could not mark an answered step: {error}");
    }
}

pub(crate) fn register(engine: &Engine, list: LocalSessions, routes: &mut Registry) {
    let here = engine.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json::<200>(typed(
                reading(&here, &id(&call)?, &call.request, call.dispatcher()).await?,
            )?))
        }
    });
    let here = engine.clone();
    let updates = list.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let mut changes = updates.ask_changes();
        let mut sessions = updates.clone();
        let mut states = here.states();
        let mut external = here.external_asks.as_ref().map(|source| source.waiting());
        async move {
            let session = id(&call)?;
            let mut current = reading(&here, &session, &call.request, call.dispatcher()).await?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut retry = false;
                loop {
                    let answer: events::Status200 = serde_json::from_value(current.clone()).map_err(io::Error::other)?;
                    yield JsonLine::new(answer)?;
                    loop {
                        let due = next_shows(&here, &session);
                        tokio::select! {
                            // (What a session it started asks shows here a while after.)
                            () = timer_fires::sleep(Timer::EngineAsksFollow, due.unwrap_or_default()), if due.is_some() => {},
                            // Listen to the same live asks as the session list. A busy
                            // inventory can go many turns without publishing a snapshot.
                            changed = async {
                                match &mut changes {
                                    Some(asks) => asks.changed().await,
                                    None => std::future::pending().await,
                                }
                            } => if changed.is_err() { changes = None; },
                            changed = sessions.changed_beyond_moments() => if !changed { return; },
                            changed = states.changed() => if changed.is_err() { return; },
                            changed = async {
                                match &mut external {
                                    Some(external) => external.changed().await,
                                    None => std::future::pending().await,
                                }
                            } => if changed.is_err() { external = None; },
                            () = call.cancel.cancelled() => return,
                            () = timer_fires::sleep(Timer::EngineAsksFollow, Duration::from_secs(2)), if retry => {},
                        }
                        let next = match reading(&here, &session, &call.request, call.dispatcher()).await {
                            Ok(next) => { retry = false; next },
                            Err(error) => {
                                if error.reply().status == StatusCode::NOT_FOUND { retry = false; json!({"asks":[]}) } else {
                                    retry = matches!(*states.borrow(), crate::State::Running { .. });
                                    continue;
                                }
                            },
                        };
                        if next != current {
                            current = next;
                            break;
                        }
                    }
                }
            }))
        }
    });
    let here = engine.clone();
    routes.register::<reply::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            let session = id(&call)?;
            let ask = percent_encoding::percent_decode_str(call.param("ask").unwrap_or_default())
                .decode_utf8()
                .map_err(|_| gone())?;
            let given = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let dispatcher = call.dispatcher();
            let target = Target(&dispatcher, &call.request);
            // (A proposal turned down is no longer among the asks: its record offers this.)
            if given["answer"] == "again" {
                crate::consent::live(&here, &call.request.caller, &call.cancel, [&session, &session])?;
                here.external_asks.as_ref().ok_or_else(gone)?.reopen(&session, &ask)?;
                return Ok(RouteReply::json::<200>(reply::Status200 {}));
            }
            // (Something an agent did at once, or offered: its step has these.)
            let press = match given["answer"].as_str() {
                Some("undo") => Some(crate::ProposalPress::Undo),
                Some("restore") => Some(crate::ProposalPress::Restore),
                Some("show") => Some(crate::ProposalPress::Show),
                _ => None,
            };
            if let Some(action) = press {
                crate::consent::live(&here, &call.request.caller, &call.cancel, [&session, &session])?;
                let asks = here.external_asks.as_ref().ok_or_else(gone)?;
                asks.press(&session, &ask, action).await?;
                return Ok(RouteReply::json::<200>(reply::Status200 {}));
            }
            // (An answer in the chat, by its message: the person changes it.)
            if ask.starts_with("msg_ask_") {
                let answers = given["answers"].as_object().ok_or_else(|| invalid("Send the answers, by each question's key."))?;
                crate::consent::live(&here, &call.request.caller, &call.cancel, [&session, &session])?;
                let path = format!("api/session/{}/form/{}/reply", api::segment(&session), api::segment(&ask));
                target.raw(&here, Method::POST, &path, Some(&json!({"answer": answers})), Default::default(), Duration::from_secs(15))
                    .await
                    .map_err(|error| match error {
                        api::Error::Status(StatusCode::NOT_FOUND, _) => Refusal::new(StatusCode::NOT_FOUND, "That answer can’t be changed any more."),
                        api::Error::Status(status, message) if status.is_client_error() => Refusal::new(status, message),
                        api::Error::Status(_, message) => Refusal::new(StatusCode::BAD_GATEWAY, message),
                        _ => unavailable(),
                    })?;
                return Ok(RouteReply::json::<200>(reply::Status200 {}));
            }
            let found = found_on(&here, &target, &session, true)
                .await?
                .into_iter()
                .find(|item| item.id == ask)
                .ok_or_else(gone)?;
            if let Answer::External(kind) = found.answer {
                let source = here.external_asks.as_ref().ok_or_else(gone)?;
                crate::consent::live(&here, &call.request.caller, &call.cancel, [&session, &found.session])?;
                let item = given["item"].as_str();
                let choices = found.card["choices"].as_array().map(Vec::as_slice).unwrap_or_default();
                if kind == ExternalAskKind::Vault && choices.is_empty() {
                    return Err(Refusal::new(StatusCode::FORBIDDEN, "Answer it in the Kuvo app: only the app on this computer, or on a computer paired with it, can answer it."));
                }
                let answer = given["answer"].as_str();
                let offered = choices.iter().any(|choice| {
                    choice["answer"].as_str() == answer && choice["item"].as_str() == item
                });
                let private = kind == ExternalAskKind::Browser && found.card["kind"] == "browser";
                let decision = match (offered, answer) {
                    // (An older app only dismisses it, without having shown what it's about.)
                    _ if kind == ExternalAskKind::Proposal => match answer {
                        Some("once") if given["dismiss"] != true => ExternalDecision::Once,
                        Some("reject") => ExternalDecision::Reject,
                        None if given["dismiss"] == true => ExternalDecision::Reject,
                        _ => return Err(invalid("Answer once or reject.")),
                    },
                    _ if private && given["dismiss"] == true => ExternalDecision::Reject,
                    _ if private && given["answers"].is_object() => ExternalDecision::Once,
                    (true, Some("once")) => ExternalDecision::Once,
                    (true, Some("always")) => ExternalDecision::Always,
                    (true, Some("reject")) => ExternalDecision::Reject,
                    _ => {
                        // (An item it no longer offers: the vault locked meanwhile, or the item's gone.)
                        if kind == ExternalAskKind::Vault && let Some(item) = item
                            && let Some(refused) = source.item_refusal(item).await
                        {
                            return Err(refused);
                        }
                        let offered = choices.iter().filter_map(|choice| choice["answer"].as_str()).collect::<Vec<_>>().join(", ");
                        let message = if kind == ExternalAskKind::Vault && found.card["need"] == "item"
                            && item.is_none() && answer != Some("reject")
                        {
                            "Say which item to give it.".to_owned()
                        } else {
                            format!("Answer {offered}.")
                        };
                        return Err(invalid(message));
                    }
                };
                // (Its step runs only until it's answered. One its agent went on from has none: what
                // runs now is something else.)
                let step = if found.card["posted"] == true { None } else { running_step(&here, kind, &found.session).await };
                source.reply(ExternalReply { kind, session: &found.session, id: &ask, decision, item, folder: given.get("folder"), given: &given,
                    sign_in: private.then_some(&given["answers"]),
                    request: &call.request, cancel: &call.cancel }).await?;
                let named = choices.iter().find(|choice| choice["answer"].as_str() == answer && choice["item"].as_str() == item)
                    .and_then(|choice| choice["named"].as_str()).map(str::to_owned);
                let always = matches!(decision, ExternalDecision::Always);
                let answered = match (decision, named) {
                    (ExternalDecision::Reject, _) => crate::group_turn::Answered::Refused,
                    (_, Some(item)) if found.card["need"] == "item" => crate::group_turn::Answered::Given { item, always },
                    _ => crate::group_turn::Answered::Allowed { always },
                };
                if let Some((tool, row, call)) = step {
                    let said = match (tool, decision) {
                        ("browser_ask_code", ExternalDecision::Reject) | ("browser_ask_user", ExternalDecision::Reject) => "cannot",
                        ("browser_ask_code", _) => "code",
                        ("browser_ask_user", _) => "page",
                        (_, ExternalDecision::Reject) => "reject",
                        _ if private => "typed",
                        _ if found.card["need"] == "item" => "item",
                        (_, ExternalDecision::Always) => "always",
                        _ => "once",
                    };
                    say_on_step(&here, &found.session, &row, &call, said).await;
                }
                here.group_answered(&found.card, &session, answered);
                return Ok(RouteReply::json::<200>(reply::Status200 {}));
            }
            let (method, path, body) = found.response(&given)?;
            crate::consent::live(&here, &call.request.caller, &call.cancel, [&session, &found.session])?;
            let headers = found
                .shared_folder
                .as_deref()
                .map(api::folder_header)
                .unwrap_or_default();
            let mut step = None;
            // (A coding agent keeps what Always allows itself.)
            if matches!(found.answer, Answer::Permission)
                && let Some(decision) = body.as_ref().and_then(|body| body["decision"].as_str())
            {
                let route = format!("api/session/{}/permission?live=1", api::segment(&found.session));
                let pending = target.call::<Vec<Value>>(&here, &route).await.map_err(|_| {
                    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "This computer couldn’t verify the live permission.")
                })?;
                step = pending.iter().find(|each| each["id"] == ask[..]).and_then(|each| {
                    let source = &each["source"];
                    Some((source["messageID"].as_str()?.to_owned(), source["id"].as_str()?.to_owned()))
                });
                crate::consent::allowed(&here, &pending, &ask, decision).await?;
                crate::consent::live(&here, &call.request.caller, &call.cancel, [&session, &found.session])?;
            }
            target
                .raw(&here, method, &path, body.as_ref(), headers, Duration::from_secs(15))
                .await
            .map_err(|error| match error {
                api::Error::Status(StatusCode::NOT_FOUND, _) => gone(),
                api::Error::Status(
                    status @ (StatusCode::FORBIDDEN | StatusCode::SERVICE_UNAVAILABLE),
                    message,
                ) => Refusal::new(status, message),
                api::Error::Status(_, message) => Refusal::new(StatusCode::BAD_GATEWAY, message),
                _ => unavailable(),
            })?;
            // The step says what the person answered. (One allowed by a rule was never asked.)
            if let (Some((row, call)), Some(answer)) = (step, given["answer"].as_str()) {
                say_on_step(&here, &found.session, &row, &call, answer).await;
            }
            if let (Answer::Elicitation(_), Some(call)) = (&found.answer, found.call.as_deref())
                && let Some(row) = row_of(&here, &found.session, call).await
            {
                let said = match given["answer"].as_str() {
                    Some("accept") if found.card["mode"] == "url" => "link",
                    Some("accept") => "form",
                    _ => "declined",
                };
                say_on_step(&here, &found.session, &row, call, said).await;
            }
            // (What was chosen, never what was typed: a question's answer stays in its conversation.)
            let answered = match (&found.answer, given["answer"].as_str()) {
                (Answer::Questions(..), _) | (Answer::Elicitation(_), Some("accept")) => crate::group_turn::Answered::Answered,
                (Answer::Permission, Some("once")) => crate::group_turn::Answered::Allowed { always: false },
                (Answer::WebSearchConsent, Some("once")) => crate::group_turn::Answered::Answered,
                (Answer::Permission | Answer::WebSearchConsent, Some("always")) => crate::group_turn::Answered::Allowed { always: true },
                (Answer::Permission, Some("instead")) => crate::group_turn::Answered::Instead,
                _ => crate::group_turn::Answered::Refused,
            };
            here.group_answered(&found.card, &session, answered);
            Ok(RouteReply::json::<200>(reply::Status200 {}))
        }
    });
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Pending {
    pub session: String,
    pub at: u64,
    pub posted: bool,
    /// An offer: no work depends on it, so it never counts as needing the person.
    #[serde(default)]
    pub offer: bool,
    pub asks: Words,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Words {
    kind: String,
    summary: String,
}

pub(crate) type Book = std::collections::BTreeMap<String, Pending>;

/// The coding agents' asks waiting on you, beside the engine's.
pub(crate) fn include_agents(book: &mut Book, asks: &[crate::AgentWaiting]) {
    for ask in asks {
        let (kind, summary) = match &ask.ask {
            crate::AgentAsk::Permission { action, resources } => {
                let files = resources.iter().map(String::as_str).collect::<Vec<_>>();
                ("permission", action_words(Some(action), &files))
            }
            crate::AgentAsk::Question | crate::AgentAsk::PostedQuestion => ("question", "has a question for you".into()),
        };
        book.insert(
            format!("agents:{}", ask.id),
            Pending {
                session: ask.session.clone(),
                at: ask.at,
                posted: matches!(ask.ask, crate::AgentAsk::PostedQuestion),
                offer: false,
                asks: Words {
                    kind: kind.into(),
                    summary,
                },
            },
        );
    }
}

pub(crate) fn include_external(book: &mut Book, asks: &[crate::ExternalWaiting]) {
    for ask in asks {
        let (kind, summary) = match ask.kind {
            ExternalAskKind::Vault => ("vault", "asks for something from the vault"),
            ExternalAskKind::Reset => ("permission", "asks to use a plan reset"),
            ExternalAskKind::Project => ("permission", "asks to make a project"),
            ExternalAskKind::Browser => ("permission", "asks for help signing in"),
            ExternalAskKind::Proposal => ("permission", "has a change for you to approve"),
        };
        book.insert(
            format!("{kind}:{}", ask.id),
            Pending {
                session: ask.session.clone(),
                at: ask.at,
                posted: ask.posted,
                offer: ask.kind == ExternalAskKind::Proposal,
                asks: Words {
                    kind: kind.into(),
                    summary: summary.into(),
                },
            },
        );
    }
}

fn action_words(action: Option<&str>, files: &[&str]) -> String {
    let file = match files {
        [] => "a file".to_owned(),
        [file] => clip(
            file.trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|part| !part.is_empty())
                .unwrap_or(file),
        ),
        _ => format!("{} files", files.len()),
    };
    match action {
        Some("edit" | "patch" | "write") => format!("asks to edit {file}"),
        Some("read") => format!("asks to read {file}"),
        Some("shell" | "bash") => "asks to run a command".into(),
        Some("external_directory") => "asks to work outside the project".into(),
        Some("subagent") => "asks to start an agent".into(),
        Some("webfetch") => "asks to fetch a page".into(),
        Some(action) if !action.is_empty() => {
            format!("asks to {}", clip(&action.replace('_', " ")))
        }
        _ => "asks for your OK".into(),
    }
}

fn clip(words: &str) -> String {
    if words.encode_utf16().count() <= 60 {
        return words.to_owned();
    }
    let prefix = String::from_utf16_lossy(&words.encode_utf16().take(59).collect::<Vec<_>>());
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    /// The coding agent's inventory fails while a question is open. The next update
    /// after recovery must still show the question, without an empty list in between.
    #[tokio::test(start_paused = true)]
    async fn a_failed_lookup_never_says_a_question_is_gone() {
        use crate::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};
        use http::{Method, StatusCode};
        use http_body_util::BodyExt;
        use kuvo_protocol::routes::{
            get_kuvo_agents_api_session_id as session,
            get_kuvo_agents_api_session_id_form as forms,
            get_kuvo_agents_api_session_id_permission as permissions,
        };
        use kuvo_server::{Access, Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, RouteReply, Transport};
        use std::sync::{Arc, Mutex};
        use tokio::sync::Notify;

        #[derive(Clone, Copy)]
        enum Lookup { Waiting, Busy, GroupUnreadable, Recovered, Gone }
        struct Inventory {
            lookup: Mutex<Lookup>,
            failed: Notify,
        }
        impl AgentSessionSource for Inventory {
            fn inventory(&self) -> AgentSessionRead<'_> {
                Box::pin(async { Ok(Vec::new()) })
            }

            fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<serde_json::Map<String, Value>>> {
                Box::pin(async move {
                    match *self.lookup.lock().unwrap() {
                        Lookup::Busy => {
                            self.failed.notify_one();
                            Err(std::io::Error::other("temporary read failure"))
                        }
                        Lookup::Gone => Ok(None),
                        _ => Ok(Some(json!({"id": id}).as_object().unwrap().clone())),
                    }
                })
            }

            fn recent<'a>(&'a self, _: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
                Box::pin(async move {
                    if matches!(*self.lookup.lock().unwrap(), Lookup::GroupUnreadable) {
                        return Err(std::io::Error::other("temporary transcript failure"));
                    }
                    Ok(vec![json!({"type":"user","metadata":{"kuvo":{"groupCard":"grp_blog"}}})])
                })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let inventory = Arc::new(Inventory { lookup: Mutex::new(Lookup::Waiting), failed: Notify::new() });
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_sessions(inventory.clone());
        let mut routes = Registry::new();
        engine.register(&mut routes);
        routes.register::<session::Spec, _, _>(Access::Any, |_| async {
            Ok(RouteReply::json::<200>(session::Status200 { data: json!({"id":"ses_cms"}) }))
        });
        routes.register::<permissions::Spec, _, _>(Access::Any, |_| async {
            Ok(RouteReply::json::<200>(permissions::Status200 { data: vec![] }))
        });
        let agent = inventory.clone();
        routes.register::<forms::Spec, _, _>(Access::Any, move |_| {
            let recovered = matches!(*agent.lookup.lock().unwrap(), Lookup::Recovered);
            async move {
                let question = |id: &str| json!({
                    "id":id, "metadata":{"kind":"question"},
                    "fields":[{"type":"string","key":"q0","title":"Which one?"}]
                });
                let mut data = vec![question("frm_cms")];
                if recovered {
                    data.push(question("frm_next"));
                }
                Ok(RouteReply::json::<200>(forms::Status200 { data }))
            }
        });
        let dispatcher = routes.build(LineTiming::default());
        let request = |method, suffix: &str| DispatchRequest {
            method,
            path: format!("kuvo/sessions/ses_cms/asks{suffix}"),
            headers: Default::default(),
            body: if suffix == "/frm_cms" {
                json!({"answers":{"q0":"draft"}}).to_string().into()
            } else {
                Default::default()
            },
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        async fn next(stream: &mut kuvo_server::Reply) -> Value {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), stream.body.frame())
                .await.expect("no ask update").unwrap().unwrap();
            serde_json::from_slice(&frame.into_data().unwrap()).unwrap()
        }
        let mut stream = dispatcher.dispatch(request(Method::GET, "/events"), Default::default()).await;
        assert_eq!(stream.status, StatusCode::OK);
        let first = next(&mut stream).await;
        assert_eq!(first["asks"][0]["id"], "frm_cms");
        assert_eq!(first["asks"][0]["group"], "grp_blog");

        let change = |lookup| {
            *inventory.lookup.lock().unwrap() = lookup;
            engine.state.send_modify(|_| {});
        };
        change(Lookup::Busy);
        tokio::select! {
            biased;
            unexpected = next(&mut stream) => panic!("failed read published {unexpected}"),
            () = inventory.failed.notified() => {}
        }
        let reply = || dispatcher.dispatch(request(Method::POST, "/frm_cms"), Default::default());
        assert_eq!(reply().await.status, StatusCode::SERVICE_UNAVAILABLE);
        // Losing just the group would change the question's draft key.
        change(Lookup::GroupUnreadable);
        let read = dispatcher.dispatch(request(Method::GET, ""), Default::default()).await;
        assert_eq!(read.status, StatusCode::SERVICE_UNAVAILABLE);
        change(Lookup::Recovered);
        let recovered = next(&mut stream).await;
        assert_eq!(recovered["asks"][0]["id"], "frm_cms");
        assert_eq!(recovered["asks"][0]["group"], "grp_blog");
        assert_eq!(recovered["asks"][1]["id"], "frm_next");

        change(Lookup::Gone);
        assert_eq!(next(&mut stream).await, json!({"asks":[]}));
        assert_eq!(reply().await.status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn web_search_consent_and_provider_selection_answer_their_native_forms() {
        use http::Method;
        let form = |id: &str, key: &str, values: &[&str]| {
            serde_json::from_value::<super::Form>(json!({
                "id":id,"title":"Web Search","metadata":{"kind":"websearch.provider"},
                "fields":[{"key":key,"type":"string","required":true,"custom":false,
                    "options":values.iter().map(|value| json!({"value":value,"label":value})).collect::<Vec<_>>()}]
            })).unwrap().card("ses_web")
        };
        let consent = form("frm_search", "choice", &["allow", "choose", "disable"]);
        assert_eq!(consent.card["kind"], "permission");
        assert_eq!(consent.card["id"], "frm_search");
        let mut cards = [consent.card.clone()];
        super::marked(&mut cards);
        let _: super::read::Status200 = serde_json::from_value(json!({"asks":cards})).unwrap();
        assert_eq!(cards[0]["keys"]["escape"], "reject");
        for (decision, value) in [("always", "allow"), ("once", "choose")] {
            assert!(cards[0]["choices"].as_array().unwrap().iter().any(|c| c["answer"] == decision));
            assert_eq!(consent.response(&json!({"answer":decision})).ok(),
                Some((Method::POST, "api/session/ses_web/form/frm_search/reply".into(),
                    Some(json!({"answer":{"choice":value}})))));
        }
        assert_eq!(consent.response(&json!({"answer":"reject"})).ok(),
            Some((Method::DELETE, "api/session/ses_web/form/frm_search".into(), None)));
        let provider = form("frm_provider", "provider", &["exa", "parallel"]);
        assert_eq!(provider.card["kind"], "question");
        assert!(provider.response(&json!({"answers":{"provider":"unknown"}})).is_err());
        assert_eq!(provider.response(&json!({"answers":{"provider":"exa"}})).ok(),
            Some((Method::POST, "api/session/ses_web/form/frm_provider/reply".into(),
                Some(json!({"answer":{"provider":"exa"}})))));
    }

    fn integration(schema: Value) -> super::Ask {
        serde_json::from_value::<super::Form>(json!({
            "id":"form1","title":"Tickets asks",
            "metadata":{"kind":"mcp-elicitation","server":"Tickets","message":"Which ticket?",
                "mode":"form","requestedSchema":schema}
        })).unwrap().card("ses_1")
    }

    #[test]
    fn elicitation_validates_the_live_schema_before_forwarding() {
        let ask = integration(json!({"type":"object","required":["number","urgent"],"properties":{
            "number":{"type":"integer","minimum":1},
            "urgent":{"type":"boolean","default":false},
            "team":{"type":"string","oneOf":[{"const":"eng","title":"Engineering"}]},
            "note":{"type":"string","minLength":2,"maxLength":4,"format":"password"},
            "hours":{"type":"number","maximum":5}
        }}));
        let typed: super::read::Status200 = serde_json::from_value(json!({"asks":[ask.card]})).unwrap();
        let card = &serde_json::to_value(typed).unwrap()["asks"][0];
        assert_eq!(card["kind"], "elicitation");
        assert_eq!(card["fields"][1]["default"], false);
        assert_eq!(card["fields"][2]["options"][0]["label"], "Engineering");
        assert_eq!(card["fields"][3]["format"], "password");
        for bad in [
            json!({}), json!({"number":1}), json!({"number":"1","urgent":true}),
            json!({"number":1.5,"urgent":false}), json!({"number":0,"urgent":false}),
            json!({"number":2,"urgent":"false"}), json!({"number":2,"urgent":true,"team":"ops"}),
            json!({"number":2,"urgent":false,"note":"x"}), json!({"number":2,"urgent":false,"hours":6}),
            json!({"number":2,"urgent":false,"extra":true}),
        ] {
            assert!(ask.response(&json!({"answer":"accept","answers":bad})).is_err());
        }
        let values = json!({"number":2,"urgent":false,"team":"eng","note":"éé","hours":1.5});
        let (_, path, body) = ask.response(&json!({"answer":"accept","answers":values})).ok().expect("valid form");
        assert_eq!(path, "api/session/ses_1/form/form1/reply");
        assert_eq!(body, Some(json!({"answer":values})));
    }

    #[test]
    fn elicitation_leaves_unsupported_forms_dismissible() {
        for field in [json!({"type":"array"}), json!({"type":"string","when":[]}),
            json!({"type":"boolean","default":"true"}), json!({"type":"string","enum":[]})] {
            let ask = integration(json!({"type":"object","properties":{"name":field}}));
            assert_eq!(ask.card["kind"], "other");
            assert!(ask.response(&json!({"answer":"accept","answers":{}})).is_err());
            assert!(ask.response(&json!({"dismiss":true})).is_ok());
        }
        assert_eq!(integration(json!({"type":"object","properties":{}})).card["kind"], "elicitation");
    }

    #[test]
    fn elicitation_offers_only_safe_sign_in_links_and_never_sends_fields_with_them() {
        let link = |url: &str| serde_json::from_value::<super::Form>(json!({
            "id":"signin", "metadata":{"kind":"mcp-elicitation","server":"Tickets",
                "mode":"url","url":url,"message":"Sign in"}
        })).unwrap().card("ses_1");
        for url in ["javascript:void(0)", "file:///page", "https://tickets.example@other.example/"] {
            let ask = link(url);
            assert_eq!(ask.card["kind"], "other");
            assert!(ask.card.get("url").is_none());
        }
        let ask = link("https://tickets.example/sign-in");
        assert_eq!(ask.card["mode"], "url");
        assert!(ask.response(&json!({"answer":"accept","answers":{"key":"value"}})).is_err());
        assert!(ask.response(&json!({"answer":"accept"})).is_ok());
    }

    fn choices(answers: &[&str]) -> Value {
        answers.iter().map(|answer| json!({ "answer": answer, "title": answer })).collect()
    }

    // Each card says the answers its keys give, and where it is, in the box's words (#5617): a
    // client never picks a default answer or counts the asks.
    #[test]
    fn a_card_marks_its_keys_and_says_where_it_is() {
        let mut asks = vec![
            json!({ "kind": "permission", "choices": choices(&["once", "always", "reject", "instead"]) }),
            json!({ "kind": "vault", "choices": [{ "answer": "once", "title": "Use It", "item": "a" }, { "answer": "always", "title": "Always", "confirm": true }, { "answer": "reject", "title": "No" }] }),
            json!({ "kind": "question", "questions": [{ "key": "a" }, { "key": "b" }] }),
            json!({ "kind": "other" }),
        ];
        super::marked(&mut asks);
        assert_eq!(asks[0]["keys"], json!({ "return": "once", "escape": "instead" }));
        // (What the box asks itself: no Return.)
        assert_eq!(asks[1]["keys"], json!({ "escape": "reject" }));
        assert!(asks[2]["keys"].is_null() && asks[3]["keys"].is_null());
        let of: Vec<&Value> = asks.iter().map(|ask| &ask["of"]).collect();
        assert_eq!(of, [&json!("1 of 4"), &json!("2 of 4"), &json!("3 of 4"), &json!("4 of 4")]);
        assert_eq!(asks[2]["questions"][1]["of"], "Question 2 of 2");
    }

    // The marks are part of the route's answer, as it's typed.
    #[test]
    fn a_marked_permission_is_the_routes_answer() {
        let mut asks = vec![json!({ "id": "per_1", "kind": "permission", "session": "ses_1", "title": "Allow?", "message": null, "command": null,
            "files": [], "resources": [], "choices": [
                { "answer": "once", "title": "Allow Once", "named": null, "placeholder": null, "help": null, "spoken": null },
                { "answer": "instead", "title": "Instead", "named": null, "placeholder": "Say", "help": null, "spoken": null },
            ] })];
        // (With another, of another kind: nothing is added to a card that it doesn't say.)
        asks.push(json!({ "id": "q_1", "kind": "other", "session": "ses_1", "title": "A form", "message": "Answer it there.", "dismiss": true }));
        super::marked(&mut asks);
        let typed = serde_json::from_value::<super::read::Status200>(json!({ "asks": asks }));
        assert!(typed.is_ok(), "{typed:?}: {asks:?}");
        assert!(asks[1].get("questions").is_none() && asks[1].get("keys").is_none());
        // Why some couldn't be read goes with those that could.
        let said = json!({ "asks": asks, "unreadable": "Couldn't read the vault's requests." });
        let typed = serde_json::from_value::<super::read::Status200>(said.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap()["unreadable"], said["unreadable"]);
    }

    #[test]
    fn one_ask_alone_says_nothing_of_where_it_is() {
        let mut asks = vec![json!({ "kind": "question", "questions": [{ "key": "a" }] })];
        super::marked(&mut asks);
        assert!(asks[0]["of"].is_null() && asks[0]["questions"][0]["of"].is_null());
    }
}
