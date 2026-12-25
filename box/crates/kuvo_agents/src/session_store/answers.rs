//! Read-only conversation projection. Delivery, replay, copying and rollback all
//! use the original rows. The question and its answer can be on different pages.
use super::{MessageOrder, MessagePage, SessionStore, TRANSCRIPT, read_header};
use crate::live_asks::AskKey;
use kuvo_store::sqlite;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

impl SessionStore {
    /// The same page and cursor as message_page, with answered questions shown once.
    pub async fn conversation_page(
        &self,
        id: &str,
        after: Option<String>,
        limit: u32,
        order: MessageOrder,
    ) -> io::Result<Option<MessagePage>> {
        let Some(mut page) = self.message_page(id, after, limit, order).await? else {
            return Ok(None);
        };
        if !page.messages.iter().any(candidate) {
            return Ok(Some(page));
        }
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let session = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let answers = answers(&folder, &session)?;
            for row in &mut page.messages {
                show(row, &session, &answers);
            }
            Ok(Some(page))
        })
        .await?
    }
}

/// What an answer of the person's can be changed to: its question, what's picked now, and the
/// choices it had.
pub(crate) struct Changeable {
    pub question: String,
    pub answer: String,
    pub choice: Value,
}

impl SessionStore {
    /// The person's answer at `message`, where it can still be changed: to a question with one
    /// choice, and the last one they gave.
    pub(crate) async fn changeable(&self, session: &str, message: &str) -> io::Result<Changeable> {
        let folder = self.folder(session).ok_or(io::ErrorKind::NotFound)?;
        let (session, message) = (session.to_owned(), message.to_owned());
        tokio::task::spawn_blocking(move || {
            let answer = answers(&folder, &session)?
                .into_iter()
                .find(|answer| answer.message == message)
                .ok_or(io::ErrorKind::NotFound)?;
            if answer.changed {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "You changed that answer already."));
            }
            let yours = answer.yours.ok_or(io::ErrorKind::NotFound)?;
            let choice = yours.choice.ok_or(io::ErrorKind::NotFound)?;
            let (question, answer) = yours.said.into_iter().next().ok_or(io::ErrorKind::NotFound)?;
            Ok(Changeable { question, answer, choice })
        })
        .await?
    }
}

