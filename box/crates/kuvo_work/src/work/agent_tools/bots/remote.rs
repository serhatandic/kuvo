//! A request vouched for by the conversation's computer. The request
//! outlives a transport call. Only the owner keeps the jobs and applies
//! them, and only it can decide if a bot is still safe to remove.
use super::*;
use crate::bots::here::{BotHere, bot_id};
use kuvo_peers::directory::ComputerKey;
use kuvo_store::messages::done::{self, Claim, Made, OWNER};
use kuvo_wire::keys::encode;

const UNKNOWN: &str = "Kuvo couldn’t confirm what happened on that computer. Check there before trying again.";
const NOT_HERE_NOW: &str = "That bot may have moved. Check where it is before changing it.";

fn receipt(sender: &ComputerKey, session: &str, request: &str) -> String {
    format!("requested-bot:{}:{session}:{request}", encode(sender))
}

fn digest(value: &Value) -> String {
    encode(&kuvo_wire::json::digest(value))
}

fn result(kept: &Value) -> Result<Value, String> {
    if let Some(why) = kept["error"].as_str() { return Ok(json!({"error":why})); }
    if !kept["bot"].is_string() || !kept["name"].is_string() { return Err(UNKNOWN.into()); }
    let mut answer = json!({"bot":kept["bot"], "name":kept["name"]});
    if let Some(look) = kept.get("look") { answer["look"] = look.clone(); }
    if let Some(note) = kept.get("note") { answer["note"] = note.clone(); }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_store::messages::Messages;

    #[tokio::test]
    async fn the_owner_can_answer_after_restart_only_for_the_same_request() {
        let home = tempfile::tempdir().unwrap();
        let op = kuvo_store::age::operation();
        let key = receipt(&[1; 32], "ses_a", &op);
        let made = Made::of(&op);
        let keep = key.clone();
        let messages = Messages::of(home.path());
        messages.change(move |db| {
            assert_eq!(done::claim(db, OWNER, &keep, Some("a"), made)?, Claim::New);
            done::answer(db, OWNER, &keep, Some("a"), &json!({
                "bot":"bot_note","name":"Notes","was":{"details":"Old text"},"now":{"details":"New text"}
            }), kuvo_store::now_ms(), made)
        }).await.unwrap();
        drop(messages);
        let db = Messages::of(home.path());
        db.change(move |db| {
            for other in [receipt(&[2; 32], "ses_a", &op), receipt(&[1; 32], "ses_b", &op)] {
                assert!(done::find(db, OWNER, &other)?.is_none());
            }
            assert_eq!(done::claim(db, OWNER, &key, Some("b"), made)?, Claim::Other);
            let Claim::Known(row) = done::claim(db, OWNER, &key, Some("a"), made)? else { panic!() };
            assert_eq!(result(&row.answer.unwrap()).unwrap(), json!({"bot":"bot_note","name":"Notes"}));
            Ok(())
        }).await.unwrap();
    }
}

