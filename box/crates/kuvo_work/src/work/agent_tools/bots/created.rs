//! Local bots made from the user's message. Keep the exact plans before
//! starting even the first bot. Each id, wake-up set and first message can
//! then survive a lost reply, even halfway through a team.
use super::*;
use crate::bots::{here::{BotHere, bot_id}, primary};
use kuvo_services::proposals::Proposals;

pub(super) fn deletion(id: &str, name: &str, reason: Option<String>) -> Draft {
    let Named { title, declined, declined_words } = not_deleted(name);
    Draft {
        kind: KIND, key: format!("delete:{id}"), title, declined, declined_words,
        quiet: false, reason, payload: json!({ "do": "delete", "bot": id }),
    }
}

fn created(payload: &Value) -> Result<Vec<(&str, &str)>, Refusal> {
    let unread = || Refusal::new(StatusCode::CONFLICT, "Kuvo couldn’t check which bots it made.");
    let all = payload["members"].as_array().filter(|all| (1..=MOST).contains(&all.len())).ok_or_else(unread)?;
    all.iter().map(|one| {
        let plan = &one["plan"];
        let id = plan["id"].as_str().filter(|id| bot_id(id) && !primary::is_primary(id)).ok_or_else(unread)?;
        Ok((id, plan["name"].as_str().ok_or_else(unread)?))
    }).collect()
}

impl Work {
    pub(super) async fn create_requested(&self, caller: &Caller, proposals: &Proposals, request: &str, draft: Draft) -> Said {
        let all = members(&draft.payload);
        let candidate = all[0]["plan"]["id"].clone();
        let mut names: Vec<_> = all.iter().map(name_in).collect();
        names.sort();
        let key = json!(["create", request, names]).to_string();
        let done = AtOnce {
            kind: KIND, title: draft.title, words: "Created. Undo removes the chat and wake-ups. Kuvo asks first if work has started.".into(),
            line: None, look: None, undo: "Undo", show: None, changes: vec![], open: None,
            payload: json!({ "do": "created", "members": all }),
        };
        let (mut step, kept) = match proposals.plan_once(asker(caller), done, &key) {
            Ok(kept) => kept,
            Err(why) => return refused(why),
        };
        let Ok(bots) = created(&kept) else { return refused("Kuvo couldn’t read the saved plan.") };
        // The operation receipt covers a replay of the same invocation. A
        // second invocation for the same request can also find its line.
        if kept["members"][0]["plan"]["id"] != candidate
            && proposals.already_shown(&caller.session, &step["id"]).await
            && bots.iter().all(|(id, _)| BotHere::read(&self.bots, id).is_some())
        {
            return said("Already created. The user has Undo in this chat. Don’t send the job again.");
        }
        let mut made = Vec::new();
        let mut failures = Vec::new();
        let existing = self.all_bots();
        for (one, (id, name)) in kept["members"].as_array().into_iter().flatten().zip(bots) {
            if existing.iter().any(|row| row["id"] != id && row["name"].as_str().is_some_and(|other| folded(other) == folded(name))) {
                failures.push(format!("There’s already a bot named {name}. Check bot_read before changing it."));
                continue;
            }
            if let Err((failed, _)) = self.make_one(one, Some(caller)).await {
                failures.push(format!("{name}: {}", failed.why));
            }
            // Starting can fail after creation. Keep Undo for those too.
            if let Some(here) = BotHere::read(&self.bots, id) {
                made.push((here.listed_name(), id, &one["plan"]["look"]));
            } else if failures.is_empty() {
                failures.push(format!("{name} is no longer here. Check bot_read."));
            }
        }
        if made.is_empty() {
            // Don't leave a second, empty Undo after a repeat in another turn.
            if let Some(id) = step["id"].as_str()
                && created(&kept).is_ok_and(|bots| bots.iter().all(|(id, _)|
                    matches!(self.bots.join(id).try_exists(), Ok(false)) &&
                    matches!(self.home.join("run/bots-made").join(id).try_exists(), Ok(false))
                ))
            {
                proposals.forget_done(id);
            }
            return refused(failures.join(" "));
        }
        let names: Vec<_> = made.iter().map(|(name, _, _)| name.clone()).collect();
        step["title"] = json!(listed(&names));
        if let [(_, id, look)] = made.as_slice() {
            step["open"] = json!(format!("bot:{id}"));
            step["look"] = json!(look);
        } else {
            step["words"] = json!("Created. Undo removes their chats and wake-ups. Kuvo asks first if work has started.");
        }
        let bots = made.iter().map(|(name, id, _)| format!("{name} ({id})")).collect::<Vec<_>>();
        let mut result = said(format!("Created {}. The user can undo that here. Don’t send the job again. {}", listed(&bots), failures.join(" ")));
        result.wake.changed = Some(json!([step]));
        result
    }

    /// If one has done work or changed since, let the person see what goes
    /// for each member before deleting any of them.
    pub(super) async fn check_created(&self, payload: &Value) -> Result<Vec<Draft>, Refusal> {
        if payload["do"] != "created" { return Ok(vec![]); }
        let mut confirm = false;
        let mut cards = vec![];
        let all = self.all_bots();
        for (id, name) in created(payload)? {
            if let Some(here) = BotHere::read(&self.bots, id) {
                confirm |= here.listed_name() != name || self.list.needs_delete_card(&here).await;
                cards.push(deletion(id, &here.listed_name(), None));
            } else if let Some(found) = all.iter().find(|row| row["id"] == id) {
                confirm = true;
                cards.push(deletion(id, found["name"].as_str().unwrap_or(name), None));
            } else if !matches!(self.bots.join(id).try_exists(), Ok(false)) {
                return Err(Refusal::new(StatusCode::CONFLICT, format!("Kuvo couldn’t check {name}.")));
            }
        }
        Ok(if confirm { cards } else { vec![] })
    }

    pub(super) async fn undo_created(&self, payload: &Value) -> Result<Done, Refusal> {
        let mut gone = Vec::new();
        for (id, name) in created(payload)? {
            match self.list.undo_creation(id, name).await {
                Ok(_) => gone.push(name.to_owned()),
                Err((404, _)) => continue,
                Err((_, why)) => return Err(Refusal::new(StatusCode::CONFLICT, why)),
            }
        }
        let words = if gone.is_empty() { GONE.to_owned() } else { format!("Removed {} and cancelled their wake-ups.", listed(&gone)) };
        Ok(Done {
            line: words.clone(), words: words.clone(), told: format!("{words} The user pressed Undo. Don’t recreate them."),
            then: Then::NextTurn, ..Done::default()
        })
    }
}
