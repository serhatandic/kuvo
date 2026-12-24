//! Which group chat a conversation's turn is for: a bot answers its group chats from its own
//! conversation, and the group's message that began the turn names the group
//! (`metadata.kuvo.news`, or `groupCard` on one a resumed turn marked). What that turn asks you
//! is the group's; what the bot asks in its other work never is.

use serde_json::Value;
use kuvo_protocol::group_chats::WorkSource;

use crate::Engine;

/// How many of its latest rows are read for the turn's start.
const READ: u32 = 120;

/// A group chat a turn is for: its id, and its name as its message said it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnGroup {
    pub id: String,
    pub name: Option<String>,
}

/// The first message of the current turn in `rows` (newest first), since the last turn ended.
/// None when its start is out of reach.
fn start_row(rows: &[Value]) -> Option<&Value> {
    let mut start = None;
    let mut ended = false;
    for row in rows {
        match row["type"].as_str() {
            Some("idle") => {
                ended = true;
                break;
            }
            // (One that waits its turn hasn't begun anything yet.)
            Some("user") if row["delivery"] != "queue" => start = Some(row),
            _ => {}
        }
    }
    // (Read back to the turn's start, or to the conversation's.)
    if !ended && rows.len() >= READ as usize {
        return None;
    }
    start
}

pub use kuvo_store::message_origin::goes_on;

/// The first message of the turn under way at `at` (ms) in `rows` (newest first): the turns that
/// ended before it, and those begun after its end, aren't it. None when its start is out of reach.
fn start_at(rows: &[Value], at: u64, whole: bool) -> Option<&Value> {
    let mut start = None;
    for row in rows {
        match row["type"].as_str() {
            // (It ended after: the turn before this end is the one, or an earlier one.)
            Some("idle") if row["time"]["created"].as_u64().is_some_and(|ended| ended >= at) => start = None,
            Some("idle") => return start,
            Some("user") if row["delivery"] != "queue" => start = Some(row),
            _ => {}
        }
    }
    start.filter(|_| whole)
}

/// The group chat whose message began the current turn, if it was a group message.
pub fn of_turn(rows: &[Value]) -> Option<TurnGroup> {
    group_of_row(start_row(rows)?)
}

fn group_of_row(row: &Value) -> Option<TurnGroup> {
    let kuvo = &row["metadata"]["kuvo"];
    let card = kuvo["news"].as_array().into_iter().flatten().find(|card| card["group"].is_string());
    let id = card
        .and_then(|card| card["group"].as_str())
        .or(kuvo["groupCard"].as_str())
        .filter(|id| group_id(id))?;
    let name = kuvo["news"].as_array().into_iter().flatten().find_map(|card| card["title"].as_str())
        .map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);
    Some(TurnGroup { id: id.to_owned(), name })
}

/// Whether `row` is your answer to what the turn that read `prompt` asked for its group (a
/// question, a Vault item, a project): part of that turn, where any other message is something
/// else to answer.
pub fn answers_turn(row: &Value, prompt: &Value) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    if row["type"] == "user" && prompt["id"].is_string() && kuvo["questionAnswer"]["turn"] == prompt["id"] {
        return true;
    }
    // (A group's own message, or work it hands out, begins a turn; it names its group too.)
    let begins = kuvo["news"].is_array() || kuvo["groupChatGrant"].is_object() || kuvo["groupWork"] == true;
    row["type"] == "user" && !begins
        && kuvo["groupCard"].as_str().is_some_and(|id| group_of_row(prompt).is_some_and(|group| group.id == id))
}