pub(super) fn candidate(row: &Value) -> bool {
    matches!(row["metadata"]["kuvo"]["note"].as_str(), Some("askAnswer" | "askDismissed"))
        || row["content"].as_array().is_some_and(|parts| {
            parts.iter().any(|part| {
                part["questionID"].is_string()
                    || question_tool(part)
                    || part["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("\n\n- "))
            })
        })
}

fn question_tool(part: &Value) -> bool {
    part["type"] == "tool"
        && matches!(
            part["name"].as_str(),
            Some(
                "question"
                    | "request_user_input"
                    | "request_user_input_async"
                    | "ask_user_question"
            )
        )
}

pub(super) struct Answer {
    message: String,
    turn: Option<String>,
    id: Option<String>,
    call: Option<String>,
    cards: Vec<Value>,
    legacy: bool,
    /// What the person said, where it's theirs.
    yours: Option<Yours>,
    /// The answer this one changes, and whether a later one changed it.
    changes: Option<String>,
    changed: bool,
    /// Put away unanswered.
    skipped: bool,
}

struct Yours {
    /// Each question with its answer.
    said: Vec<(String, String)>,
    /// A question with one choice: what it offered, and what's picked.
    choice: Option<Value>,
}

impl Answer {
    /// What was asked, in a line where it was asked.
    fn asked(&self) -> Option<String> {
        let first = self.cards.first()?["title"].as_str()?;
        Some(match self.cards.len() {
            1 => format!("Asked: {first}"),
            many => format!("Asked: {first} and {} more", many - 1),
        })
    }
}

/// The person's answer as their message: what they were asked, what they said, and the question as
/// a card again where they can still change it.
fn as_said(session: &str, answer: &Answer, yours: &Yours) -> Value {
    let (title, words) = match yours.said.as_slice() {
        [(question, said)] => (question.clone(), said.clone()),
        several => ("Your answers".to_owned(), several.iter().map(|(question, said)| format!("{question}\n{said}")).collect::<Vec<_>>().join("\n\n")),
    };
    let mut shown = json!({
        "title": if answer.changes.is_some() { format!("Changed: {title}") } else { title.clone() },
        "words": words,
    });
    if let (Some(choice), false) = (&yours.choice, answer.changed) {
        let mut asked = choice.clone();
        asked["title"] = Value::Null;
        asked["question"] = json!(title);
        asked["multiple"] = false.into();
        asked["required"] = true.into();
        shown["change"] = json!({
            "id": answer.message, "session": session, "title": title, "posted": true, "questions": [asked],
            "shown": {"title": title, "line": format!("You answered: {words}"), "about": "question", "waits": false, "no": "Cancel", "yes": "Change"},
        });
    }
    shown
}

fn card(question: &str, reply: Option<(&str, &str)>) -> Value {
    let said = reply
        .map(|(by, answer)| format!("{by} · {answer}"))
        .unwrap_or_default();
    json!({"title": question, "status": "Answered", "said": said})
}

pub(super) fn answers(folder: &Path, session: &str) -> io::Result<Vec<Answer>> {
    let path = folder.join(TRANSCRIPT);
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    // The message_id index keeps this independent of the size of tool outputs
    // and of how many steps ran while the question was open.
    let db = sqlite::open_agent_index(&path, Duration::from_secs(1)).map_err(io::Error::other)?;
    let mut query = db
        .prepare("SELECT body FROM message WHERE id GLOB 'msg_ask_*'")
        .map_err(io::Error::other)?;
    let rows = query
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(io::Error::other)?;
    let mut found = Vec::new();
    let mut audit = None;
    let mut times = None;
    for row in rows {
        let row: Value = serde_json::from_str(&row.map_err(io::Error::other)?)?;
        let kuvo = &row["metadata"]["kuvo"];
        let skipped = kuvo["note"] == "askDismissed" && kuvo["questionSkipped"].is_object();
        if row["type"] != "user" || (kuvo["note"] != "askAnswer" && !skipped) || kuvo["steerPending"] == true {
            continue;
        }
        let Some(message) = row["id"].as_str() else {
            continue;
        };
        if let Some(details) = kuvo.get(if skipped { "questionSkipped" } else { "questionAnswer" }) {
            let by = match &details["by"] {
                Value::Null if details.get("by").is_some() => Some("You"),
                name => name.as_str().filter(|name| !name.is_empty()),
            };
            let cards = details["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|field| {
                    Some(card(
                        field["question"].as_str()?,
                        by.zip(field["answer"].as_str()),
                    ))
                })
                .collect();
            let owned = |key: &str| details[key].as_str().map(str::to_owned);
            let yours = (by == Some("You") && !skipped).then(|| Yours {
                said: details["fields"].as_array().into_iter().flatten().filter_map(|field| {
                    Some((field["question"].as_str()?.to_owned(), field["answer"].as_str()?.to_owned()))
                }).collect(),
                choice: details.get("choice").filter(|choice| choice.is_object()).cloned(),
            }).filter(|yours| !yours.said.is_empty());
            found.push(Answer {
                message: message.into(),
                turn: owned("turn"),
                id: owned("id"),
                call: owned("call"),
                cards,
                legacy: false,
                yours,
                changes: owned("changes"),
                changed: false,
                skipped,
            });
        } else {
            if audit.is_none() {
                let header = read_header(folder, session)?
                    .map(|h| Value::Object(h.into_fields()))
                    .unwrap_or_default();
                audit = Some(header["metadata"]["kuvo"]["answers"].clone());
            }
            if let Some(mut answer) =
                legacy(session, message, &row["text"], audit.as_ref().unwrap())
            {
                if answer.turn.is_none() {
                    // An older user's answer has no lead entry. The original ask times
                    // can still prove its ID, never who answered it.
                    let times = times.get_or_insert_with(|| {
                        kuvo_store::files::read_json::<Value>(&folder.join("ask-times.json"))
                            .ok()
                            .flatten()
                            .unwrap_or_default()
                    });
                    if let Some(key) = times
                        .as_object()
                        .into_iter()
                        .flat_map(|map| map.keys())
                        .find_map(|ask| matching_key(session, ask, message))
                    {
                        answer.turn = Some(key.turn);
                        answer.id = Some(key.id);
                    }
                }
                found.push(answer);
            }
        }
    }
    let changed: std::collections::HashSet<_> = found.iter().filter_map(|answer| answer.changes.clone()).collect();
    for answer in &mut found {
        answer.changed = changed.contains(&answer.message);
    }
    Ok(found)
}

