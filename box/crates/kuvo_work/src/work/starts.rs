//! A lead on another computer starting a session here (PROTOCOL.md, "Peers", `call`,
//! `start_session`): started once. What it got to is kept with its call's claim, so one cut short
//! is finished from there when its call comes again, never made twice.

use std::sync::Arc;

use kuvo_engine::{RemoteLead, StartStep, StartSteps};
use kuvo_peers::{
    calls::{Answer, MailedCall, known_home, note_homes, plain},
    directory::ComputerKey,
};
use kuvo_store::messages::{Messages, done::{self, CALL}};
use kuvo_wire::keys::{decode_exact, encode};
use serde_json::{Map, Value, json};

use super::{Work, agent_tools::start::made_without_task, watch::tools::refusal_words};

/// What a start's call may ask for, as start_session takes it here.
const FIELDS: &[&str] = &[
    "task", "title", "project", "folder", "chat", "worktree", "model", "effort",
    "approval", "wake", "wait", "review", "item", "skills", "projectFrom",
];
const APPROVALS: &[&str] = &["askFirst", "acceptEdits", "auto", "fullAccess"];
const LIMITS: &[&str] = &["atOnce", "perDay", "depth", "tokensPerDay"];

/// What a start got to, kept with its call's claim: `begun`, `making` and `prompted`, as they come.
struct Steps {
    messages: Arc<Messages>,
    call: String,
}

impl Steps {
    async fn got(&self) -> std::io::Result<Value> {
        let call = self.call.clone();
        let row = self.messages.read(move |db| done::find(db, CALL, &call)).await?;
        Ok(row.and_then(|row| row.progress).unwrap_or_default())
    }

    async fn keep(&self, step: &'static str, value: Value) -> std::io::Result<()> {
        let call = self.call.clone();
        self.messages.change(move |db| {
            let mut got = done::find(db, CALL, &call)?.and_then(|row| row.progress).unwrap_or_else(|| json!({}));
            got[step] = value;
            done::progress(db, CALL, &call, &got)
        }).await
    }
}

impl StartSteps for Steps {
    fn making<'a>(&'a self, making: Value) -> StartStep<'a, std::io::Result<()>> {
        Box::pin(self.keep("making", making))
    }

    // (What fails to be kept here is only that its task arrived: it goes again under its own ID.)
    fn prompted<'a>(&'a self) -> StartStep<'a> {
        Box::pin(async move { drop(self.keep("prompted", json!(true)).await) })
    }
}

fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|rest| {
        (1..=60).contains(&rest.len()) && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn cut(value: &Value, most: usize) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(most)
        .collect()
}

