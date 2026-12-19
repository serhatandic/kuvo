//! Create ordinary queue items and apply the fields that agents can submit.
use super::*;
use crate::queue::items::session_links::{
    Activity, activity_status, automatic_asks, last_word, mark_first_turn, mark_on_it, put_down,
    record_new_work, record_turn, remember_start, unlink_session,
};

impl Writer {
    pub(super) async fn remove_words(
        &self,
        args: Value,
        caller: ActiveTool,
        operation: Option<String>,
    ) -> Result<Value, Refusal> {
        self.tool_owner(&caller, false)?;
        let removal = if args["undo"] == true {
            Removal::Restore
        } else {
            Removal::Delete
        };
        let reference = self.tool_item_reference(&args["item"])?;
        let answer = self.reads.item_for_tool(reference).await?;
        let target = &answer["item"];
        if target.get("computer").is_some() {
            return Err(not_yet_on_main(target));
        }
        let id = target["id"].as_str().expect("queue item id").to_owned();
        self.change_as(id, removal, actor(&caller), operation, None).await
    }
    pub(super) async fn update_words(
        &self,
        args: Value,
        caller: ActiveTool,
        operation: Option<String>,
    ) -> Result<Value, Refusal> {
        self.tool_owner(&caller, false)?;
        let reference = self.tool_item_reference(&args["item"])?;
        let answer = self.reads.item_for_tool(reference).await?;
        let target = &answer["item"];
        if target.get("computer").is_some() {
            return Err(not_yet_on_main(target));
        }
        let id = target["id"].as_str().expect("queue item id").to_owned();
        self.update_local(id, args, caller, operation).await
    }