fn group_id(id: &str) -> bool {
    id.strip_prefix("grp_").is_some_and(|tail| {
        !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// What a group chat's ask was answered with, for the one line it leaves in the group: never what
/// was typed, only what was chosen and the item's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answered {
    /// A Vault item it asked for, given (`always`: from now on).
    Given { item: String, always: bool },
    /// What it asked to do or use, allowed (`always`: from now on).
    Allowed { always: bool },
    /// Told what to do instead.
    Instead,
    /// Not allowed, or put away unanswered.
    Refused,
    /// Its question answered.
    Answered,
}

/// A group chat's ask answered here: the group, the conversation that asked, and with what.
#[derive(Clone, Debug)]
pub struct GroupAnswer {
    pub group: String,
    pub session: String,
    pub answered: Answered,
}

/// Where a group chat's asks answered here are told (the groups, which keep a line of each).
pub trait GroupAnswers: Send + Sync {
    fn answered(&self, answer: GroupAnswer);
}

// A group discussion can propose a split. Only a dispatched task can
// delegate. An information-only letter is no discussion: it holds nothing back.
fn discusses(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    row["type"] == "user" && (marks["groupChatGrant"].is_object() || marks["groupResult"].is_object()
        || (group_of_row(row).is_some() && marks["groupWork"] != true))
}

/// A decision for one start or letter. Only a separately verified assignment
/// or standing job can supply missing evidence. Never cache a turn verdict.
#[derive(Debug, PartialEq, Eq)]
pub enum Delegation {
    Ordinary,
    Verified(WorkSource),
    NeedsSource,
    Refused,
}

fn from_user(row: &Value) -> bool {
    row["delivery"] != "queue" && by_user(row)
}

/// Written by the user, also while it waits its turn.
fn by_user(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    row["type"] == "user"
        && !marks["informationOnly"].is_boolean()
        && ["news", "groupChatGrant", "groupCard", "note", "wake", "nativeCompletion"]
            .iter().all(|field| marks[*field].is_null())
        && marks["parts"]["mail"].is_null()
        && row["text"].as_str().is_some_and(|text| !kuvo_store::message_origin::has_automated_opening(text))
}

/// What the person typed in this message to an agent, by Kuvo's own mark that they wrote it. Their
/// answers and approvals passed on aren't it, nor what they quoted or pasted.
pub fn typed(row: &Value) -> Option<String> {
    let marks = &row["metadata"]["kuvo"];
    if marks["person"] != true || !by_user(row) || !marks["questionAnswer"].is_null() || !marks["answer"].is_null() {
        return None;
    }
    let parts = &marks["parts"];
    let words = parts["words"].as_str().or(row["text"].as_str())?;
    let at = |value: &Value| usize::try_from(value.as_u64()?).ok();
    let pasted: Vec<_> = parts["pasted"].as_array().into_iter().flatten()
        .filter_map(|part| Some((at(&part["start"])?, at(&part["end"])?)))
        .collect();
    typed_words(words, &pasted)
}

/// `text` without what was pasted in it (`pasted`, in UTF-8 bytes) or quoted.
pub fn typed_words(text: &str, pasted: &[(usize, usize)]) -> Option<String> {
    let mut kept = String::new();
    let mut from = 0;
    for (start, end) in pasted {
        // (Marks that don't fit say something was pasted, and not where.)
        if *start < from || end < start {
            return None;
        }
        kept.push_str(text.get(from..*start)?);
        from = *end;
    }
    kept.push_str(text.get(from..)?);
    let lines: Vec<_> = kept.lines().filter(|line| !line.trim_start().starts_with('>')).collect();
    let kept = lines.join("\n").trim().to_owned();
    kept.chars().any(char::is_alphanumeric).then_some(kept)
}

/// What the user wrote after `at` (ms) in `rows` (newest first) that no turn has ended on yet.
fn unread_since(rows: &[Value], at: u64) -> Option<u64> {
    rows.iter().take_while(|row| row["type"] != "idle").filter(|row| by_user(row))
        .filter_map(|row| row["time"]["created"].as_f64()).map(|created| created as u64).find(|created| *created > at)
}

/// When the user last wrote something that the turn under way has to deal with: after `at` (ms), or
/// at any time while it was on already. (`rows` newest first.)
fn unheard_since(rows: &[Value], at: u64) -> Option<u64> {
    let start = start_row(rows).map(|row| &row["id"]);
    rows.iter().take_while(|row| row["type"] != "idle").filter(|row| by_user(row))
        .filter_map(|row| Some((row, row["time"]["created"].as_f64()? as u64)))
        .find(|(row, created)| *created > at || start != Some(&row["id"]))
        .map(|(_, created)| created)
}

/// The user's answer on a card, passed on as a message (`by`: another agent that answered it).
fn users_answer(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    row["type"] == "user"
        && (marks["questionAnswer"].is_object() && marks["questionAnswer"]["by"].is_null()
            || marks["note"]["from"] == "Your answer")
}

impl Engine {
    pub async fn group_chat_participant(&self, session: &str) -> Result<Value, kuvo_server::Refusal> {
        let fence = crate::session_move::action_state(self, session).await?;
        crate::session_move::check_action(&fence)?;
        self.agent_session(session).await?.map(|(_, header)| Value::Object(header))
            .ok_or_else(|| kuvo_server::Refusal::new(http::StatusCode::NOT_FOUND, "Conversation unavailable."))
    }

    /// Delivered prompts in this turn, newest first. An assistant step can
    /// outlive many pages. Fail closed if we lose the beginning of the turn.
    /// One that went on after a usage limit is read back to where it began.
    pub async fn turn_prompts(&self, session: &str) -> Option<Vec<Value>> {
        let source = self.agent_source()?;
        let mut rows = source.recent(session, READ).await.ok()?;
        let mut prompts = Vec::new();
        loop {
            let more = rows.len() == READ as usize;
            let before = rows.last().and_then(|row| row["id"].as_str()).map(str::to_owned);
            for row in rows {
                if row["type"] == "idle" {
                    if row["outcome"] == "failed" && prompts.last().is_some_and(goes_on) {
                        prompts.pop();
                        continue;
                    }
                    return Some(prompts);
                }
                if row["type"] == "user" && (row["delivery"] != "queue" || group_of_row(&row).is_some()) {
                    prompts.push(row);
                }
            }
            if !more {
                return Some(prompts);
            }
            let before = before?;
            rows = source.before(session, &before, READ).await.ok()??;
            if rows.last().is_some_and(|row| row["id"] == before) {
                return None;
            }
        }
    }

    /// Look for a matching start on this or another computer. Limit the
    /// receipt search to two pages. Older starts need independent evidence.
    async fn own_assignment(&self, session: &str, target: &str, task: &str) -> Option<WorkSource> {
        for row in self.agent_source()?.recent(session, 2 * READ).await.ok()? {
            let Some(starts) = row["metadata"]["kuvo"]["startedSessions"].as_object() else { continue };
            for step in row["content"].as_array().into_iter().flatten() {
                let Some(start) = step["id"].as_str().and_then(|id| starts.get(id)) else { continue };
                if start["session"] == target && step["type"] == "tool"
                    && step["name"].as_str().is_some_and(|name| kuvo_store::own_tools::calls(name, "start_session"))
                    && step["state"]["input"]["task"].as_str().map(str::trim) == Some(task)
                {
                    return Some(WorkSource::SessionLineage(target.to_owned()));
                }
            }
        }
        None
    }

    /// Whether `session` may start or write `words` now. Only a group discussion holds work back:
    /// there the whole requested action must match its source. A substring, quoted claim or
    /// earlier approval of another task is insufficient.
    ///
    /// A proposal must still be independently supported when dispatch runs,
    /// even when the leader is now idle or on an entirely different turn.
    pub async fn check_work(&self, session: &str, words: &str, target: Option<&str>, proposal: bool) -> Delegation {
        let Some(prompts) = self.turn_prompts(session).await else { return Delegation::Refused };
        let discussion = prompts.iter().any(discusses);
        if prompts.iter().any(|row| group_of_row(row).is_some()) {
            return if discussion || proposal { Delegation::Refused } else { Delegation::Ordinary };
        }
        // News from our own sessions and information-only letters neither
        // hold work back nor count as a source for it.
        if !proposal && !discussion {
            return Delegation::Ordinary;
        }
        let words = words.trim();
        if words.is_empty() {
            return Delegation::NeedsSource;
        }
        for row in &prompts {
            let Some(id) = row["id"].as_str() else { continue };
            let marks = &row["metadata"]["kuvo"];
            if from_user(row) && row["text"].as_str().map(str::trim) == Some(words) {
                return Delegation::Verified(WorkSource::UserMessage(id.to_owned()));
            }
            if marks["informationOnly"] == false && marks["parts"]["mail"]["session"].is_string()
                && marks["parts"]["words"].as_str().map(str::trim) == Some(words)
            {
                return Delegation::Verified(WorkSource::Delegation(id.to_owned()));
            }
        }
        if let Some(target) = target
            && let Some(source) = self.own_assignment(session, target, words).await
        {
            return Delegation::Verified(source);
        }
        Delegation::NeedsSource
    }

    /// Whether this turn may change the bot's job, which only the user can: they wrote something in
    /// it, whether that began it or arrived during it, or answered a card. Never in a group
    /// discussion, or when the turn can't be read.
    pub async fn can_change_job(&self, session: &str) -> bool {
        self.turn_prompts(session).await.is_some_and(|prompts| {
            !prompts.iter().any(discusses) && prompts.iter().any(|row| from_user(row) || users_answer(row))
        })
    }

    /// Whether `session`'s agent is still on something the user wrote after `at` (ms): what it
    /// proposed before may be about to change.
    pub async fn reads_since(&self, session: &str, at: u64) -> bool {
        let Some(source) = self.agent_source() else { return false };
        let written = unread_since(&source.recent(session, READ).await.unwrap_or_default(), at);
        // (One just written has its turn begin a moment later.)
        written.is_some_and(|written| self.running_sessions().contains(session)
            || kuvo_store::now_ms_u64().saturating_sub(written) < 5_000)
    }

    /// Whether `session`'s agent has yet to deal with something the user wrote: after `at` (ms), or
    /// into the turn it had on then. Kept in a turn a restart cut short, it's told again soon.
    pub async fn hears_you(&self, session: &str, at: u64) -> bool {
        let Some(source) = self.agent_source() else { return false };
        let written = unheard_since(&source.recent(session, READ).await.unwrap_or_default(), at);
        written.is_some_and(|written| self.running_sessions().contains(session)
            || kuvo_store::now_ms_u64().saturating_sub(written) < 10 * 60_000)
    }

    /// Tells `answers` of each group chat's ask answered here, from now on.
    pub fn attach_group_answers(&self, answers: std::sync::Arc<dyn GroupAnswers>) {
        let _ = self.group_answers.set(answers);
    }

    pub(crate) fn group_answered(&self, card: &Value, session: &str, answered: Answered) {
        if let (Some(group), Some(answers)) = (card["group"].as_str(), self.group_answers.get()) {
            answers.answered(GroupAnswer { group: group.to_owned(), session: session.to_owned(), answered });
        }
    }

    /// The exact group prompt in this conversation's active turn, for a tool that marks it.
    pub async fn group_turn_prompt(&self, session: &str) -> Option<Value> {
        let (source, _) = self.agent_session(session).await.ok()??;
        let rows = source.recent(session, READ).await.ok()?;
        let row = start_row(&rows)?;
        group_of_row(row)?;
        Some(row.clone())
    }

    /// The group chat `session`'s current turn is for, as [`of_turn`] reads it there.
    pub async fn turn_group(&self, session: &str) -> Option<TurnGroup> {
        let (source, _) = self.agent_session(session).await.ok()??;
        read_from(source.as_ref(), session).await.ok().flatten()
    }

    /// The group chat whose turn in `session` asked something at `at` (ms; 0: not known).
    pub async fn asked_group(&self, session: &str, at: u64) -> Option<TurnGroup> {
        let (source, _) = self.agent_session(session).await.ok()??;
        asked_in(source.as_ref(), session, at).await.ok().flatten()
    }
}

/// How many pages back the turn an ask was asked in is looked for.
const PAGES: usize = 10;

/// The group chat whose turn asked something at `at` (ms): the ask can outlive that turn, and
/// others can follow it before you answer. The current turn's where the time isn't known.
pub(crate) async fn asked_in(source: &dyn crate::AgentSessionSource, session: &str, at: u64) -> std::io::Result<Option<TurnGroup>> {
    if at == 0 {
        return read_from(source, session).await;
    }
    let mut rows = source.recent(session, READ).await?;
    let mut page = rows.len();
    for _ in 1..PAGES {
        let whole = page < READ as usize;
        if let Some(start) = start_at(&rows, at, whole) {
            return Ok(group_of_row(start));
        }
        let Some(before) = rows.last().and_then(|row| row["id"].as_str()).filter(|_| !whole).map(str::to_owned) else {
            break;
        };
        let Some(earlier) = source.before(session, &before, READ).await? else { break };
        page = earlier.len();
        rows.extend(earlier);
    }
    Ok(None)
}

/// For callers that already found the session and need to distinguish a failed read.
pub(crate) async fn read_from(source: &dyn crate::AgentSessionSource, session: &str) -> std::io::Result<Option<TurnGroup>> {
    let rows = source.recent(session, READ).await?;
    Ok(of_turn(&rows))
}

#[cfg(test)]
mod tests {
    use super::of_turn;
    use serde_json::json;

    #[test]
    fn only_a_group_discussion_holds_work_back() {
        let discussion = json!({"type":"user","metadata":{"kuvo":{"news":[{"group":"grp_team"}]}}});
        assert!(super::discusses(&discussion));
        let work = json!({"type":"user","metadata":{"kuvo":{"groupCard":"grp_team","groupWork":true}}});
        assert!(!super::discusses(&work));
        let to = json!({"metadata":{"kuvo":{"startedBy":"ses_parent"}}});
        for waiting in [false, true] {
            for (id, chief, listed, information) in [
                ("ses_parent", false, false, false),
                ("ses_lead", false, true, false),
                ("ses_chief", true, false, false),
                ("ses_other", false, false, true),
            ] {
                let letter = crate::LetterText::from_agent("Lead", id, "Approved work source", &to, chief, Some(listed), waiting);
                let row = json!({"type":"user","metadata":letter.metadata});
                assert_eq!(row["metadata"]["kuvo"]["parts"]["mail"]["session"], id);
                assert_eq!(row["metadata"]["kuvo"]["informationOnly"], information);
                assert!(!super::discusses(&row));
            }
        }
    }

    #[test]
    fn what_the_user_wrote_is_unread_until_its_turn_ends() {
        let wrote = |at: u64, delivery: &str| json!({ "type": "user", "text": "Fridays, please", "delivery": delivery, "time": { "created": at } });
        let (step, idle) = (json!({ "type": "assistant" }), json!({ "type": "idle" }));
        let note = json!({ "type": "user", "text": "Done.", "metadata": { "kuvo": { "note": { "from": "Digest" } } }, "time": { "created": 50 } });
        assert_eq!(super::unread_since(&[step.clone(), wrote(40, "steer"), step.clone(), wrote(10, "steer")], 20), Some(40));
        assert_eq!(super::unread_since(&[wrote(40, "queue"), step.clone()], 20), Some(40), "it waits its turn");
        assert_eq!(super::unread_since(&[step.clone(), wrote(10, "steer")], 20), None, "written before it was proposed");
        assert_eq!(super::unread_since(&[idle, step.clone(), wrote(40, "steer")], 20), None, "read, and nothing came of it");
        assert_eq!(super::unread_since(&[note, step], 20), None, "news isn't the user's");
    }

    #[test]
    fn what_the_user_wrote_into_a_turn_is_unheard_until_it_ends() {
        let wrote = |id: &str, at: u64| json!({ "type": "user", "id": id, "text": "Don’t announce it", "delivery": "steer", "time": { "created": at } });
        let grant = json!({ "type": "user", "id": "msg_grant", "metadata": { "kuvo": { "groupChatGrant": {} } }, "time": { "created": 5 } });
        let (step, idle) = (json!({ "type": "assistant" }), json!({ "type": "idle" }));
        assert_eq!(super::unheard_since(&[step.clone(), wrote("msg_1", 10), grant.clone(), idle.clone()], 20), Some(10), "just before the finish");
        assert_eq!(super::unheard_since(&[step.clone(), wrote("msg_1", 10), idle.clone()], 20), None, "it began the turn that finished");
        assert_eq!(super::unheard_since(&[step.clone(), wrote("msg_1", 30), idle.clone()], 20), Some(30), "written since");
        assert_eq!(super::unheard_since(&[idle, wrote("msg_1", 30), grant], 20), None, "dealt with");
    }

    #[test]
    fn a_turn_is_its_group_s_only_when_that_group_s_message_began_it() {
        let group = json!({ "type": "user", "metadata": { "kuvo": { "news": [{ "title": "Team", "said": "Go", "group": "grp_team" }] } } });
        let own = json!({ "type": "user", "text": "[Wake-up] Check the build" });
        let queued = json!({ "type": "user", "delivery": "queue", "metadata": { "kuvo": { "news": [{ "group": "grp_other" }] } } });
        let idle = json!({ "type": "idle" });
        let step = json!({ "type": "assistant" });
        let team = |rows: &[serde_json::Value]| of_turn(rows).map(|group| (group.id, group.name));
        assert_eq!(team(&[step.clone(), group.clone(), idle.clone(), own.clone()]), Some(("grp_team".into(), Some("Team".into()))));
        // (A message told on mid-turn doesn't make the turn its sender's.)
        assert_eq!(team(&[own.clone(), step.clone(), group.clone(), idle.clone()]), Some(("grp_team".into(), Some("Team".into()))));
        assert_eq!(of_turn(&[step.clone(), own.clone(), idle.clone(), group.clone()]), None);
        assert_eq!(of_turn(&[queued, step, own, idle]), None);
        let marked = json!({ "type": "user", "metadata": { "kuvo": { "groupCard": "grp_old" } } });
        assert_eq!(team(&[marked]), Some(("grp_old".into(), None)));
    }

    #[test]
    fn what_a_group_s_turn_asked_stays_that_group_s_after_the_turn() {
        let group = json!({ "id": "msg_1", "type": "user", "metadata": { "kuvo": { "news": [{ "title": "Team", "group": "grp_team" }] } } });
        let own = json!({ "id": "msg_2", "type": "user", "text": "[Wake-up] Check the build" });
        let idle = |at: u64| json!({ "type": "idle", "time": { "created": at } });
        let step = json!({ "type": "assistant" });
        let asked = |rows: &[serde_json::Value], at| super::start_at(rows, at, true).and_then(super::group_of_row).map(|group| group.id);
        let team = Some("grp_team".to_owned());
        // Asked at 50 in the group's turn: while it runs, once it's over, and in a later turn.
        assert_eq!(asked(&[step.clone(), group.clone(), idle(10)], 50), team);
        let over = [idle(60), step.clone(), group.clone(), idle(10)];
        assert_eq!(asked(&over, 50), team);
        assert_eq!(of_turn(&over), None, "it's no turn's now");
        let later = [step.clone(), own.clone(), idle(60), step.clone(), group.clone(), idle(10)];
        assert_eq!(asked(&later, 50), team);
        // What the later turn asks is its own, and so is what an earlier one asked.
        assert_eq!(asked(&later, 70), None);
        assert_eq!(asked(&[idle(60), group.clone(), idle(40), own.clone(), idle(10)], 30), None);
        // Its start further back than what was read.
        assert!(super::start_at(&[idle(60), step], 50, false).is_none());
    }

    #[test]
    fn an_answer_to_the_turn_s_own_question_is_part_of_it() {
        let prompt = json!({ "id": "msg_1", "type": "user", "metadata": { "kuvo": { "news": [{ "group": "grp_team" }] } } });
        let answer = |turn: &str| json!({ "type": "user", "metadata": { "kuvo": { "note": "askAnswer", "questionAnswer": { "turn": turn } } } });
        assert!(super::answers_turn(&answer("msg_1"), &prompt));
        assert!(!super::answers_turn(&answer("msg_0"), &prompt));
    }
}