/// `as.start` as it came, cleaned, for a call from `from`; none for one that isn't.
fn start_of(given: &Value, from: &str) -> Option<Value> {
    let approval = given["approval"]
        .as_str()
        .filter(|each| APPROVALS.contains(each))?;
    let held = given["held"].as_array().filter(|held| held.len() <= 300)?;
    let line = given["line"].as_array()?;
    let rule = |rule: &Value| -> Option<Value> {
        let text = |field: &str| rule[field].as_str();
        let effect = text("effect").filter(|effect| !effect.is_empty())?;
        // (Only what holds back: an allow or an ask a lead's computer can't bring.)
        (effect != "allow" && effect != "ask").then(|| {
            json!({ "action": cut(&rule["action"], 200), "resource": cut(&rule["resource"], 2000), "effect": cut(&rule["effect"], 40) })
        })
    };
    let held: Vec<Value> = held.iter().map(rule).collect::<Option<_>>()?;
    let line: Vec<&str> = line
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| session_id(id))
        .collect();
    if line.len() != given["line"].as_array()?.len() || line.is_empty() || line.len() > 20 {
        return None;
    }
    // (Its line ends with the lead itself.)
    if line.last() != Some(&from) {
        return None;
    }
    let model = &given["model"];
    let model = (model["providerID"].is_string() && model["id"].is_string()).then(|| {
        let mut shown =
            json!({ "providerID": cut(&model["providerID"], 120), "id": cut(&model["id"], 200) });
        if model["variant"].is_string() {
            shown["variant"] = json!(cut(&model["variant"], 60));
        }
        shown
    });
    let works = &given["works"];
    let bot = works["bot"].as_str().filter(|bot| {
        bot.strip_prefix("bot_").is_some_and(|rest| {
            (1..=60).contains(&rest.len()) && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    });
    let works = bot.filter(|_| works["name"].is_string()).map(|bot| {
        let name = plain(works["name"].as_str().unwrap_or_default(), 100);
        json!({ "bot": bot, "name": if name.is_empty() { "a bot".into() } else { name } })
    });
    let depth = given["depth"]
        .as_u64()
        .filter(|depth| *depth >= 1)
        .map_or(1, |depth| depth.min(50));
    let homes: Map<String, Value> = given["homes"]
        .as_object()
        .into_iter()
        .flatten()
        .take(20)
        .filter(|(session, key)| {
            session_id(session) && key.as_str().is_some_and(|key| key.len() <= 100)
        })
        .map(|(session, key)| (session.clone(), key.clone()))
        .collect();
    let limits: Map<String, Value> = LIMITS
        .iter()
        .filter_map(|name| {
            let value = given["limits"][name].as_u64().filter(|value| *value >= 1)?;
            Some(((*name).to_owned(), json!(value)))
        })
        .collect();
    let cap_lead = &given["capLead"];
    let cap_lead = cap_lead["account"].as_str().filter(|id| !id.is_empty() && id.len() <= 200)
        .and_then(|account| {
            let ids = cap_lead["conversations"].as_array()?;
            let ids: Vec<_> = ids.iter().take(20).filter_map(Value::as_str)
                .filter(|id| session_id(id) || id.strip_prefix("bot_").is_some_and(|s| !s.is_empty() && s.len() <= 60 && s.bytes().all(|b|b.is_ascii_alphanumeric()))).collect();
            (ids.first() == Some(&from)).then(|| json!({"account":account,"conversations":ids}))
        });
    Some(json!({
        "approval": approval, "held": held, "capLead":cap_lead,
        "model": model, "own": given["own"] == true && works.is_some(),
        "works": works, "depth": depth, "line": line, "homes": homes,
        "limits": if limits.is_empty() { Value::Null } else { Value::Object(limits) },
    }))
}

/// Who a start is from: the lead's conversation and name, the call's id, and its computer.
struct From<'a> {
    session: &'a str,
    name: &'a str,
    call: &'a str,
    computer: &'a str,
    key: &'a str,
}

/// The lead `from` is, as its computer sent it (`start`, cleaned by `start_of`).
fn remote_lead(start: &Value, from: From<'_>) -> RemoteLead {
    let line = start["line"].as_array().into_iter().flatten().filter_map(Value::as_str);
    RemoteLead {
        session: from.session.into(),
        name: from.name.into(),
        call: from.call.into(),
        computer: from.computer.into(),
        key: from.key.into(),
        approval: start["approval"].clone(),
        held: start["held"].as_array().cloned().unwrap_or_default(),
        model: Some(start["model"].clone()).filter(|model| model.is_object()),
        works: Some(start["works"].clone()).filter(|works| works.is_object()),
        own: start["own"] == true,
        depth: start["depth"].as_u64().unwrap_or(1),
        line: line.map(str::to_owned).collect(),
        limits: Some(start["limits"].clone()).filter(|limits| limits.is_object()),
        cap_lead: Some(start["capLead"].clone()).filter(Value::is_object),
    }
}

/// Whether a start's call is one: its `as.start` is there and whole, and its line ends with its lead.
pub fn start_call(call: &MailedCall) -> bool {
    let start = call.request.lead.start.as_ref();
    start
        .and_then(|start| start_of(start, &call.from))
        .is_some()
}

/// What a session started with less than it was asked for does on its own.
fn got_words(got: &str) -> &'static str {
    match got {
        "askFirst" => "It asks before it edits or runs commands.",
        "acceptEdits" => "It edits on its own, and asks before it runs commands.",
        // (No start gets Auto: it isn't offered in this version.)
        _ => "",
    }
}

