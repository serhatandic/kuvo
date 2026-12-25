//! What a lead does to a session it started once it's there: another model for it (switch_model),
//! and its paused queue set going (resume_session). As stop_session and compact_session, every box
//! answers them alike, for one of its own conversations and for a lead on another computer.

use kuvo_engine::{AfterSwitch, BotEngine, FirstWaiting, LedQueue, Resumed, SwitchWaits};
use serde_json::{Map, Value};

use super::tools::{Said, context_of, refusal_words, refused, said, title_of};
use crate::work::Work;

impl Work {
    /// switch_model: one of `lead`'s sessions put on another model, effort or account. At work, it
    /// finishes the step it's at and goes on there by itself. `by`: the lead's name, as the session shows who
    /// switched it; `place`: this computer.
    pub async fn switch_model_tool(&self, engine: &BotEngine, lead: &str, by: &str, place: &str, args: &Map<String, Value>) -> Said {
        let session = args.get("session").and_then(Value::as_str);
        let data = match self.one_of_mine(engine, lead, session, "switch").await {
            Ok(data) => data,
            Err(said) => return said,
        };
        let (id, title) = (data["id"].as_str().unwrap_or_default(), title_of(&data));
        let given = |field: &str| args.get(field).filter(|value| !value.is_null() && *value != "");
        let (model, effort) = (given("model"), given("effort"));
        if model.is_none() && effort.is_none() {
            return refused("Say which model (model), as provider/model from list_models, or which effort (effort).");
        }
        let here = self.list.engine();
        let current = &data["model"];
        let new = match here.pick_for_session(current, model, effort, place).await {
            Ok(picked) => picked,
            Err(why) => return refused(format!("\"{title}\" stays on its model. {why}")),
        };
        let old = here.named_model(current).await;
        if new.model == old.model {
            return said(format!("\"{title}\" is already on {}: nothing changed.", new.named));
        }
        let used = context_of(engine, id).await.and_then(|context| context["used"].as_u64()).filter(|used| *used > 0);
        let line = format!("{by} switched to {}", here.switched_to(current, &new).await);
        let after = match engine.switch_model(id, &new.model, line).await {
            Ok(after) => after,
            Err(error) => return refused(format!("Couldn't switch \"{title}\": {}", error.0)),
        };
        self.work_changed(&data, None);
        let goes = match after {
            AfterSwitch::WentOn => "It was waiting at a usage limit, so it went on right away on the new model.".to_owned(),
            AfterSwitch::NotSent(why) => format!("It was waiting at a usage limit, and couldn't be set going yet: {why} list_sessions says how it stands."),
            AfterSwitch::StillWaits => "It still waits where its usage limit stopped it: list_sessions says how it stands.".to_owned(),
            AfterSwitch::Working(waits) => goes_on(waits),
            AfterSwitch::AtRest => match engine.led_queue(id).await {
                Ok(LedQueue::Paused(_)) => "It isn't started by this. Its queue is paused: resume_session lets what waits there go.".to_owned(),
                Ok(LedQueue::UsersPause) => "It isn't started by this. It's held for the user, so it goes on once they resume it.".to_owned(),
                _ => "It isn't started by this: send_message does that.".to_owned(),
            },
        };
        said(format!("Switched \"{title}\" from {} to {}. {goes} {}", old.named, new.named, reads_again(current, &new.model, used)))
    }

    /// resume_session: what waits in the paused queue of one of `lead`'s sessions goes, in order.
    /// Not where the person paused it, nor past a usage limit.
    pub async fn resume_session_tool(&self, engine: &BotEngine, lead: &str, args: &Map<String, Value>) -> Said {
        let session = args.get("session").and_then(Value::as_str);
        let data = match self.one_of_mine(engine, lead, session, "resume").await {
            Ok(data) => data,
            Err(said) => return said,
        };
        let (id, title) = (data["id"].as_str().unwrap_or_default(), title_of(&data));
        // (Set going by its lead: what waits there first may be the box's own word, which begins no
        // turn in a session that's still stopped.)
        let stopped = self.kept().stopped().await.contains_key(id);
        if matches!(engine.led_queue(id).await, Ok(LedQueue::Paused(_))) {
            self.kept().forget_stopped(id).await;
        }
        let resumed = engine.resume_led(id).await;
        if stopped && !matches!(resumed, Ok(LedQueue::Resumed(Resumed { waited: 1.., .. }))) {
            self.kept().note_stopped(id).await;
        }
        let was = match resumed {
            Ok(was) => was,
            Err(refusal) => return refused(format!("Couldn't resume \"{title}\": {}", refusal_words(refusal).await)),
        };
        match was {
            LedQueue::Open => said(format!("\"{title}\" isn't paused, so nothing changed: send_message reaches it as usual.")),
            LedQueue::UsersPause => refused(format!("\"{title}\" is held for the user, so only they can resume it. Ask them if it should go on.")),
            LedQueue::Limit(why) => refused(format!("\"{title}\" isn't paused: it waits at a usage limit. {why} switch_model can move it to another model or account.")),
            LedQueue::ForUser(why) => refused(format!("\"{title}\" waits for the user to look at it. {why}")),
            LedQueue::Resumed(resumed) => {
                self.work_changed(&data, None);
                said(resumed_line(title, resumed))
            }
            LedQueue::Paused(_) => refused(format!("\"{title}\" is still paused.")),
        }
    }
}