fn matching_key(session: &str, ask: &str, message: &str) -> Option<AskKey> {
    let (turn, id) = ask.strip_prefix("frm_")?.split_once('_')?;
    let decode = |s: &str| String::from_utf8(hex::decode(s).ok()?).ok();
    let key = AskKey {
        session: session.into(),
        turn: decode(turn)?,
        id: decode(id)?,
    };
    (key.posted_message() == message).then_some(key)
}

// Earlier transcripts have a flat delivery note, also used for dismissals.
// A lead's decision proves authorship only for the exact turn-scoped message ID.
// Its reason includes a second, independent copy of the submitted answer.
fn legacy(session: &str, message: &str, text: &Value, audit: &Value) -> Option<Answer> {
    let text = text.as_str()?;
    let mut result = Answer {
        message: message.into(),
        turn: None,
        id: None,
        call: None,
        cards: vec![],
        legacy: true,
        yours: None,
        changes: None,
        changed: false,
        skipped: false,
    };
    for entry in audit
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["decision"] == "answer")
    {
        let Some(key) = entry["ask"]
            .as_str()
            .and_then(|ask| matching_key(session, ask, message))
        else {
            continue;
        };
        result.turn = Some(key.turn);
        result.id = Some(key.id);
        if let (Some(by), Some(reason)) = (entry["by"]["name"].as_str(), entry["reason"].as_str()) {
            // A multi-part Codex question used one "Question" header per field.
            // Require both old serializers to agree on the complete set of answers.
            if let Some(pairs) = text
                .split("\n\n")
                .map(|pair| pair.split_once('\n'))
                .collect::<Option<Vec<_>>>()
                && pairs.len() > 1
                && let joined = pairs
                    .iter()
                    .map(|(_, answer)| format!("Question: {answer}"))
                    .collect::<Vec<_>>()
                    .join("; ")
                && reason
                    .strip_prefix(&joined)
                    .is_some_and(|rest| rest.starts_with(" (") && rest.ends_with(')'))
            {
                result.cards = pairs
                    .into_iter()
                    .map(|(q, a)| card(q, Some((by, a))))
                    .collect();
                return Some(result);
            }
            let mut matches = text.match_indices('\n').filter_map(|(at, _)| {
                let answer = &text[at + 1..];
                (!answer.is_empty() && reason.strip_prefix(answer)?.starts_with(" ("))
                    .then_some((&text[..at], answer))
            });
            if let (Some((question, answer)), None) = (matches.next(), matches.next()) {
                result.cards.push(card(question, Some((by, answer))));
                return Some(result);
            }
        }
        break;
    }
    // No proven author or field boundaries. Never infer "You" from an absent audit entry.
    let (question, _) = text.split_once('\n')?;
    result.cards.push(card(question, None));
    Some(result)
}