    pub(super) async fn update_local(
        &self,
        id: String,
        args: Value,
        caller: ActiveTool,
        operation: Option<String>,
    ) -> Result<Value, Refusal> {
        let existing = self.store.clone();
        let item = id.clone();
        let target = blocking(move || {
            Ok(existing
                .shared_items()?
                .iter()
                .find(|row| row.id == item)
                .map(|row| Value::Object((*row.saved).clone())))
        })
        .await?
        .ok_or_else(|| bad("There's no item like that."))?;
        let linked = if let Some(given) = args.get("issue") {
            if let Some(source) = target.get("source") {
                let display = read::item_name(&target);
                let reference = source["ref"].as_str().unwrap_or_default();
                let named = given.as_str().and_then(|issue| self.refs.issue(issue));
                let current = self.refs.issue(reference);
                if named
                    .zip(current)
                    .is_some_and(|(named, current)| named.key() == current.key())
                {
                    return Err(bad(format!("{display} is that one already.")));
                }
                return Err(bad(format!(
                    "{display} is {reference} already: one item is one issue or pull request."
                )));
            }
            Some(
                self.issue_for(given, &self.tool_owner(&caller, false)?, Some(&id))
                    .await?,
            )
        } else {
            None
        };
        let writer = self.clone();
        let folder = caller.directory.clone();
        let root = caller.root.clone();
        let file_args = args.get("files").cloned();
        let staged = tokio::task::spawn_blocking(move || {
            writer
                .files
                .stage_agent(&writer.store, file_args.as_ref(), folder.as_deref(), Some(&root))
        })
        .await
        .map_err(internal)??;
        let people = self.assignees().await?;
        let guard = self.lock().await?;
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let now = kuvo_store::now_ms();
            let (all, compaction) = writer.changes(now)?;
            if let Some(answer) = operation.as_deref().map(|operation| receipt::kept_answer(&writer.store, &all, operation)).transpose()?.flatten() {
                compaction.finish(&writer, now)?;
                return Ok(answer);
            }
            let item = all.iter().find(|item| item.id == id).ok_or_else(|| bad("There's no item like that."))?;
            // The main may have a newer status or link than the running computer.
            // Never overwrite an agent's or user's intervening change.
            let mut args = args;
            let activity = Activity::from_args(&args);
            if args["_kuvoLifecycle"].is_string() {
                let expected = activity.filter(|_| args.get("_kuvoTurnComputer").is_none()
                    || writer.turn_from_owner(&caller.root, &args["_kuvoTurnComputer"]))
                    .and_then(|activity| activity_status(item, &caller.root, activity,
                        &args, writer.other_work(item, &caller.root)));
                let home = writer.store.root.parent().and_then(Path::parent).expect("Work Queue under home");
                if !kuvo_store::queue_preferences::read_use_work_queue(home).unwrap_or(false)
                    || expected.is_none()
                {
                    compaction.finish(&writer, now)?;
                    return Ok(said("The item's status or link has already changed."));
                }
                let expected = expected.expect("checked");
                if expected != item.status || matches!(activity, Some(Activity::Asked | Activity::Answered)) {
                    args["status"] = expected.into();
                } else {
                    args.as_object_mut().expect("tool args").remove("status");
                }
            }
            writer.admit(&item.owner)?;
            if item.removed.is_some() {
                return Err(deleted(item));
            }
            let actor = actor(&caller);
            let initial = if let Some(issue) = &linked {
                writer.refuse_issue(&all, &issue.source_key, issue.source["id"].as_str(), &item.owner, Some(&id))?;
                writer.attach_issue(item, issue, &actor, now)?
            } else { Value::Object((*item.saved).clone()) };
            let mut result = None;
            writer.edit_row(item, &args, &staged, ChangeContext { all: &all, people: &people, now, who: &actor }, initial, |row| {
                fields(row, &args, now, &actor)?;
                match activity {
                    Some(Activity::Started | Activity::LegacyStarted) => {
                        mark_first_turn(row, &caller.root);
                        if matches!(activity, Some(Activity::Started)) {
                            record_turn(row, &caller.root, &args, true, now);
                            if matches!(item.status.as_str(), "todo" | "backlog" | "waiting") {
                                remember_start(row, &item.status, &actor["session"], now);
                            }
                        }
                    }
                    Some(Activity::Idle) => record_turn(row, &caller.root, &args, false, now),
                    Some(Activity::Asked | Activity::Answered) => {
                        let mut asking = automatic_asks(item);
                        if matches!(activity, Some(Activity::Asked)) {
                            asking.push(caller.root.clone());
                        } else {
                            asking.retain(|session| session != &caller.root);
                        }
                        if !asking.is_empty() {
                            row["needsYouAutomatically"] = json!(asking);
                        }
                    }
                    None => {}
                }
                if row["status"] != item.status && row.get("automaticProgress").is_some() {
                    row["automaticProgress"]["lastMove"] = json!({
                        "at":now,"session":actor["session"],"from":item.status,"to":row["status"]
                    });
                }
                let status = row["status"].as_str().unwrap_or_default().to_owned();
                if !status::closed(&status) {
                    if args["working"] == true && !caller.seat {
                        let joined = writer.link_session(row, &caller.root, now);
                        mark_on_it(row, &caller.root);
                        if args.get("_kuvoTurnComputer").is_some() {
                            record_turn(row, &caller.root, &args, true, now);
                        }
                        if args.get("status").is_none() && matches!(status.as_str(), "todo" | "backlog" | "waiting") {
                            row["status"] = "in-progress".into();
                            row["order"] = json!(place(&all, Some(&id), "in-progress", false));
                            append_event(row, json!({"at":now,"by":actor,"kind":"moved","from":status,"to":"in-progress"}));
                            if args.get("_kuvoTurnComputer").is_some() {
                                remember_start(row, &status, &actor["session"], now);
                            }
                        }
                        if joined || last_word(row, &caller.root) != Some("started") {
                            append_event(row, json!({"at":now,"by":actor,"kind":"started"}));
                        }
                    }
                    // (Linked, not on it: a busy session moves nothing it's only linked to, #5568.)
                    for session in named(&args["sessions"]) {
                        writer.link_session(row, session, now);
                    }
                }
                if args["working"] == false {
                    unlink_session(row, &caller.root, &actor, now, &all);
                }
                // (Sent for review or to wait, it's put down: linked, no longer at work, #812.)
                if activity.is_none() && args["working"] != true && args.get("status").is_some()
                    && matches!(row["status"].as_str(), Some("in-review" | "waiting"))
                {
                    put_down(row, &caller.root);
                }
                for session in named(&args["unlink"]) {
                    unlink_session(row, session, &actor, now, &all);
                }
                // COMPAT(2027-03-11): Legacy rows can omit the empty lists and default values that
                // a write fills in. Those are not changes made by this agent.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                let before = item.clone().normalized();
                let after = Item::read(&item.owner, row).expect("edited item").normalized();
                // (Whether a link is on it is said by its start or stop, not as an edit.)
                let links = |sessions: Option<&Value>| store::array(sessions).iter().map(|link| {
                    let mut link = link.clone();
                    if let Some(fields) = link.as_object_mut() {
                        fields.remove("onIt");
                        fields.remove("activeTurn");
                        fields.remove("firstTurn");
                    }
                    link
                }).collect::<Vec<_>>();
                let changes = ["title", "body", "priority", "labels", "assignee", "due", "progress", "source", "files", "links", "sessions"]
                    .into_iter()
                    .filter(|field| if *field == "sessions" {
                        links(before.get(*field)) != links(after.get(*field)) && before.get("events") == after.get("events")
                    } else {
                        before.get(*field) != after.get(*field)
                    })
                    .collect::<Vec<_>>();
                if !changes.is_empty() {
                    let mut event = json!({"at":now,"by":actor,"kind":"edited","fields":changes});
                    if let Some(said) = super::super::edited_event(&before, &after, &["priority", "labels", "assignee", "due"], now, &actor) {
                        event["values"] = said["values"].clone();
                    }
                    append_event(row, event);
                }
                writer.observe_known(row, &item.id);
                let display = writer.current_name(row)?;
                let where_ = row["status"].as_str().unwrap_or_default();
                let sessions = store::array(row.get("sessions")).len();
                let linked_sessions = match sessions {
                    0 => String::new(),
                    1 => ", 1 session linked".into(),
                    n => format!(", {n} sessions linked"),
                };
                let answer = if let Some(issue) = &linked {
                    let reference = issue.display();
                    let state = seen_words(&issue.state);
                    let status = status_name(where_);
                    let (named, still) = item.number.map_or(("It".into(), String::new()), |n| (format!("#{n}"), format!(" (#{n} still finds it)")));
                    said(format!("{named} is {display} now ({state} on GitHub), {status}: refer to it as {reference}{still}. Its title and description are GitHub's (what it said before is kept as a note), and it's Done once it's closed there."))
                } else {
                    said(match where_ {
                        "done" => format!("Marked {display} done."),
                        "canceled" => format!("Marked {display} canceled."),
                        _ => format!("Changed {display} ({}{linked_sessions}).", status_name(where_)),
                    })
                };
                keep_reply(row, operation, &answer);
                result = Some(answer);
                Ok(())
            })?;
            compaction.finish(&writer, now)?;
            Ok(result.expect("saved tool answer"))
        }).await.map_err(internal)?
    }
    /// The other computer a conversation is on, where it isn't on this one.
    fn session_elsewhere(&self, session: &str) -> Option<kuvo_peers::directory::ComputerKey> {
        let view = self.peers.view();
        let location = view.owner_of(RecordScope::Session, session, self.peers.now())?;
        (!location.local).then_some(location.key).flatten()
    }

    pub(super) async fn hand_words(
        &self,
        args: Value,
        caller: ActiveTool,
        operation: Option<String>,
        engine: &Engine,
    ) -> Result<Value, Refusal> {
        self.tool_owner(&caller, false)?;
        let id = {
            let reference = self.tool_item_reference(&args["item"])?;
            let answer = self.reads.item_for_tool(reference).await?;
            let target = &answer["item"];
            if target.get("computer").is_some() {
                return Err(not_yet_on_main(target));
            }
            target["id"].as_str().expect("queue item id").to_owned()
        };
        let to = args["to"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .trim_start_matches('@')
            .trim();
        if to.is_empty() {
            return Err(bad(
                "Say who to hand it to (to), by a session's address or a bot's name.",
            ));
        }
        let people = Assignees::read(&self.store);
        // (A conversation on another computer is found there: handing is a change of queue on the
        // main, wherever the conversation is.)
        let (owner, name) = if store::session_id(to) {
            let (computer, heading) = self.computer_words();
            let found = engine.tool_session_owner(to).await.map_err(|_| {
                bad(format!(
                    "{heading}'s engine can't say where {to} is now. Try again in a moment."
                ))
            })?;
            if let Some((owner, mut name, _)) = found {
                if let Some(bot) = people.for_session(&owner) {
                    name = bot.info.name.clone();
                }
                (owner, name)
            } else if let Some(peer) = self.session_elsewhere(to) {
                let view = self.peers.view();
                let name = view
                    .peer_session_name(&peer, to)
                    .unwrap_or(to)
                    .to_owned();
                (to.to_owned(), name)
            } else {
                return Err(bad(format!(
                    "There's no session {to} on {computer} or your other computers that this one knows of. Give the address list_agents or list_sessions shows."
                )));
            }
        } else {
            let matching = people
                .rows()
                .into_iter()
                .filter(|row| {
                    row["kind"] == "bot"
                        && row["name"]
                            .as_str()
                            .is_some_and(|name| name.to_lowercase() == to.to_lowercase())
                })
                .collect::<Vec<_>>();
            if let Some((owner, bot)) = matching
                .first()
                .filter(|_| matching.len() == 1)
                .and_then(|bot| Some((people.bot_session(bot["id"].as_str()?)?, bot)))
            {
                (
                    owner.to_owned(),
                    bot["name"].as_str().unwrap_or_default().to_owned(),
                )
            } else {
                let view = self.peers.view();
                let far = view.peer_bot_named(to).and_then(|bot| {
                    self.session_elsewhere(&bot.session)
                        .map(|_| (bot.session.clone(), bot.name.clone()))
                });
                far.ok_or_else(|| bad(format!(
                    "There's no bot called {to} on {} or your other computers. Give a session's address (from start_session or list_sessions).",
                    self.computer_words().0
                )))?
            }
        };
        let guard = self.lock().await?;
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let now = kuvo_store::now_ms();
            let (all, compaction) = writer.changes(now)?;
            if let Some(answer) = operation
                .as_deref()
                .map(|operation| receipt::kept_answer(&writer.store, &all, operation)).transpose()?.flatten()
            {
                compaction.finish(&writer, now)?;
                return Ok(answer);
            }
            let item = all
                .iter()
                .find(|item| item.id == id)
                .ok_or_else(|| bad("There's no item like that."))?;
            writer.admit(&item.owner)?;
            if item.removed.is_some() {
                return Err(deleted(item));
            }
            if item.owner == owner {
                let item = read::item_name(&Value::Object((*item.saved).clone()));
                return Err(bad(format!("{item} is in that queue already.")));
            }
            writer.admit(&owner)?;
            if all
                .iter()
                .filter(|item| {
                    item.owner == owner && item.removed.is_none() && !status::closed(&item.status)
                })
                .count()
                >= 2000
            {
                return Err(bad("That queue has 2000 open items already."));
            }
            let now = now.max((item.updated.at + 1.0) as i64);
            let who = actor(&caller);
            let mut row = Value::Object((*item.saved).clone());
            row["owner"] = owner.clone().into();
            row["updated"] = json!({"at":now,"by":who});
            moving::note_hand(&mut row, &item.owner, &owner, &who, now);
            if owner.starts_with("ses_") && !status::closed(&item.status) {
                writer.link_session(&mut row, &owner, now);
            }
            // (Handed on, it's no longer at work for the one who handed it, #812.)
            if !caller.seat && owner != caller.root {
                put_down(&mut row, &caller.root);
            }
            writer.observe_known(&mut row, &item.id);
            let display = read::item_name(&row);
            let linked = if owner.starts_with("ses_") {
                ", linked to it"
            } else {
                ""
            };
            let answer = said(format!(
                "Handed {display} to {name}: it's in its queue now{linked}, and stays in your view."
            ));
            keep_reply(&mut row, operation, &answer);
            let mut destination = writer.read_owner(&owner, now)?;
            destination.items.retain(|row| row["id"] != item.id);
            destination.items.push(row);
            destination.save(&writer.store).map_err(storage_refusal)?;
            let mut source = writer.read_owner(&item.owner, now)?;
            source.items.retain(|row| row["id"] != item.id);
            // An emptied queue is saved like any other (#5562): deleting only its
            // owner file left the handed item's own file behind, without an owner.
            source.save(&writer.store).map_err(storage_refusal)?;
            compaction.finish(&writer, now)?;
            Ok(answer)
        })
        .await
        .map_err(internal)?
    }

    /// Adds an item, and says so; and its id.
    pub(super) async fn add_ordinary(
        &self,
        mut args: Value,
        caller: ActiveTool,
        operation: Option<String>,
    ) -> Result<(Value, String), Refusal> {
        let role = self.copies.role();
        let owner = self.tool_owner(&caller, true)?;
        self.admit_async(&owner).await?;
        let now = kuvo_store::now_ms();
        let who = actor(&caller);
        let working = args["working"] == true && !caller.seat;
        let auto_start = working && args.get("status").is_none() && args.get("_kuvoTurnComputer").is_some();
        if working && args.get("status").is_none() {
            args["status"] = "in-progress".into();
        }
        let writer = self.clone();
        let folder = caller.directory.clone();
        let root = caller.root.clone();
        let file_args = args.get("files").cloned();
        let staged = tokio::task::spawn_blocking(move || {
            writer
                .files
                .stage_agent(&writer.store, file_args.as_ref(), folder.as_deref(), Some(&root))
        })
        .await
        .map_err(internal)??;
        let mut bytes = [0; 15];
        getrandom::fill(&mut bytes).map_err(internal)?;
        let id = format!("wqi_{}", kuvo_wire::keys::encode(&bytes));
        let people = self.assignees().await?;
        let top = args["top"].as_bool() == Some(true);
        let writer = self.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let all = writer.before_add()?;
            if let Some(kept) = operation
                .as_deref()
                .map(|operation| receipt::kept(&writer.store, &all, operation)).transpose()?.flatten()
            {
                return Ok(AgentAdd::Replay(kept));
            }
            writer.admit(&owner)?;
            let mut row = writer.new_row(
                &id,
                &owner,
                &args,
                ChangeContext {
                    all: &all,
                    people: &people,
                    now,
                    who: &who,
                },
            )?;
            if working && !status::closed(row["status"].as_str().expect("item status")) {
                writer.link_session(&mut row, &caller.root, now);
                mark_on_it(&mut row, &caller.root);
                record_new_work(&mut row, &args, &who, auto_start, now);
                append_event(&mut row, json!({"at":now,"by":who,"kind":"started"}));
            }
            fields(&mut row, &args, now, &who)?;
            Ok::<_, Refusal>(AgentAdd::New {
                all,
                owner,
                row,
                staged,
                operation,
            })
        })
        .await
        .map_err(internal)??;
        let AgentAdd::New {
            all: before,
            owner,
            mut row,
            staged,
            operation,
        } = prepared
        else {
            let AgentAdd::Replay(kept) = prepared else {
                unreachable!()
            };
            return Ok(kept);
        };
        let (guard, number) = self.reserve_for_add(role, &before, now).await?;
        let writer = self.clone();
        let added = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let (all, mut compaction) = writer.changes(now)?;
            if let Some(kept) = operation
                .as_deref()
                .map(|operation| receipt::kept(&writer.store, &all, operation)).transpose()?.flatten()
            {
                return Ok(kept);
            }
            writer.admit(&owner)?;
            if !Arc::ptr_eq(&all, &before) {
                position_new(&all, &owner, &mut row, top)?;
            }
            let number = number.filter(|n| !all.iter().any(|row| row.number == Some(*n as f64)));
            if let Some(number) = number {
                row["number"] = number.into();
                compaction.numbered(&all);
            }
            let published = writer.files.publish(&writer.store, &mut row, &staged, true, now)?;
            let item = Item::read(&owner, &row).expect("new Work Queue item");
            row["mentionIndex"] = json!(Index::rebuild(&writer.refs.mentions, &item, &all, None));
            let where_ = status_name(&item.status);
            let mut answer = said(if let Some(number) = item.number {
                let linked = if working { ", linked to you" } else { "" };
                format!("Added #{number} \"{}\" as {where_}{linked}. Refer to it as #{number}.", item.title)
            } else {
                let (computer, _) = writer.computer_words();
                format!("Added \"{}\" as {where_}. It has no number yet: {computer} gets one from the user's main computer, which isn't answering now. Name it as {} meanwhile.", item.title, item.id)
            });
            if let Some(number) = number {
                answer["queueNumber"] = number.into();
            }
            if let Some(operation) = operation {
                row["toolReplies"] = json!({operation:answer});
            }
            published.commit();
            writer.insert_item(&owner, row, now)?;
            compaction.finish(&writer, now)?;
            Ok::<_, Refusal>((answer, item.id))
        }).await.map_err(internal)??;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
            feature: Some(kuvo_telemetry::catalog::Feature::WorkQueueAdded),
        });
        Ok(added)
    }
}