impl Work {
    /// Called only by Elsewhere with the authenticated sender, after the
    /// ordinary membership, conversation ownership and work permission checks.
    pub(in crate::work) async fn requested_bot(&self, sender: ComputerKey, session: &str, args: &Map<String, Value>) -> Result<Value, String> {
        if self.peers.view().roster.member(&sender).is_none() {
            return Err("Only another computer in this setup can ask for that.".into());
        }
        let request = text(args, "request").ok_or(UNKNOWN)?;
        let made = Made::of(request);
        if request.len() != 36 || !matches!(made, Made::At(_)) { return Err(UNKNOWN.into()); }
        let key = receipt(&sender, session, request);
        let _guard = self.in_hand.take(&key).await.ok_or("That change is still under way. Try again shortly.")?;
        let action = text(args, "action").ok_or(UNKNOWN)?;
        let input = args.get("input").unwrap_or(&Value::Null);
        let fresh = matches!(action, "make" | "job");
        let hashed = digest(&json!([action, input]));
        let lookup = key.clone();
        let check = hashed.clone();
        let cancelling = matches!(action, "check" | "remove");
        let claim = self.messages.change(move |db| {
            if fresh {
                return done::claim(db, OWNER, &lookup, Some(&check), made).map(Some);
            }
            if let Some(row) = done::find(db, OWNER, &lookup)? {
                return Ok(Some(Claim::Known(row)));
            }
            if let Some(why) = done::refusal(db, OWNER, made)? {
                return Ok(Some(Claim::Refused(why)));
            }
            // This member of a team never reached us. On Undo, record
            // that even a late delivery must not start it.
            if cancelling {
                done::answer(db, OWNER, &lookup, None, &json!({"error":"Creation was cancelled."}), kuvo_store::now_ms(), made)?;
            }
            Ok(None)
        }).await.map_err(|_| UNKNOWN)?;
        let Some(claim) = claim else {
            return match action {
                "result" => Ok(json!({"missing":true})),
                "check" | "remove" => Ok(json!({"gone":true})),
                _ => Err(UNKNOWN.into()),
            };
        };
        let (kept, finish) = match claim {
            Claim::Other => return Err("That request belongs to a different change.".into()),
            Claim::Refused(why) => return Err(why.to_owned()),
            Claim::New => {
                let saved = self.start_requested(&key, action, input).await;
                (saved.unwrap_or_else(|why| json!({"error":why})), true)
            }
            Claim::Known(row) => match row.answer {
                Some(answer) => (answer, false),
                None if row.at.is_some() => return Err(UNKNOWN.into()),
                None if row.progress.is_none() => (json!({"error":"The request stopped before it started."}), true),
                // A stop between the write and the receipt. Only observe
                // the saved result. A subsequent edit must never be replayed.
                None => {
                    let mut pending = row.progress.ok_or(UNKNOWN)?;
                    let id = pending["bot"].as_str().ok_or(UNKNOWN)?;
                    if pending.get("now").is_some() {
                        if self.list.still_for_agent(id, "job", &pending["now"]) != Some(true) {
                            return Err(UNKNOWN.into());
                        }
                    } else {
                        let here = BotHere::read(&self.bots, id).ok_or(UNKNOWN)?;
                        if pending["name"] != here.listed_name() { return Err(UNKNOWN.into()); }
                        pending["note"] = json!("It was created. Check its chat to see whether the first job started.");
                    }
                    (pending, true)
                }
            },
        };
        if finish {
            let save = kept.clone();
            self.messages.change(move |db| done::answer(db, OWNER, &key, Some(&hashed), &save, kuvo_store::now_ms(), made))
                .await.map_err(|_| UNKNOWN)?;
        }
        if fresh || action == "result" { return result(&kept); }
        if cancelling && kept["error"].is_string() { return Ok(json!({"gone":true})); }
        let id = kept["bot"].as_str().ok_or(UNKNOWN)?;
        let name = kept["name"].as_str().ok_or(UNKNOWN)?;
        if self.list.owned_elsewhere(id) { return Err(NOT_HERE_NOW.into()); }
        match action {
            "check" | "remove" if kept.get("now").is_none() => {
                let Some(here) = BotHere::read(&self.bots, id) else {
                    if !matches!(self.bots.join(id).try_exists(), Ok(false)) {
                        return Err(NOT_HERE_NOW.into());
                    }
                    return Ok(json!({"gone":true}));
                };
                if here.moving() { return Err(NOT_HERE_NOW.into()); }
                if action == "check" {
                    let now = here.listed_name();
                    let ask = now != name || self.list.needs_delete_card(&here).await;
                    Ok(json!({"name":now,"ask":ask}))
                } else {
                    // Rechecks activity and name under the owner's lock.
                    self.list.undo_creation(id, name).await.map_err(|(_, why)| why)
                }
            }
            "undo" | "redo" if kept.get("now").is_some() => {
                let (was, now) = if action == "undo" { ("was","now") } else { ("now","was") };
                let change = json!({"do":"undo","bot":id,"was":{"job":kept[was]},"now":{"job":kept[now]}});
                self.list.for_agent(change.as_object().unwrap()).await.map_err(|(_, why)| why)
            }
            _ => Err(UNKNOWN.into()),
        }
    }