pub(super) fn show(row: &mut Value, session: &str, answers: &[Answer]) {
    if row["type"] == "user" {
        if let Some(answer) = answers.iter().find(|answer| row["id"] == answer.message) {
            let kuvo = &mut row["metadata"]["kuvo"];
            if answer.skipped {
                // (A record of a card, as every other one turned down leaves.)
                kuvo["proposal"] = json!({"id": answer.message, "kind": "question",
                    "title": match answer.cards.as_slice() {
                        [only] => only["title"].clone(),
                        many => json!(format!("{} questions", many.len())),
                    },
                    "changes": [], "words": "Skipped"});
                return;
            }
            // (For apps that don't draw it as the person's own words yet.)
            kuvo["news"] = json!(answer.cards);
            if let Some(yours) = &answer.yours {
                kuvo["yourAnswer"] = as_said(session, answer, yours);
            }
        }
        return;
    }
    if row["type"] != "assistant" {
        return;
    }
    let Some(turn) = row["id"]
        .as_str()
        .and_then(|s| s.strip_prefix("msg_"))
        .and_then(|s| s.rsplit_once('_'))
        .map(|(turn, _)| turn.to_owned())
    else {
        return;
    };
    let Some(parts) = row["content"].as_array_mut() else {
        return;
    };
    let mut asked = Vec::new();
    let mut lands = |answer: &Answer| {
        if let Some(line) = answer.asked()
            && !asked.iter().any(|each: &Value| each["answer"] == answer.message)
        {
            asked.push(json!({"line": line, "answer": answer.message}));
        }
    };
    parts.retain_mut(|part| {
        for answer in answers {
            if answer.turn.as_ref() != Some(&turn) {
                continue;
            }
            if question_tool(part) && answer.call.as_ref().is_some_and(|call| part["id"] == *call) {
                lands(answer);
                return false;
            }
            if part["type"] != "text" {
                continue;
            }
            if let Some(id) = part["questionID"].as_str() {
                if answer.id.as_deref() == Some(id)
                    && let Some(start) = part["questionStart"].as_u64()
                    && let Some(prefix) =
                        part["text"].as_str().and_then(|s| s.get(..start as usize))
                {
                    lands(answer);
                    if prefix.trim().is_empty() {
                        return false;
                    }
                    part["text"] = json!(prefix.trim_end());
                    return true;
                }
            } else if answer.legacy
                && let Some(text) = part["text"].as_str()
                && legacy_copy(text, &answer.cards)
            {
                lands(answer);
                return false;
            }
        }
        true
    });
    // (Where it was asked keeps one line, which shows the answer.)
    if !asked.is_empty() {
        row["metadata"]["kuvo"]["asked"] = json!(asked);
    }
}