enum AgentAdd {
    Replay((Value, String)),
    New {
        all: Arc<Vec<Item>>,
        owner: String,
        row: Value,
        staged: Staged,
        operation: Option<String>,
    },
}

pub(super) fn fields(
    row: &mut Value,
    args: &Value,
    now: i64,
    actor: &Value,
) -> Result<(), Refusal> {
    let mut progress = row["progress"].as_object().cloned().unwrap_or_default();
    if let Some(value) = args.get("progress") {
        if value.is_null() {
            progress.remove("value");
        } else if value
            .as_f64()
            .is_some_and(|value| (0.0..=1.0).contains(&value))
        {
            progress.insert("value".into(), value.clone());
        } else {
            return Err(bad(
                "progress is a number from 0 to 1 (3 of 8 is 0.375), or null to take it away.",
            ));
        }
    }
    if let Some(note) = args.get("progress_note") {
        let note = if note.is_null() {
            String::new()
        } else {
            limit(&plain_name(&text(note, 600, "progress_note")?), 300)
        };
        if note.is_empty() {
            progress.remove("note");
        } else {
            progress.insert("note".into(), note.into());
        }
    }
    if progress.is_empty() {
        row.as_object_mut().expect("queue item").remove("progress");
    } else {
        row["progress"] = Value::Object(progress);
    }
    if let Some(note) = args.get("note") {
        let note = text(note, 20_000, "The note")?;
        if !note.trim().is_empty() {
            let mut note = json!({"at":now,"by":actor,"text":note.trim()});
            if let Some(reply) = args.get("reply_to").filter(|said| !said.is_null()) {
                // (By the note's number, as queue_read lists them; a reply answers a note, never a reply.)
                super::super::notes::identify_row(row);
                let notes = store::array(row.get("notes"));
                let answered = reply.as_u64().and_then(|number| notes.iter().find(|note| note["number"].as_u64() == Some(number)))
                    .filter(|answered| answered.get("replyTo").is_none())
                    .ok_or_else(|| bad("reply_to names a note by its number in queue_read, and a reply can't be answered."))?;
                note["replyTo"] = answered["at"].clone();
            }
            super::super::append_note(row, note);
        }
    }
    let mut links = store::array(row.get("links")).to_vec();
    if let Some(removing) = args.get("remove") {
        let removed = removing
            .as_array()
            .map_or(std::slice::from_ref(removing), Vec::as_slice);
        links.retain(|link| !removed.iter().any(|name| name == &link["url"]));
    }
    if let Some(given) = args.get("links") {
        for value in given
            .as_array()
            .map_or(std::slice::from_ref(given), Vec::as_slice)
        {
            let address = value
                .as_str()
                .or_else(|| value["url"].as_str())
                .unwrap_or_default();
            let url = address.trim();
            if !url.split_once("://").is_some_and(|(scheme, rest)| {
                ["http", "https"]
                    .iter()
                    .any(|prefix| scheme.eq_ignore_ascii_case(prefix))
                    && !rest.is_empty()
                    && !rest.chars().any(char::is_whitespace)
            }) {
                let shown = if address.is_empty() {
                    "A link"
                } else {
                    address
                };
                return Err(bad(format!("{shown} isn't a web address (https://…).")));
            }
            let url = limit(url, 2_000);
            if !links.iter().any(|link| link["url"] == url) {
                let mut link = json!({"url":url});
                if let Some(title) = value["title"].as_str() {
                    let title = limit(&plain_name(title), 200);
                    if !title.is_empty() {
                        link["title"] = title.into();
                    }
                }
                links.push(link);
            }
        }
        if links.len() > 50 {
            return Err(bad("An item keeps 50 links at most."));
        }
    }
    row["links"] = links.into();
    Ok(())
}