    async fn start_requested(&self, key: &str, action: &str, input: &Value) -> Result<Value, String> {
        let fields = input.as_object().ok_or(UNKNOWN)?;
        let (mut kept, apply) = if action == "job" {
            let id = text(fields, "bot").filter(|s| bot_id(s)).ok_or(UNKNOWN)?;
            if self.list.owned_elsewhere(id) { return Err(NOT_HERE_NOW.into()); }
            let old = self.list.requested_job(id, &input["job"]).map_err(|(_, why)| why)?;
            let apply = json!({"do":"replace","bot":id,"was":old["was"],"now":old["now"]});
            (old, apply)
        } else {
            let id = text(fields, "id").filter(|s| bot_id(s) && !crate::bots::is_primary(s)).ok_or(UNKNOWN)?;
            if !matches!(self.bots.join(id).try_exists(), Ok(false))
                || !matches!(self.home.join("run/bots-made").join(id).try_exists(), Ok(false))
            { return Err("That bot already exists.".into()); }
            let mut args = fields.clone();
            args.insert("do".into(), json!("plan"));
            let plan = self.list.for_agent(&args).await.map_err(|(_, why)| why)?;
            let name = plan["name"].as_str().ok_or(UNKNOWN)?;
            if self.all_bots().iter().any(|row| row["name"].as_str().is_some_and(|other| folded(other) == folded(name))) {
                return Err(format!("A bot named {name} already exists. Check bot_read."));
            }
            (json!({"bot":id,"name":name,"look":plan["look"]}), json!({"do":"make","plan":plan}))
        };
        let (key, before) = (key.to_owned(), kept.clone());
        self.messages.change(move |db| done::progress(db, OWNER, &key, &before)).await.map_err(|_| UNKNOWN)?;
        let done = self.list.for_agent(apply.as_object().unwrap()).await;
        let id = kept["bot"].as_str().ok_or(UNKNOWN)?;
        match done {
            Ok(done) if done["made"] == false => return Err(done["why"].as_str().unwrap_or(UNKNOWN).into()),
            Ok(done) if done["already"] == true => return Err("That job is already in place.".into()),
            Ok(_) => {}
            Err((_, why)) if action == "make" && BotHere::read(&self.bots, id).is_some() => kept["note"] = json!(why),
            Err(_) if action == "job" && self.list.still_for_agent(id, "job", &kept["now"]) == Some(true) => {}
            Err((_, why)) => return Err(why),
        }
        Ok(kept)
    }
}

/// Only the owner needs the job and wake-ups. It resolves the project,
/// model and schedule once, where the bot runs. Keep the small reference
/// on the asking computer, not a second copy of the owner's plan.
pub(super) fn member(peer: &Member, name: &str, given: &Map<String, Value>) -> Value {
    let id = crate::bots::new_id();
    let mut input = json!({"id":id,"name":name});
    for field in ["job", "project", "model", "effort", "personality", "look", "wake_ups"] {
        if let Some(value) = given.get(field) {
            let key = if field == "wake_ups" { "wakes" } else { field };
            input[key] = value.clone();
        }
    }
    json!({"plan":{"id":id,"name":name},"request":kuvo_store::age::operation(),
        "computer":{"key":encode(&peer.key),"name":name_of(peer)},"input":input})
}

pub(super) fn retry(all: &[Value]) -> Value {
    if !all.iter().any(|one| one["request"].is_string()) { return Value::Null; }
    let mut targets = Vec::new();
    for one in all {
        let mut input = one["input"].clone();
        if let Some(fields) = input.as_object_mut() { fields.remove("id"); }
        targets.push(json!([one["computer"]["key"], name_in(one), input, one["plan"]["job"]]));
    }
    json!(digest(&json!(["make",targets])))
}

impl Work {
    pub(super) fn takes_requests(&self, peer: &Member) -> bool {
        let view = self.peers.view();
        let standing = view.standing(peer.key, self.peers.now());
        // An ordinary owner must still be present. A rental can be selected
        // from its last listing and confirms support when it returns.
        !offline(&view, peer, standing) && view.advertises(&peer.key, REQUESTED_BOTS)
            && (view.wakes_by_itself(&peer.key)
                || standing == Standing::Live && view.confirmed_announcement(&encode(&peer.key)).is_some())
    }

    /// There is no offline queue for these actions. A retry on a new
    /// transport call asks for the outcome by id, without the original input.
    pub(super) async fn owner_call(
        &self, caller: &Caller, saved: &Value, action: &str, input: Option<Value>,
    ) -> Result<Value, Failed> {
        let key = saved["computer"]["key"].as_str().ok_or_else(|| Failed::sure(UNKNOWN))?;
        let peer = self.member(key).ok_or_else(|| Failed::sure("That computer is no longer in this setup."))?;
        if !self.takes_requests(&peer) {
            return Err(Failed::sure(format!("{} isn’t available for that change now. Try again when it’s back and up to date.", name_of(&peer))));
        }
        let mut fields = Map::from_iter([
            ("request".into(), saved["request"].clone()), ("action".into(), json!(action)),
        ]);
        if let Some(input) = input { fields.insert("input".into(), input); }
        self.bots_do(Some(&peer), Some(caller), "requested", fields).await
    }

