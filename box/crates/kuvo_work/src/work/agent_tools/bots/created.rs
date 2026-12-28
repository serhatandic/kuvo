//! Bots made from the user's message. Keep the exact plans before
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
        let mut all = members(&draft.payload);
        let retry = remote::retry(&all);
        let inputs: Vec<_> = all.iter_mut().map(|one|
            one.as_object_mut().and_then(|fields| fields.remove("input"))
        ).collect();
        let operations: Vec<_> = all.iter().map(|one| one["request"].clone()).collect();
        let candidate = all[0]["plan"]["id"].clone();
        let mut names: Vec<_> = all.iter().map(name_in).collect();
        names.sort();
        let key = (if retry.is_null() { json!(["create", request, names]) } else { json!(["create", request, retry]) }).to_string();
        let done = AtOnce {
            kind: KIND, title: draft.title, words: "Created. Undo removes the chat and wake-ups. Kuvo asks first if work has started.".into(),
            line: None, look: None, undo: "Undo", show: None, changes: vec![], open: None,
            payload: json!({ "do": "created", "members": all, "session": caller.session, "retry": retry }),
        };
        let saved = if retry.is_null() {
            proposals.plan_once(asker(caller), done, &key)
        } else {
            proposals.plan_with_owner(asker(caller), done, &key)
        };
        let (mut step, kept) = match saved {
            Ok(kept) => kept,
            Err(why) => return refused(why),
        };
        let Ok(bots) = created(&kept) else { return refused("Kuvo couldn’t read the saved plan.") };
        // The operation receipt covers a replay of the same invocation. A
        // second invocation for the same request can also find its line.
        if kept["members"][0]["plan"]["id"] != candidate
            && proposals.already_shown(&caller.session, &step["id"]).await
            && (!retry.is_null() || bots.iter().all(|(id, _)| BotHere::read(&self.bots, id).is_some()))
        {
            return said("Already created. The user has Undo in this chat. Don’t send the job again.");
        }
        let mut made = Vec::new();
        let mut failures = Vec::new();
        let existing = self.all_bots();
        let mut uncertain = false;
        for (at, (one, (id, name))) in kept["members"].as_array().into_iter().flatten().zip(bots).enumerate() {
            if one["request"].is_string() {
                let first = operations.get(at) == Some(&one["request"]);
                let Some(mut input) = inputs.get(at).cloned().flatten() else {
                    uncertain = true;
                    failures.push(format!("Kuvo couldn’t check the request for {name}."));
                    continue;
                };
                input["id"] = json!(id);
                match self.owner_apply(caller, one, "make", first, input).await {
                    Ok(answer) if answer["bot"] == id => {
                        made.push((name.to_owned(), id, answer["look"].clone()));
                        if let Some(note) = answer["note"].as_str() { failures.push(format!("{name}: {note}")); }
                    }
                    Ok(answer) if answer["error"].is_string() => {
                        failures.push(format!("{name}: {}", answer["error"].as_str().unwrap_or_default()));
                    }
                    Ok(_) => {
                        uncertain = true;
                        failures.push(format!("Kuvo couldn’t confirm whether {name} was created."));
                    }
                    Err(failed) => {
                        uncertain |= !first || !failed.sure;
                        failures.push(format!("{name}: {}", failed.why));
                    }
                }
                continue;
            }
            if existing.iter().any(|row| row["id"] != id && row["name"].as_str().is_some_and(|other| folded(other) == folded(name))) {
                failures.push(format!("There’s already a bot named {name}. Check bot_read before changing it."));
                continue;
            }
            if let Err((failed, _)) = self.make_one(one, Some(caller)).await {
                failures.push(format!("{name}: {}", failed.why));
            }
            // Starting can fail after creation. Keep Undo for those too.
            if let Some(here) = BotHere::read(&self.bots, id) {
                made.push((here.listed_name(), id, one["plan"]["look"].clone()));
            } else if failures.is_empty() {
                failures.push(format!("{name} is no longer here. Check bot_read."));
            }
        }
        if made.is_empty() {
            // Don't leave a second, empty Undo after a repeat in another turn.
            if !uncertain && let Some(id) = step["id"].as_str()
                && created(&kept).is_ok_and(|bots| bots.iter().all(|(id, _)|
                    matches!(self.bots.join(id).try_exists(), Ok(false)) &&
                    matches!(self.home.join("run/bots-made").join(id).try_exists(), Ok(false))
                ))
            {
                proposals.forget_done(id);
            }
            return refused(failures.join(" "));
        }
        if !retry.is_null() && let Err(why) = proposals.owner_confirmed(&step["id"]) {
            return refused(why);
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
        let mut waiting_for = None;
        let mut cards = vec![];
        let all = self.all_bots();
        for (at, (id, name)) in created(payload)?.into_iter().enumerate() {
            let one = &payload["members"][at];
            if one["request"].is_string() {
                let checked = self.owner_undo_call(payload, one, "check").await?;
                if checked["gone"] == true { continue; }
                let current = checked["name"].as_str().ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "Kuvo couldn’t check this bot."))?;
                confirm |= checked["ask"] != false || current != name;
                // A Delete card needs the current announcement too. Absence
                // from this list isn't evidence that the bot was deleted.
                if !all.iter().any(|row| row["id"] == id && row["name"] == current && row["box"] == one["computer"]["key"]) {
                    waiting_for = Some(current.to_owned());
                }
                cards.push(deletion(id, current, None));
            } else if let Some(here) = BotHere::read(&self.bots, id) {
                confirm |= here.listed_name() != name || self.list.needs_delete_card(&here).await;
                cards.push(deletion(id, &here.listed_name(), None));
            } else if let Some(found) = all.iter().find(|row| row["id"] == id) {
                confirm = true;
                cards.push(deletion(id, found["name"].as_str().unwrap_or(name), None));
            } else if !matches!(self.bots.join(id).try_exists(), Ok(false)) {
                return Err(Refusal::new(StatusCode::CONFLICT, format!("Kuvo couldn’t check {name}.")));
            }
        }
        if confirm && let Some(name) = waiting_for {
            return Err(Refusal::new(StatusCode::CONFLICT, format!("Kuvo is still waiting for {name}’s details. Try Undo again shortly.")));
        }
        Ok(if confirm { cards } else { vec![] })
    }

    pub(super) async fn undo_created(&self, payload: &Value) -> Result<Done, Refusal> {
        let mut gone = Vec::new();
        for (at, (id, name)) in created(payload)?.into_iter().enumerate() {
            let one = &payload["members"][at];
            if one["request"].is_string() {
                let answer = self.owner_undo_call(payload, one, "remove").await?;
                if answer["gone"] != true { gone.push(name.to_owned()); }
                continue;
            }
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