fn named(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice)
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| name.starts_with("ses_") && owner_id(name))
        .collect()
}

pub(in crate::queue::items) fn deleted(item: &Item) -> Refusal {
    let entry = item.removed.as_ref().expect("deleted queue item");
    let name = read::item_name(&Value::Object((*item.saved).clone()));
    if entry.by["user"] == true {
        bad(format!(
            "The user deleted {name}: only they bring it back. Ask them if it's still needed."
        ))
    } else {
        let actor = entry.by["name"]
            .as_str()
            .or_else(|| entry.by["source"].as_str())
            .unwrap_or("someone else");
        bad(format!(
            "{name} was deleted by {actor}: queue_remove with undo brings it back."
        ))
    }
}

pub(in crate::queue::items) fn keep_reply(
    row: &mut Value,
    operation: Option<String>,
    result: &Value,
) {
    if let Some(operation) = operation {
        if !row["toolReplies"].is_object() {
            row["toolReplies"] = json!({});
        }
        row["toolReplies"][operation] = result.clone();
    }
}

/// An item only another computer's last summary shows: that computer hasn't sent its own items to
/// the main yet (it's been off since the update), so it can't be changed until it's back (#5340).
fn not_yet_on_main(target: &Value) -> Refusal {
    let computer = target["computer"]["name"].as_str().unwrap_or("another computer");
    bad(format!(
        "{} is kept on {computer}, which hasn't sent its items to the main computer yet: it can be changed once {computer} is back.",
        read::item_name(target)
    ))
}