    /// Even if the asking computer stopped before sending, use the same
    /// id. Only a positive answer that it never arrived needs the input.
    pub(super) async fn owner_apply(
        &self, caller: &Caller, saved: &Value, action: &str, first: bool, input: Value,
    ) -> Result<Value, Failed> {
        if !first {
            let answer = self.owner_call(caller, saved, "result", None).await?;
            if answer["missing"] != true { return Ok(answer); }
        }
        self.owner_call(caller, saved, action, Some(input)).await
    }

    pub(super) async fn owner_undo_call(&self, payload: &Value, saved: &Value, action: &str) -> Result<Value, Refusal> {
        let session = payload["session"].as_str().unwrap_or_default();
        let caller = self.asking(session).await.ok_or_else(|| Refusal::new(StatusCode::CONFLICT, UNKNOWN))?;
        self.owner_call(&caller, saved, action, None).await.map_err(|failed| Refusal::new(StatusCode::CONFLICT, failed.why))
    }

    pub(super) async fn request_job(&self, caller: &Caller, bot: &Found, peer: &Member, message: &str, job: &Value) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let operation = kuvo_store::age::operation();
        let input = json!({"bot":bot.id, "job":job});
        let owner = encode(&peer.key);
        let retry = digest(&json!(["job", owner, input]));
        let key = json!(["job", message, retry]).to_string();
        let words = format!("{}’s job changed on {}", bot.name, name_of(peer));
        let done = AtOnce {
            kind: KIND, title: bot.name.clone(), words, line: None, look: bot.row.get("look").cloned(),
            undo: "Undo", show: None, changes: vec![], open: Some(format!("bot:{}", bot.id)),
            payload: json!({"do":"owner-job","session":caller.session,"bot":bot.id,"name":bot.name,
                "computer":{"key":owner},"request":operation,"retry":retry}),
        };
        let (step, saved) = match proposals.plan_with_owner(asker(caller), done, &key) {
            Ok(kept) => kept,
            Err(why) => return refused(why),
        };
        let first = saved["request"] == operation;
        if !first && proposals.already_shown(&caller.session, &step["id"]).await {
            return said("That request has already been answered. The user has Undo in this chat.");
        }
        match self.owner_apply(caller, &saved, "job", first, input).await {
            Ok(answer) if answer["bot"] == bot.id => {
                if let Err(why) = proposals.owner_confirmed(&step["id"]) { return refused(why); }
                let mut reply = said(format!("Changed {}’s job on {}. The user sees that here with Undo.", bot.name, name_of(peer)));
                reply.wake.changed = Some(json!([step]));
                reply
            }
            Ok(answer) if answer["error"].is_string() => {
                if let Some(id) = step["id"].as_str() { proposals.forget_done(id); }
                refused(answer["error"].as_str().unwrap_or(UNKNOWN))
            }
            Ok(_) => refused(UNKNOWN),
            Err(failed) => {
                if first && failed.sure && let Some(id) = step["id"].as_str() { proposals.forget_done(id); }
                refused(failed.why)
            }
        }
    }

    pub(super) async fn owner_back(&self, payload: &Value, back: bool) -> Result<Value, Refusal> {
        self.owner_undo_call(payload, payload, if back { "undo" } else { "redo" }).await
    }

    pub(super) async fn undo_owner_job(&self, payload: &Value) -> Result<Done, Refusal> {
        let answer = self.owner_back(payload, true).await?;
        let name = answer["name"].as_str().or(payload["name"].as_str()).unwrap_or("the bot");
        Ok(Done {
            line: format!("You undid the change to {name}’s job."), words: "Job is as it was".into(),
            title: Some(name.into()), open: payload["bot"].as_str().map(|id| format!("bot:{id}")),
            told: format!("The user put {name}’s job back. Don’t change it again unless they ask."),
            then: Then::NextTurn, ..Done::default()
        })
    }
}
