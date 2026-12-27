//! Create ordinary queue items and apply the fields that agents can submit.
use super::*;
use crate::queue::{view::on_it, items::session_links::{
    last_word, mark_on_it, named_sessions, put_down, unlink_sessions,
}};

impl Writer {
    pub(super) async fn remove_words(
        &self,
        args: Value,
        caller: ActiveTool,
        operation: Option<Once>,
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
        self.change_as(id, removal, actor(&caller), operation).await
    }
    pub(super) async fn update_words(
        &self,
        args: Value,
        caller: ActiveTool,
        operation: Option<Once>,
        links: relate::LinkChange,
    ) -> Result<Value, Refusal> {
        self.tool_owner(&caller, false)?;
        let reference = self.tool_item_reference(&args["item"])?;
        let target = &self.reads.tool_target(reference).await?;
        if target.get("computer").is_some() {
            return Err(not_yet_on_main(target));
        }
        let id = target["id"].as_str().expect("queue item id").to_owned();
        self.update_local(id, args, caller, operation, links).await
    }

    async fn update_local(
        &self,
        id: String,
        args: Value,
        caller: ActiveTool,
        operation: Option<Once>,
        links: relate::LinkChange,
    ) -> Result<Value, Refusal> {
        let linked = if let Some(given) = args.get("issue") {
            let existing = self.store.clone();
            let item = id.clone();
            let target = blocking(move || {
                Ok(existing.shared_items()?.iter().find(|row| row.id == item)
                    .map(|row| Value::Object((*row.saved).clone())))
            }).await?.ok_or_else(|| bad("There's no item like that."))?;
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
        let prepare = edit::can_prepare(&args, &staged) && linked.is_none() && links.is_empty();
        let writer = self.clone();
        tokio::task::spawn_blocking(move || writer.edit_existing(prepare, |all, mut changes| writer.store.change(|| {
            let now = kuvo_store::now_ms();
            if let Some(answer) = answered(&writer.store, operation.as_ref())? {
                return Ok(answer);
            }
            let item = all.iter().find(|item| item.id == id).ok_or_else(|| bad("There's no item like that."))?;
            writer.admit(&item.owner)?;
            if item.removed.is_some() {
                return Err(deleted(item));
            }
            let actor = actor(&caller);
            let initial = if let Some(issue) = &linked {
                writer.refuse_issue(all, &issue.source_key, issue.source["id"].as_str(), &item.owner, Some(&id))?;
                writer.attach_issue(item, issue, &actor, now)?
            } else { Value::Object((*item.saved).clone()) };
            let mut result = None;
            writer.edit_row(item, &args, &staged, ChangeContext { all, people: &people, now, who: &actor }, initial, changes.as_deref_mut(), |row| {
                fields(row, &args, now, &actor, operation.as_ref())?;
                let status = row["status"].as_str().unwrap_or_default().to_owned();
                if !status::closed(&status) {
                    if args["working"] == true && !caller.seat {
                        let joined = writer.link_session(row, &caller.root, now);
                        mark_on_it(row, &caller.root);
                        // (Its turns show it In progress, where the user lets sessions follow the queue.)
                        if args.get("status").is_none() && matches!(status.as_str(), "todo" | "backlog" | "waiting")
                            && !writer.store.follows_turns()
                        {
                            row["status"] = "in-progress".into();
                            row["order"] = json!(place(all, Some(&id), "in-progress", false));
                            append_event(row, json!({"at":now,"by":actor,"kind":"moved","from":status,"to":"in-progress"}));
                        }
                        if joined || last_word(row, &caller.root) != Some("started") {
                            append_event(row, json!({"at":now,"by":actor,"kind":"started"}));
                        }
                    }
                    // (Linked, not on it: a busy session moves nothing it's only linked to, #5568.)
                    for session in named_sessions(&args["sessions"]) {
                        writer.link_session(row, session, now);
                    }
                }
                // (Sent for review or to wait, it's put down: linked, no longer at work, #812.)
                if args["working"] != true && args.get("status").is_some()
                    && matches!(row["status"].as_str(), Some("in-review" | "waiting"))
                {
                    put_down(row, &caller.root);
                }
                // (The one at work on it stops, and what it did so far leaves the item in progress, as it
                // showed. Another one that wasn't on it says nothing of the item.)
                if args["working"] == false && args.get("status").is_none() && status != "in-progress"
                    && item.sessions.iter().any(|link| link["session"] == *caller.root && on_it(item, link)
                        && link[crate::queue::turns::HELD].as_i64().is_none())
                    && writer.store.as_shown(item, Some(&caller.root)).status == "in-progress"
                {
                    row["status"] = "in-progress".into();
                    row["order"] = json!(place(all, Some(&id), "in-progress", false));
                    append_event(row, json!({"at":now,"by":actor,"kind":"moved","from":status,"to":"in-progress"}));
                }
                unlink_sessions(row, &args, &actor, now);
                // COMPAT(2027-03-11): Legacy rows can omit the empty lists and default values that
                // a write fills in. Those are not changes made by this agent.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                let before = item.as_ref().clone().normalized();
                let after = Item::read(&item.owner, row).expect("edited item").normalized();
                // (Whether a link is on it is said by its start or stop, not as an edit.)
                let links = |sessions: Option<&Value>| store::array(sessions).iter().map(|link| {
                    let mut link = link.clone();
                    if let Some(fields) = link.as_object_mut() {
                        fields.remove("onIt");
                        fields.remove(crate::queue::turns::HELD);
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
                let parsed = Item::read(&item.owner, row).expect("edited item");
                let shown = writer.store.as_shown(&parsed, Some(&caller.root));
                let where_ = shown.status.as_str();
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
                result = Some(answer);
                Ok(())
            })?;
            let answer = result.expect("saved tool answer");
            match changes {
                Some(changes) => changes.made(operation.as_ref(), &id, Some(&answer)),
                None => writer.made(operation.as_ref(), &id, &answer)?,
            }
            writer.link_with(&id, &links, operation.as_ref(), answer)
        }))).await.map_err(internal)?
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
        operation: Option<Once>,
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
        self.in_turn(move |writer| {
            let now = kuvo_store::now_ms();
            let (all, compaction) = writer.changes()?;
            if let Some(answer) = answered(&writer.store, operation.as_ref())? {
                compaction.finish(&writer)?;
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
            let mut changes = replace::Changes::default();
            changes.made(operation.as_ref(), &item.id, Some(&answer));
            changes.put(&owner, row);
            writer.save(changes, compaction)?;
            Ok(answer)
        })
        .await
    }

    /// Adds an item, with its links, and says so.
    pub(super) async fn add_ordinary(
        &self,
        mut args: Value,
        caller: ActiveTool,
        operation: Option<Once>,
        links: relate::LinkChange,
    ) -> Result<Value, Refusal> {
        let role = self.copies.role();
        let owner = self.tool_owner(&caller, true)?;
        self.admit_async(&owner).await?;
        let now = kuvo_store::now_ms();
        let who = actor(&caller);
        let working = args["working"] == true && !caller.seat;
        if working && args.get("status").is_none() && !self.store.follows_turns() {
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
        let id = Once::new_item(operation.as_ref(), 0)?;
        let people = self.assignees().await?;
        let top = args["top"].as_bool() == Some(true);
        let (writer, caller_session) = (self.clone(), caller.root.clone());
        let prepared = tokio::task::spawn_blocking(move || {
            let all = writer.own_items()?;
            if let Some(kept) = answered(&writer.store, operation.as_ref())? {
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
                append_event(&mut row, json!({"at":now,"by":who,"kind":"started"}));
            }
            fields(&mut row, &args, now, &who, operation.as_ref())?;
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
        let held = Held::by(&before);
        let added = self.add_in_turn(role, held, now, move |writer, number| {
            let (all, mut compaction) = writer.changes()?;
            if let Some(kept) = answered(&writer.store, operation.as_ref())?.or_else(|| there(&all, row["id"].as_str()?)) {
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
            let where_ = status_name(&writer.store.as_shown(&item, Some(&caller_session)).status).to_owned();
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
            published.commit();
            let mut changes = replace::Changes::default();
            changes.made(operation.as_ref(), &item.id, Some(&answer));
            changes.put(&owner, row);
            writer.store.change(|| {
                writer.save(changes, compaction)?;
                writer.link_added(&item.id, &links, operation.as_ref(), answer)
            })
        }).await?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
            feature: Some(kuvo_telemetry::catalog::Feature::WorkQueueAdded),
        });
        Ok(added)
    }
}

enum AgentAdd {
    Replay(Value),
    New {
        all: Items,
        owner: String,
        row: Value,
        staged: Staged,
        operation: Option<Once>,
    },
}

pub(super) fn fields(
    row: &mut Value,
    args: &Value,
    now: i64,
    actor: &Value,
    operation: Option<&Once>,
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
                // (By the note's number, as queue_show lists them; a reply answers a note, never a reply.)
                super::super::notes::identify_row(row);
                let notes = store::array(row.get("notes"));
                let answered = reply.as_u64().and_then(|number| notes.iter().find(|note| note["number"].as_u64() == Some(number)))
                    .filter(|answered| answered.get("replyTo").is_none())
                    .ok_or_else(|| bad("reply_to names a note by its number in queue_show, and a reply can't be answered."))?;
                note["replyTo"] = answered["at"].clone();
            }
            super::super::append_note(row, note);
            Once::name_note(operation, row);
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

/// What a call answered before. None: it's to be made.
pub(in crate::queue::items) fn answered(store: &Store, once: Option<&Once>) -> Result<Option<Value>, Refusal> {
    once.map_or(Ok(None), |once| once.answered(store))
}

impl Writer {
    /// Keeps what a call answers, in the change it made.
    pub(super) fn made(&self, once: Option<&Once>, item: &str, answer: &Value) -> Result<(), Refusal> {
        once.map_or(Ok(()), |once| once.record(&self.store, item, Some(answer))).map_err(storage_refusal)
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