// The old adapter appended an exact second copy, including all the options.
// Don't strip arbitrary lists or an agent's other writing that merely mentions a question.
fn legacy_copy(text: &str, cards: &[Value]) -> bool {
    let Some((first, second)) = text.trim().rsplit_once("\n\n- ") else {
        return false;
    };
    let blocks: Vec<_> = first.split("\n\n").collect();
    if cards.len() != blocks.len() {
        return false;
    }
    let compact: Option<Vec<_>> = blocks
        .into_iter()
        .zip(cards)
        .map(|(block, card)| {
            let question = card["title"].as_str()?;
            if block == question {
                return Some(question.to_owned());
            }
            let options = block.strip_prefix(question)?.strip_prefix("\n- ")?;
            Some(format!("{question} ({})", options.replace("\n- ", " / ")))
        })
        .collect();
    compact.is_some_and(|lines| lines.join("\n- ") == second)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Old messages and a lead’s audit list as stored before questions carried IDs.
    // Two questions with the same title, answered differently on separate pages.
    #[tokio::test]
    async fn an_old_answer_needs_its_own_receipt_and_reading_never_changes_history() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_old";
        let key = |turn: &str| AskKey {
            session: session.into(),
            turn: turn.into(),
            id: "codex-question-one".into(),
        };
        let first = key("a");
        let second = key("b");
        let header = json!({"id":session,"metadata":{"kuvo":{"answers":[
            {"ask": first.client_id(true),"decision":"answer","by":{"name":"Mira"},"reason":"Large (fits)"},
            {"ask": key("c").client_id(true),"decision":"answer","by":{"name":"Someone else"},"reason":"Small (fits)"},
            {"ask": key("d").client_id(true),"decision":"answer","by":{"name":"Mira"},"reason":"Question: Small; Question: Blue (chosen)"}
        ]}}});
        store
            .create(header.as_object().unwrap().clone())
            .await
            .unwrap();
        std::fs::write(
            home.path().join(session).join("ask-times.json"),
            json!({(second.client_id(true)): 1}).to_string(),
        )
        .unwrap();
        let question = |turn: &str| {
            json!({"id":format!("msg_{turn}_1"),"type":"assistant","content":[
                {"type":"text","text":"Which size?\n- Small\n- Large\n\n- Which size? (Small / Large)"}
            ]})
        };
        let reply = |key: &AskKey, value: &str| {
            json!({"type":"user","id":key.posted_message(),
            "text":format!("Which size?\n{value}"),"metadata":{"kuvo":{"note":"askAnswer"}}})
        };
        let rows = vec![
            question("a"),
            reply(&first, "Large"),
            question("b"),
            reply(&second, "Small"),
            question("pending"),
            json!({"id":"msg_d_1","type":"assistant","content":[
                {"type":"text","text":"Which size?\n- Small\n- Large\n\nWhich colour?\n- Blue\n- Green\n\n- Which size? (Small / Large)\n- Which colour? (Blue / Green)"}
            ]}),
            reply(&key("d"), "Small\n\nWhich colour?\nBlue"),
        ];
        store.write_messages(session, rows.clone()).await.unwrap();
        let mut shown = Vec::new();
        for i in 0..rows.len() {
            let after = i
                .checked_sub(1)
                .map(|n| rows[n]["id"].as_str().unwrap().to_owned());
            let page = store
                .conversation_page(session, after, 1, MessageOrder::OldestFirst)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(page.more, i + 1 < rows.len());
            shown.extend(page.messages);
        }
        for at in [0, 2] {
            assert_eq!(shown[at]["content"], json!([]));
            let news = &shown[at + 1]["metadata"]["kuvo"]["news"];
            assert_eq!(news.as_array().unwrap().len(), 1);
            assert_eq!(news[0]["title"], "Which size?");
        }
        assert_eq!(shown[4], rows[4]);
        assert_eq!(shown[5]["content"], json!([]));
        let multiple = shown[6]["metadata"]["kuvo"]["news"].as_array().unwrap();
        assert_eq!(multiple.len(), 2);
        assert!(multiple[0]["said"].as_str().unwrap().contains("Small"));
        assert_eq!(multiple[1]["title"], "Which colour?");
        assert!(multiple[1]["said"].as_str().unwrap().contains("Blue"));
        let said = shown[1]["metadata"]["kuvo"]["news"][0]["said"]
            .as_str()
            .unwrap();
        assert!(said.contains("Large") && said.contains("Mira"));
        assert_eq!(shown[3]["metadata"]["kuvo"]["news"][0]["said"], "");
        assert_eq!(
            store
                .message_page(session, None, 20, MessageOrder::OldestFirst)
                .await
                .unwrap()
                .unwrap()
                .messages,
            rows
        );
    }

    #[tokio::test]
    async fn answered_question_pages_pair_by_turn_and_call_even_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let session = "ses_multiple";
        let store = SessionStore::new(home.path().to_owned());
        store
            .create(json!({"id":session}).as_object().unwrap().clone())
            .await
            .unwrap();
        let ask = |turn: &str| {
            json!({"type":"assistant","id":format!("msg_{turn}_1"),"content":[
                {"type":"text","text":"Intro. Size?\n- S\n- L","questionID":"q","questionStart":7},
                {"type":"tool","id":"one","name":"question","state":{"status":"completed"}},
                {"type":"tool","id":"two","name":"question","state":{"status":"completed"}}
            ]})
        };
        let answer = |id: &str, call: Option<&str>| {
            let key = AskKey {
                session: session.into(),
                turn: "first".into(),
                id: id.into(),
            };
            json!({"type":"user","id":key.posted_message(),"text":"Size?\nS\n\nColour?\nBlue","metadata":{"kuvo":{
                "note":"askAnswer","questionAnswer":{"turn":"first","id":id,"call":call,"by":"Mira",
                    "fields":[{"question":"Size?","answer":"S"},{"question":"Colour?","answer":"Blue"}]}
            }}})
        };
        let rows = vec![
            ask("first"),
            ask("next"),
            answer("q", None),
            answer("tool", Some("one")),
        ];
        store.write_messages(session, rows.clone()).await.unwrap();
        let reopened = SessionStore::new(home.path().to_owned());
        let page = reopened
            .conversation_page(session, None, 2, MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.messages[0]["content"].as_array().unwrap().len(), 2);
        assert_eq!(page.messages[0]["content"][0]["text"], "Intro.");
        assert_eq!(page.messages[0]["content"][1]["id"], "two");
        assert_eq!(page.messages[1], rows[1]);
        let page = reopened
            .conversation_page(session, None, 2, MessageOrder::NewestFirst)
            .await
            .unwrap()
            .unwrap();
        for row in page.messages {
            let cards = &row["metadata"]["kuvo"]["news"];
            assert_eq!(cards.as_array().unwrap().len(), 2);
            assert_eq!(cards[0]["title"], "Size?");
            assert!(cards[0]["said"].as_str().unwrap().ends_with("S"));
            assert_eq!(cards[1]["title"], "Colour?");
            assert!(cards[1]["said"].as_str().unwrap().contains("Blue"));
        }
    }
}