/// What became of the messages that waited in a session its agent let go, in words.
fn resumed_line(title: &str, Resumed { waited, unconfirmed, first }: Resumed) -> String {
    let mut line = match (waited, first) {
        (0, _) => format!("\"{title}\" isn't paused any more. {} waited there: send_message starts it.", if unconfirmed == 0 { "Nothing" } else { "Nothing else" }),
        (1, FirstWaiting::Went) => format!("Resumed \"{title}\": the message that waited there went."),
        (_, FirstWaiting::Went) => format!("Resumed \"{title}\": the first of the {waited} messages that waited there went. The others go in order, each once the turn before it ends."),
        (1, FirstWaiting::AfterTurn) => format!("\"{title}\" isn't paused any more, but its turn hasn't ended yet: the message that waits there goes once it does."),
        (_, FirstWaiting::AfterTurn) => format!("\"{title}\" isn't paused any more, but its turn hasn't ended yet: the {waited} messages that wait there go in order once it does."),
        (1, FirstWaiting::Waits) => format!("\"{title}\" isn't paused any more, but no turn began: the message there still waits."),
        (_, FirstWaiting::Waits) => format!("\"{title}\" isn't paused any more, but no turn began: the {waited} messages there still wait."),
    };
    match unconfirmed {
        0 => {}
        1 => line += " One sent earlier isn't confirmed: its agent may have it, so it doesn't go again by itself. read_conversation shows whether it's there; if not, send it again.",
        more => line += &format!(" {more} sent earlier aren't confirmed: its agent may have them, so they don't go again by themselves. read_conversation shows which are there; send again those that aren't."),
    }
    line
}

/// When a session at work goes on on its new model, in words.
fn goes_on(waits: SwitchWaits) -> String {
    let after = |what: &str| format!("It's working: {what}, it goes on with the same work on the new model by itself. Don't send it a message for that. If its turn ends before, its next turn is on the new model.");
    match waits {
        SwitchWaits::Step => after("once the step it's at is done"),
        SwitchWaits::Answer => after("it waits for the user's answer first; after that step"),
        SwitchWaits::Summary => after("it's summarizing its conversation first; after its next step"),
        SwitchWaits::Subagents(1) => after("it waits for its subagent first, which a switch would stop; after its next step"),
        SwitchWaits::Subagents(count) => after(&format!("it waits for its {count} subagents first, which a switch would stop; after its next step")),
        SwitchWaits::LeftRunning => after("it waits for what it left running first, which a switch would stop; after its next step"),
        SwitchWaits::Turn => "It's working, and its agent can't be moved in the middle of a turn: this turn ends on the old model, and the next one is on the new one.".to_owned(),
        SwitchWaits::Nothing => "Its turn runs on that model already, and goes on.".to_owned(),
    }
}

/// How much of the conversation the session's next turn reads on its new model, in words.
fn reads_again(old: &Value, new: &Value, used: Option<u64>) -> String {
    let tokens = used.map(|used| format!("about {} tokens", grouped(used)));
    let same = |field: &str| old[field] == new[field];
    if !kuvo_engine::same_agent(old, new) {
        let size = tokens.map(|tokens| format!(" (the conversation is {tokens} now)")).unwrap_or_default();
        return format!("Another coding agent takes over: its next turn is told what came before, shortened where it's long{size}.");
    }
    let size = tokens.map(|tokens| format!(" ({tokens})")).unwrap_or_default();
    let reads = if same("providerID") && same("id") { "may read" } else { "reads" };
    format!("Its next turn {reads} the whole conversation again{size}.")
}

/// `128000` as `128,000`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