/// How a start went, in the words the tool gives its agent.
pub fn started_words(started: &Value) -> String {
    let text = |field: &str| started[field].as_str().filter(|text| !text.is_empty());
    let name = text("title").map_or("a new session".to_owned(), |title| format!("\"{title}\""));
    let place = text("project")
        .map(|project| format!(" in {project}"))
        .unwrap_or_default();
    let what = text("picked").map_or(".".to_owned(), |picked| format!(": {picked}."));
    let model = text("model")
        .map(|model| format!(" {model}"))
        .unwrap_or_default();
    let got = text("got").map(|got| {
        let held = text("held")
            .map(|held| format!(" {held}"))
            .unwrap_or_default();
        format!(" {}{held}", got_words(got))
    });
    let wakes: Vec<&str> = started["wakes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    // (Its reports come by themselves, as its own instructions tell it: no word while it works.)
    const REPORT: &str = " You'll be woken with its report, whole, once for each request (this task, or a message you send it): when its turn ends, with a list of what is still running, and if something is, once more when that has ended";
    let hears = match wakes.as_slice() {
        [] => " Write to it with send_message; it can write back to you the same way.".to_owned(),
        [_, _] => format!("{REPORT}, and with what it asks as it asks. So don't check on it."),
        ["finished"] => format!("{REPORT}. So don't check on it."),
        _ => " You'll be woken when it asks for something, so don't check on it.".into(),
    };
    let warned = text("warning")
        .map(|warning| format!(" {warning}"))
        .unwrap_or_default();
    let session = text("session").unwrap_or_default();
    let working = if started["waits"] == true {
        format!(" Its task is waiting. {}", text("line").unwrap_or("Kuvo will send it when its limit resets."))
    } else {
        " It's on it now.".to_owned()
    };
    format!(
        "Started {name}{place} (address {session}){what}{model}{}{working}{hears}{warned}",
        got.unwrap_or_default()
    )
}

impl Work {
    /// The new session and this computer, from the start itself, not its reply wording.
    pub(super) fn started_session(&self, started: &Value) -> Option<kuvo_engine::StartedSession> {
        let here = self.peers.view().roster.local();
        Some(kuvo_engine::StartedSession {
            session: started["session"].as_str()?.to_owned(),
            title: started["startedTitle"].as_str().or_else(|| started["title"].as_str()).unwrap_or("New Session").to_owned(),
            computer: kuvo_engine::StartedComputer {
                id: here.id,
                name: here.name,
            },
            answer: None,
        })
    }

    /// A start's call from `sender` (checked who it's from, and that this computer takes work from
    /// your other computers, and claimed): done once, from the step it got to, and what it said.
    pub async fn take_start(
        &self,
        sender: ComputerKey,
        call: &MailedCall,
    ) -> std::io::Result<Answer> {
        let start = call.request.lead.start.as_ref().and_then(|start| start_of(start, &call.from));
        let start = start.ok_or_else(|| std::io::Error::other("That isn't a call."))?;
        let steps = Steps { messages: self.messages.clone(), call: call.id.as_str().to_owned() };
        let answer = match self.go_on_with_start(&steps, call).await? {
            Some(answer) => answer,
            None => self.start_for(sender, call, &start, &steps).await,
        };
        if !answer.refused {
            self.note_line_homes(&start);
        }
        Ok(answer)
    }

    /// A start cut short: the session it made, told its task if it wasn't. None where none was made.
    async fn go_on_with_start(&self, steps: &Steps, call: &MailedCall) -> std::io::Result<Option<Answer>> {
        let got = steps.got().await?;
        let engine = self.list.engine();
        let making = &got["making"];
        let Some(session) = making["session"].as_str() else {
            let engine = engine.bot_engine().ok_or_else(|| std::io::Error::other("The coding agents on this computer aren't ready yet."))?;
            let begun = got["begun"] == true;
            let made = engine.session_of_call(&steps.call, begun).await?;
            if made.is_none() && !begun {
                steps.keep("begun", json!(true)).await?;
            }
            return Ok(made.map(|header| {
                if call.request.args.get("task").and_then(Value::as_str).is_some_and(|task| !task.trim().is_empty()) {
                    return Answer::refused(made_without_task(&header));
                }
                self.started_answer(&json!({ "session": header["id"], "title": header["title"], "startedTitle": header["title"] }))
            }));
        };
        if got["prompted"] != true {
            let prompt = &making["prompt"];
            let (message, text) = (prompt["id"].as_str().unwrap_or_default(), prompt["text"].as_str().unwrap_or_default());
            kuvo_telemetry::origins::mark(session, kuvo_telemetry::catalog::StartedBy::Agent);
            if !engine.work_engine().agent_prompt(session, message, text).await {
                return Err(std::io::Error::other("The task didn't reach its conversation."));
            }
            steps.prompted().await;
        }
        Ok(Some(self.started_answer(&making["started"])))
    }

    fn started_answer(&self, started: &Value) -> Answer {
        Answer {
            text: started_words(started),
            refused: false,
            started_session: self.started_session(started),
            answered_session: None,
        }
    }

    async fn start_for(&self, sender: ComputerKey, call: &MailedCall, start: &Value, steps: &Steps) -> Answer {
        let key = encode(&sender);
        let view = self.peers.view();
        let computer = view.roster.member(&sender).map(|member| plain(&member.name, 100))
            .filter(|name| !name.is_empty()).unwrap_or_else(|| "another computer".into());
        let mut given: Map<String, Value> = FIELDS
            .iter()
            .filter_map(|field| Some(((*field).to_owned(), call.request.args.get(*field)?.clone())))
            .collect();
        // (A project of the computer that calls, only: never one it names on another's behalf.)
        if given.get("projectFrom").is_some_and(|from| from["from"].as_str() != Some(key.as_str())) {
            given.remove("projectFrom");
        }
        let from = From { session: &call.from, name: &call.request.lead.name, call: call.id.as_str(), computer: &computer, key: &key };
        match self.list.engine().start_for_lead(&given, &remote_lead(start, from), steps).await {
            Ok(started) => self.started_answer(&started),
            Err(refusal) => Answer::refused(refusal_words(refusal).await),
        }
    }

    /// The leader of a group chat on another computer (`invitation`'s host), which brings a new
    /// session in here; none for one that isn't said as a lead is.
    pub(crate) fn group_chat_lead(
        &self,
        invitation: &crate::group_chats::Invitation,
        lead: &crate::group_chats::StartLead,
    ) -> Option<RemoteLead> {
        let start = start_of(&lead.start, &lead.conversation)?;
        let key = &invitation.group_chat.host;
        let view = self.peers.view();
        let member = decode_exact::<32>(key).and_then(|key| view.roster.member(&key).cloned())?;
        self.note_line_homes(&start);
        let (name, computer) = (plain(&lead.name, 100), plain(&member.name, 100));
        Some(remote_lead(&start, From {
            session: &lead.conversation, name: &name, call: &invitation.operation, computer: &computer, key,
        }))
    }

    /// Word from the computer that called that the conversations above its lead live where it says,
    /// kept only for those this one has no word on yet, and only on computers it knows.
    fn note_line_homes(&self, start: &Value) {
        let run = self.home.join("run");
        let view = self.peers.view();
        let line = &start["line"];
        let homes = start["homes"].as_object().into_iter().flatten();
        for (session, key) in homes {
            let on_line = line
                .as_array()
                .is_some_and(|line| line.iter().any(|each| each == session));
            let Some(key): Option<ComputerKey> = key.as_str().and_then(decode_exact::<32>) else {
                continue;
            };
            if on_line && view.roster.member(&key).is_some() && known_home(&run, session).is_none()
            {
                let at = kuvo_store::now_ms();
                let _ = note_homes(&run, key, at, std::iter::once(session.as_str()));
            }
        }
    }
}

#[cfg(test)]
mod words_tests {
    use super::started_words;
    use serde_json::json;

    #[test]
    fn a_lead_is_told_when_its_session_reports() {
        let started = |wakes: serde_json::Value| {
            started_words(&json!({"title": "Parser", "session": "ses_1", "wakes": wakes}))
        };
        let report = " You'll be woken with its report, whole, once for each request (this task, or a message you send it): when its turn ends, with a list of what is still running, and if something is, once more when that has ended";
        assert_eq!(
            started(json!(["finished"])),
            format!("Started \"Parser\" (address ses_1). It's on it now.{report}. So don't check on it.")
        );
        assert_eq!(
            started(json!(["finished", "asks"])),
            format!("Started \"Parser\" (address ses_1). It's on it now.{report}, and with what it asks as it asks. So don't check on it.")
        );
        for wakes in [json!(["finished"]), json!(["finished", "asks"]), json!(["asks"]), json!([])] {
            let words = started(wakes);
            assert!(!words.contains("each time"), "{words}");
        }
    }
}
