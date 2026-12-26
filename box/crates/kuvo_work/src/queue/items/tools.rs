//! Queue tool calls from a verified running conversation.

mod definitions;
mod mutate;
mod preferences;
mod read;
mod receipt;
mod relate;

pub(super) use mutate::{deleted, keep_reply};
pub(super) use read::item_name;
pub(super) use receipt::{InFlight, kept, kept_answer};

use super::*;
use kuvo_engine::{ActiveTool, QueueToolOrigin, ToolApproval, ToolApproved};
use kuvo_protocol::routes::{
    get_kuvo_work_queue_tools as list, post_kuvo_work_queue_tools as route,
};

pub(super) fn relation_kind(name: &str) -> Option<&'static str> {
    relate::KINDS.iter().copied().find(|kind| *kind == name)
}

impl Writer {
    pub(super) fn register_tools(&self, registry: &mut Registry, engine: Engine, home: &Path) {
        preferences::register(registry, home, self.setup.clone());
        let here = home.to_owned();
        registry.register::<list::Spec, _, _>(Access::Any, move |_| {
            let home = here.clone();
            async move {
                typed(definitions::offered(&home))
            }
        });
        let home = home.to_owned();
        let writer = self.clone();
        registry.register::<route::Spec, _, _>(Access::Any, move |call| {
            let engine = engine.clone();
            let writer = writer.clone();
            let home = home.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let name = given["name"].as_str().unwrap_or_default();
                let session = given["session"].as_str().unwrap_or_default();
                let empty = json!({});
                let args = given.get("arguments").filter(|args| args.is_object()).unwrap_or(&empty);
                if !matches!(name, "queue_add" | "queue_update" | "queue_list" | "queue_show" | "queue_hand" | "queue_import" | "queue_remove" | "queue_labels" | "queue_use") {
                    let name = given["name"].as_str().unwrap_or("undefined");
                    return typed(refused(format!("There's no tool {name}.")));
                }
                let reading = matches!(name, "queue_list" | "queue_show") ||
                    (name == "queue_labels" && !["add","rename","recolor","remove"].iter()
                    .any(|key| args[*key].as_str().is_some_and(|value| !value.trim().is_empty())));
                let operation = if reading || name == "queue_use" { None } else { receipt::Operation::for_call(&call.request.headers, &given)? };
                let _flight = operation.as_ref()
                    .map(|operation| writer.tool_operations.enter(&operation.id)).transpose()?;
                let previous = if let Some(operation) = operation.as_ref() {
                    let store = writer.store.clone();
                    let operation = operation.clone();
                    tokio::task::spawn_blocking(move || operation.claim(&store)).await.map_err(internal)??
                } else {
                    None
                };
                if let Some(mut previous) = previous {
                    // A receipt recovered from the item may still include the internal result.
                    if let Some(fields) = previous.as_object_mut() {
                        fields.remove("queueNumber");
                    }
                    return typed(previous);
                }
                let origin = call.extension::<QueueToolOrigin>();
                // Check attachments on the caller's computer, before a queue
                // write can ask or stage anything, or a peer sends a copy.
                let files = match name {
                    "queue_add" | "queue_update" => args.get("files"),
                    "queue_show" => args.get("file"),
                    _ => None,
                };
                let mut attachment_error = None;
                let checking = if files.is_some() {
                    engine.queue_active_tool(session, name, args, origin, &call.cancel).await
                } else { None };
                if let (Some(files), Some(caller)) = (files, &checking) {
                    let paths = files.as_array().map_or(std::slice::from_ref(files), Vec::as_slice)
                        .iter().filter_map(Value::as_str).map(str::trim).filter(|path| !path.is_empty())
                        .map(std::path::PathBuf::from).collect::<Vec<_>>();
                    if !paths.is_empty() {
                        let access = async {
                            let data = engine.work_engine().session_data(&caller.root).await
                                .map_err(|_| "Kuvo couldn’t check this conversation’s permissions.".to_owned())?;
                            let access = kuvo_services::tool_access::ToolAccess::new(
                                &home, &engine, &data, Some(&caller.session), &call.cancel,
                            ).await?;
                            if name == "queue_show" {
                                let folder = engine.attachments_of(&caller.session).ok_or("Unknown conversation.")?;
                                let copies = paths.iter().filter_map(|path| path.file_name()).map(|file| folder.join(file)).collect::<Vec<_>>();
                                access.files("read", &copies).await?;
                                access.files("edit", &copies).await
                            } else {
                                access.files("read", &paths).await
                            }
                        }.await;
                        attachment_error = access.err();
                    }
                }
                let approved = if files.is_some() && checking.is_none() {
                    ToolApproved::NotRunning
                } else if attachment_error.is_some() {
                    ToolApproved::Denied
                } else {
                    engine.approved_tool(
                        session, name, args, origin, ToolApproval::Queue { writing: !reading },
                        operation.as_ref().map(|op| op.id.as_str()), &call.cancel,
                    ).await
                    // An interrupted or duplicate ask is not a decision to keep in the receipt.
                    .map_err(|_| Refusal::json(
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({"retryToolCall":true,"message":"Waiting for the conversation's Work Queue approval."}),
                    ))?
                };
                let step = match &approved {
                    ToolApproved::Yes(caller) if name == "queue_add" => caller.call.clone().map(|call| (caller.session.clone(), call)),
                    _ => None,
                };
                let mut answer = match approved {
                    ToolApproved::Denied => refused(attachment_error.as_deref().unwrap_or("The conversation's permissions don't allow this Work Queue call.")),
                    ToolApproved::Yes(ref caller) if checking.as_ref().is_some_and(|prior|
                        prior.root != caller.root || prior.session != caller.session || prior.call != caller.call
                    ) => refused("The attachment request was stopped."),
                    ToolApproved::Yes(_) if call.cancel.is_cancelled() => refused("The call was stopped."),
                    ToolApproved::Yes(caller) => {
                        let mut args = args.clone();
                        let fields = args.as_object_mut().expect("tool arguments");
                        // Lifecycle records are made by this computer, not submitted
                        // by the agent or inferred from a remote computer's version.
                        fields.remove("_kuvoLifecycle");
                        fields.remove("_kuvoTurnComputer");
                        fields.remove("_kuvoTurn");
                        let enabled = kuvo_store::queue_preferences::enabled(&home);
                        if matches!(name, "queue_add" | "queue_update") && args["working"] == true && !caller.seat
                            && enabled && engine.queue_session_enabled(&caller.root).await
                        {
                            args["_kuvoTurnComputer"] = writer.here_computer();
                            if let Some(turn) = engine.queue_turn(&caller.root).await {
                                args["_kuvoTurn"] = turn.into();
                            }
                        }
                        match writer.run_tool(name, args, caller, operation.as_ref().map(|op| op.id.clone()), &engine, enabled).await {
                            Ok(answer) => answer,
                            Err(error) => {
                                let reply = error.reply();
                                let status = reply.status;
                                let value = refusal_value(reply).await;
                                if status == StatusCode::SERVICE_UNAVAILABLE && value["retryToolCall"] == true {
                                    return Err(Refusal::json(status, value));
                                }
                                refused(value["message"].as_str().unwrap_or("The Work Queue couldn't do that."))
                            },
                        }
                    },
                    ToolApproved::NotRunning => refused("Only a conversation's own tool call can use Work Queue tools, and this one isn't running in it."),
                };
                let number = answer.as_object_mut().and_then(|fields| fields.remove("queueNumber"));
                if let Some((session, (row, call))) = step
                    && let Some(source) = engine.agent_source()
                {
                    let mut result = json!({});
                    if answer["isError"] == false && let Some(number) = number.and_then(|n| n.as_u64()) {
                        result["queueNumber"] = number.into();
                    }
                    if let Err(error) = source.mark_row(&session, &row, "toolResults", json!({call: result})).await {
                        eprintln!("Kuvo could not mark a queue step: {error}");
                    }
                }
                if !reading && name != "queue_use" {
                    writer.copies.confirm().await;
                }
                if let Some(operation) = operation {
                    let store = writer.store.clone();
                    return typed(tokio::task::spawn_blocking(move || operation.finish(&store, answer)).await.map_err(internal)??);
                }
                typed(answer)
            }
        });
    }

    async fn note_arguments(&self, mut args: Value) -> Result<Value, Refusal> {
        let edit = args.get("edit_note");
        let delete = args.get("delete_note");
        if edit.is_none() && delete.is_none() {
            super::notes::validate(&args)?;
            return Ok(args);
        }
        if edit.is_some() && delete.is_some() || args.as_object().is_none_or(|fields| {
            fields.keys().any(|key| !matches!(key.as_str(), "item" | "edit_note" | "delete_note" | "note"))
        }) || delete.is_some() && args.get("note").is_some() {
            return Err(bad("Edit or delete one note at a time, separately from other item changes."));
        }
        let number = edit.or(delete).and_then(Value::as_u64)
            .filter(|number| *number > 0)
            .ok_or_else(|| bad("Name the note by its number in queue_show."))?;
        let reference = self.tool_item_reference(&args["item"])?;
        let detail = self.reads.item_for_tool(reference).await?;
        let item = &detail["item"];
        let id = store::array(item.get("notes")).iter().find(|note| note["number"].as_u64() == Some(number))
            .and_then(|note| note["id"].as_str())
            .ok_or_else(|| bad("That note isn't there any more. Read the item again."))?;
        let editing = edit.is_some();
        let change = if editing {
            json!({"id":id,"text":args["note"]})
        } else {
            json!({"id":id})
        };
        args = json!({"item":item["id"]});
        args[if editing { "noteEdit" } else { "noteDelete" }] = change;
        Ok(args)
    }

    pub(super) async fn run_tool(
        &self,
        name: &str,
        args: Value,
        caller: ActiveTool,
        operation: Option<String>,
        engine: &Engine,
        visible: bool,
    ) -> Result<Value, Refusal> {
        // A conversation preference belongs to the conversation's own computer,
        // even when another computer keeps the queue.
        if name == "queue_use" {
            let enabled = args["enabled"].as_bool().ok_or_else(|| bad("Give enabled: true or false."))?;
            if !engine.set_queue_session_enabled(&caller.root, enabled).await.map_err(internal)? {
                return Ok(refused("The conversation's Work Queue choice could not be saved."));
            }
            return Ok(said(if enabled {
                "This conversation follows the Work Queue settings again."
            } else {
                "This conversation won't use the Work Queue unless the user asks again."
            }));
        }
        if args.get("category").is_some() && name != "queue_import" {
            return Err(bad(format!(
                "Items have a status and labels now, not a category. Give status ({}) for where it stands, and labels for what kind of work it is (queue_labels lists them).",
                STATUSES
                    .iter()
                    .map(|status| status.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        let args = if name == "queue_update" {
            self.note_arguments(args).await?
        } else {
            args
        };
        // Another computer is the main: it makes the change (#5340).
        if let Some(answer) = self.tool_to_main(name, &args, &caller, operation.as_deref()).await? {
            return Ok(answer);
        }
        // (Before what it names is looked up: that can be gone since.)
        if let Some(operation) = operation.clone() {
            let store = self.store.clone();
            let kept = tokio::task::spawn_blocking(move || {
                receipt::kept_answer(&store, &store.shared_items().map_err(storage_refusal)?, &operation)
            }).await.map_err(internal)??;
            if let Some(answer) = kept {
                return Ok(answer);
            }
        }
        match name {
            "queue_add" => {
                let links = self.resolve_links(relate::Links::of(&args, true)?, actor(&caller)).await?;
                // (An issue's item goes by the issue's own title: say so where one was given.)
                let titled = args.get("issue").is_some()
                    && args["title"].as_str().is_some_and(|title| !title.trim().is_empty());
                // (Unlabelled, it's in none of the labels' rows: said, with the labels there are.)
                let unlabelled = args["labels"].as_array().is_none_or(|labels| labels.is_empty());
                let mut answer = if args.get("issue").is_some() {
                    self.add_issue(args, caller, operation, links).await?
                } else {
                    self.add_ordinary(args, caller, operation, links).await?
                };
                if answer["isError"] == true {
                    return Ok(answer);
                }
                if titled && let Some(text) = answer["text"].as_str() {
                    answer["text"] = format!("{text} It goes by the issue's own title, not the one you gave.").into();
                }
                if unlabelled && let Some(text) = answer["text"].as_str().map(str::to_owned) {
                    let (store, kept) = (self.store.clone(), self.setup.queue_setup());
                    let shown = crate::queue::routes::blocking(move || crate::queue::labels::shown(&store, kept.as_ref())).await?;
                    if let Some(said) = labels::unlabelled(&shown) {
                        answer["text"] = format!("{text} {said}").into();
                    }
                }
                Ok(answer)
            }
            "queue_update" => {
                let links = relate::Links::of(&args, false)?;
                if links.is_empty() {
                    return self.update_words(args, caller, operation, Default::default()).await;
                }
                let target = &self.reads.tool_target(self.tool_item_reference(&args["item"])?).await?;
                let name = read::item_name(target);
                if let Some(computer) = target["computer"]["name"].as_str() {
                    return Err(bad(format!(
                        "{name} is kept on {computer}: set its links there, from a session on {computer}."
                    )));
                }
                let id = target["id"].as_str().unwrap_or_default().to_owned();
                let links = self.resolve_links(links, actor(&caller)).await?;
                if relate::Links::only(&args) {
                    return self.only_links(id, name, links, operation).await;
                }
                let mut fields = args;
                if let Some(fields) = fields.as_object_mut() {
                    for key in ["parent", "relate", "unrelate"] {
                        fields.remove(key);
                    }
                }
                self.update_words(fields, caller, operation, links).await
            }
            "queue_list" => {
                let owner = self.tool_owner(&caller, false)?;
                self.list_words(args, owner, visible).await
            }
            "queue_show" => {
                let owner = self.tool_owner(&caller, false)?;
                if let Some(file) = args.get("file") {
                    let reference = self.tool_item_reference(&args["item"])?;
                    let name = file.as_str().filter(|name| store::file_name(name))
                        .ok_or_else(|| bad("Give the exact file name listed by queue_show."))?;
                    return self.show_file(reference, name, &caller.session, engine).await;
                }
                self.show_words(&args, owner, visible).await
            }
            "queue_remove" => self.remove_words(args, caller, operation).await,
            "queue_hand" => {
                self.hand_words(args, caller, operation, engine)
                    .await
            }
            "queue_import" => {
                let owner = self.tool_owner(&caller, true)?;
                let result = self
                    .agent_import(owner, args["items"].clone(), actor(&caller))
                    .await?;
                Ok(said(result["said"].as_str().unwrap_or_default()))
            }
            "queue_labels" => {
                self.tool_owner(&caller, false)?;
                labels::tool(&self.store, &self.setup, args, actor(&caller)).await
            }
            _ => Ok(refused(format!("There's no tool {name}."))),
        }
    }

    pub(super) fn tool_item_reference(&self, value: &Value) -> Result<String, Refusal> {
        value.as_str().map(str::to_owned)
            .or_else(|| value.as_u64().map(|number| number.to_string()))
            .filter(|given| self.refs.parse(given).is_some())
            .ok_or_else(|| bad("Say which item (item), by its number, like #243 (or the id an item without one was given), or the GitHub issue or pull request it is, like gh:owner/repo#12."))
    }

    fn computer_words(&self) -> (&'static str, &'static str) {
        let home = self
            .store
            .root
            .parent()
            .and_then(Path::parent)
            .expect("Work Queue under home");
        let is_mac = kuvo_os::mac_box::is_mac(home);
        if is_mac {
            ("this Mac", "This Mac")
        } else {
            ("this machine", "This machine")
        }
    }

    pub(super) fn tool_owner(&self, caller: &ActiveTool, needs_own: bool) -> Result<String, Refusal> {
        if !caller.seat {
            return Ok(caller.root.clone());
        }
        let group = caller.group.as_deref().ok_or_else(|| bad(
            "A group chat's seat keeps the group's queue, and this one's group isn't known here.",
        ))?;
        let group = format!("grp_{}", group.strip_prefix("grp_").unwrap_or(group));
        if !needs_own || matches!(self.copies.role(), crate::queue::copies::Role::Main { .. }) {
            return Ok(group);
        }
        match self
            .peers
            .view()
            .owner_of(RecordScope::Group, &group, self.peers.now())
        {
            Some(found) if found.local => Ok(group),
            Some(_) => Err(bad(
                "This group chat lives on another of the user's computers, and its Work Queue is kept there: a seat on this one can't change it yet. Say what to add in the chat, and the seat there adds it.",
            )),
            None => Err(bad(format!(
                "{} can't tell where this group chat lives right now. Try again in a moment.",
                self.computer_words().1
            ))),
        }
    }

    /// Adds a GitHub issue or pull request as an item, with its links, and says so.
    async fn add_issue(
        &self,
        args: Value,
        caller: ActiveTool,
        operation: Option<String>,
        links: relate::LinkChange,
    ) -> Result<Value, Refusal> {
        let owner = self.tool_owner(&caller, true)?;
        self.admit_async(&owner).await?;
        let issue = self.issue_for(&args["issue"], &owner, None).await?;
        let writer = self.clone();
        let folder = caller.directory.clone();
        let root = caller.root.clone();
        let files = args.get("files").cloned();
        let staged = tokio::task::spawn_blocking(move || {
            writer
                .files
                .stage_agent(&writer.store, files.as_ref(), folder.as_deref(), Some(&root))
        })
        .await
        .map_err(internal)??;
        let added = self.in_turn(move |writer| {
            let now = kuvo_store::now_ms();
            let (all, compaction) = writer.changes()?;
            if let Some(answer) = operation.as_deref().map(|operation| receipt::kept_answer(&writer.store, &all, operation)).transpose()?.flatten() {
                compaction.finish(writer)?;
                return Ok(IssueAdd::Replay(answer));
            }
            writer.admit(&owner)?;
            writer.refuse_issue(&all, &issue.source_key, issue.source["id"].as_str(), &owner, None)?;
            let reference = issue.display();
            if all.iter().filter(|item| item.owner == owner && item.removed.is_none() && !status::closed(&item.status)).count() >= 2000 {
                return Err(bad("Your queue has 2000 open items already: mark some done or remove them first."));
            }
            let working = args["working"] == true && !caller.seat;
            let auto_start = working && args.get("status").is_none() && args.get("_kuvoTurnComputer").is_some();
            let status = args.get("status").map(status_of).transpose()?.unwrap_or(if working { "in-progress" } else { "todo" });
            if status::closed(status) {
                return Err(bad(format!("{reference} is Done or Canceled once it's closed on GitHub (or, a pull request, merged): close it there, or let the pull request that fixes it close it.")));
            }
            let mut random = [0; 15];
            getrandom::fill(&mut random).map_err(internal)?;
            let id = format!("wqi_{}", kuvo_wire::keys::encode(&random));
            let who = actor(&caller);
            let stamp = json!({"at":now,"by":who});
            let title = &issue.title;
            let source = &issue.source;
            let labels = labels::shown(&writer.store, writer.setup.queue_setup().as_ref()).map_err(storage_refusal)?;
            let labels = args.get("labels").map(|given| labels_of(given, &labels)).transpose()?.unwrap_or_default();
            let order = place(&all, None, status, args["top"] == true);
            let mut row = json!({"id":id,"owner":owner,"source":source,
                "title":title,"body":limit(&issue.body,100_000),"status":status,"order":order,
                "labels":labels,"notes":[],"files":[],"links":[],"sessions":[],"created":stamp,"updated":stamp,
            });
            if let Some(priority) = args.get("priority").map(priority_of).transpose()?.flatten() {
                row["priority"] = priority.into();
            }
            if let Some(due) = args.get("due").map(due_of).transpose()?.flatten() {
                row["due"] = due.into();
            }
            if let Some(assignee) = assignee(&args, &Assignees::read(&writer.store))? {
                row["assignee"] = assignee;
            }
            if working {
                writer.link_session(&mut row, &caller.root, now);
                super::session_links::mark_on_it(&mut row, &caller.root);
                super::session_links::record_new_work(&mut row, &args, &who, auto_start, now);
                append_event(&mut row, json!({"at":now,"by":who,"kind":"started"}));
            }
            let seen_words = seen_words(&issue.state);
            mutate::fields(&mut row, &args, now, &who)?;
            let published = writer.files.publish(&writer.store, &mut row, &staged, false, now)?;
            let where_ = status_name(status);
            let working_words = if working { ", linked to you" } else { "" };
            let merged = if issue.source["kind"] == "github-pr" { " or merged" } else { "" };
            let ignored = match (args.get("title").is_some(), args.get("body").is_some()) {
                (true, true) => " (The title and body you gave aren't used.)",
                (true, false) => " (The title you gave isn't used.)",
                (false, true) => " (The body you gave isn't used.)",
                _ => "",
            };
            let answer = json!({"text":format!("Added {reference} \"{title}\" ({seen_words} on GitHub) as {where_}{working_words}. Refer to it as {reference}. Its title and description are GitHub's, and it's Done once it's closed there{merged}.{ignored}"),"isError":false});
            keep_reply(&mut row, operation.clone(), &answer);
            let item = Item::read(&owner, &row).expect("new GitHub queue item");
            row["mentionIndex"] = json!(Index::rebuild(&writer.refs.mentions, &item, &all, None));
            published.commit();
            let mut changes = replace::Changes::default();
            changes.put(&owner, row);
            writer.store.change(|| {
                writer.save(changes, compaction)?;
                Ok::<_, Refusal>(IssueAdd::New(writer.link_added(&id, &links, operation.as_deref(), answer)?))
            })
        }).await?;
        Ok(added.finished())
    }

    fn current_name(&self, row: &Value) -> Result<String, Refusal> {
        if row.get("source").is_none() {
            return Ok(read::item_name(row));
        }
        let mut projected = row.clone();
        crate::queue::github::Seen::read(&self.store)
            .map_err(storage_refusal)?
            .apply(&self.refs, &mut projected);
        Ok(read::item_name(&projected))
    }

    fn refuse_issue(
        &self,
        all: &[Arc<Item>],
        lookup: &str,
        id: Option<&str>,
        owner: &str,
        except: Option<&str>,
    ) -> Result<(), Refusal> {
        let matches = |source: &Value| {
            id.is_some_and(|id| source["id"] == id)
                || source["ref"]
                    .as_str()
                    .and_then(|reference| self.refs.issue(reference))
                    .is_some_and(|issue| issue.key() == lookup)
        };
        let named = |reference: &str, title: &str| format!("{reference} \"{title}\"");
        let existing = all
            .iter()
            .filter(|item| Some(item.id.as_str()) != except && item.source().is_some_and(matches))
            .collect::<Vec<_>>();
        if let Some(item) = existing.iter().find(|item| item.removed.is_none()) {
            let reference = item
                .source()
                .and_then(|source| source["ref"].as_str())
                .unwrap_or_default();
            let name = self.current_name(&Value::Object((*item.saved).clone()))?;
            if item.owner == owner {
                return Err(bad(format!(
                    "{name} is in your Work Queue already: refer to it as {reference}."
                )));
            }
            return Err(bad(format!(
                "{name} is in the Work Queue already, in {}: one item for each issue. Ask that conversation, or the user.",
                if item.owner == "usr_you" { "the user's own queue".into() } else { format!("the queue of {}", item.owner) }
            )));
        }
        let others = told::items_elsewhere(
            &self.store,
            all,
            &self.peers.view(),
            "all",
            &super::super::sessions::Sessions::default(),
            &[],
            self.peers.now(),
        )
        .map_err(storage_refusal)?;
        if let Some(item) = others
            .items
            .iter()
            .find(|item| item["id"].as_str() != except && matches(&item["source"]))
        {
            let name = named(
                item["source"]["ref"].as_str().unwrap_or_default(),
                item["title"].as_str().unwrap_or_default(),
            );
            let computer = item["computer"]["name"].as_str().unwrap_or_default();
            return Err(bad(format!(
                "{name} is in the Work Queue already, on {computer}: one item for each issue."
            )));
        }
        if let Some(item) = existing.first() {
            let name = self.current_name(&Value::Object((*item.saved).clone()))?;
            let removed = item.removed.as_ref().expect("removed");
            return Err(bad(if removed.by["user"] == true {
                format!(
                    "The user deleted {name}: only they bring it back. Ask them if it's still needed."
                )
            } else {
                format!(
                    "{name} was deleted by {}: queue_remove with undo brings it back.",
                    removed.by["name"].as_str().unwrap_or("an agent")
                )
            }));
        }
        Ok(())
    }
}

enum IssueAdd {
    New(Value),
    Replay(Value),
}

impl IssueAdd {
    fn finished(self) -> Value {
        match self {
            Self::New(answer) => {
                kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
                    feature: Some(kuvo_telemetry::catalog::Feature::WorkQueueAdded),
                });
                answer
            }
            Self::Replay(answer) => answer,
        }
    }
}

struct LinkedIssue {
    source: Value,
    title: String,
    body: String,
    state: String,
    source_key: String,
}

impl LinkedIssue {
    fn display(&self) -> &str {
        self.source["ref"]
            .as_str()
            .expect("canonical GitHub reference")
    }
}

impl Writer {
    async fn issue_for(
        &self,
        given: &Value,
        owner: &str,
        except: Option<&str>,
    ) -> Result<LinkedIssue, Refusal> {
        let issue = given.as_str().and_then(|reference| self.refs.issue(reference))
            .ok_or_else(|| bad("Give the issue or pull request (issue) as gh:owner/repo#12, or its address on github.com."))?;
        let preflight = self.clone();
        let original = issue.key();
        let queue = owner.to_owned();
        let except_id = except.map(str::to_owned);
        blocking(move || {
            let all = preflight.store.shared_items()?;
            Ok(preflight.refuse_issue(&all, &original, None, &queue, except_id.as_deref()))
        })
        .await??;
        let (seen, body) = self
            .reads
            .github
            .read_issue(&issue, self.computer_words().0)
            .await
            .map_err(bad)?;
        let canonical = seen["url"]
            .as_str()
            .and_then(|url| self.refs.issue(url))
            .unwrap_or(issue);
        let source_key = canonical.key();
        let reference = format!(
            "gh:{}/{}#{}",
            canonical.owner, canonical.repo, canonical.number
        );
        let title = seen["title"]
            .as_str()
            .expect("GitHub issue title")
            .to_owned();
        let state = seen["state"].as_str().unwrap_or_default().to_owned();
        let source = json!({"kind":seen["kind"],"ref":reference,"url":seen["url"],"host":"github.com","id":seen["id"]});
        Ok(LinkedIssue {
            source,
            title,
            body,
            state,
            source_key,
        })
    }

    fn attach_issue(
        &self,
        item: &Item,
        issue: &LinkedIssue,
        who: &Value,
        now: i64,
    ) -> Result<Value, Refusal> {
        let mut row = Value::Object((*item.saved).clone());
        let display = read::item_name(&row);
        if let Some(source) = item.source() {
            return Err(bad(format!(
                "{display} is {} already: one item is one issue or pull request.",
                source["ref"].as_str().unwrap_or_default()
            )));
        }
        if status::closed(&item.status) {
            return Err(bad(format!(
                "{display} is {}: give it an open status first (status), or add the issue as an item of its own (queue_add with issue).",
                status_name(&item.status)
            )));
        }
        let before = item.body.trim();
        row["source"] = issue.source.clone();
        let title = limit(&plain_name(&issue.title), 200);
        if !title.is_empty() {
            row["title"] = title.into();
        }
        if !issue.body.trim().is_empty() {
            row["body"] = limit(&issue.body, 100_000).into();
            if !before.is_empty() {
                let text = limit(
                    &format!(
                        "What it said before it was {}:\n\n{before}",
                        issue.display()
                    ),
                    20_000,
                );
                super::append_note(&mut row, json!({"at":now,"by":who,"text":text}));
            }
        }
        Ok(row)
    }
}

pub(super) fn actor(caller: &ActiveTool) -> Value {
    json!({"session":caller.root,"name":caller.name.as_deref().unwrap_or("An agent")})
}

pub(super) fn status_name(status: &str) -> &str {
    STATUSES
        .iter()
        .find(|known| known.id == status)
        .map_or(status, |known| known.name)
}

fn seen_words(state: &str) -> &str {
    match state {
        "draft" => "a draft",
        "completed" => "closed",
        "not_planned" => "closed as not planned",
        "closed" => "closed without merging",
        other => other,
    }
}

async fn refusal_message(reply: kuvo_server::Reply) -> String {
    refusal_value(reply).await["message"]
        .as_str()
        .unwrap_or("The Work Queue couldn't do that.")
        .to_owned()
}

async fn refusal_value(reply: kuvo_server::Reply) -> Value {
    use http_body_util::BodyExt;
    reply
        .body
        .collect()
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<Value>(&body.to_bytes()).ok())
        .unwrap_or_else(|| json!({"message":"The Work Queue couldn't do that."}))
}

pub(super) fn refused(text: impl Into<String>) -> Value {
    json!({"text":text.into(),"isError":true})
}

pub(super) fn said(text: impl Into<String>) -> Value {
    json!({"text":text.into(),"isError":false})
}

/// A tool's answer, saying what links it set too.
fn with_links(mut answer: Value, linked: &str) -> Value {
    if !linked.is_empty()
        && let Some(text) = answer["text"].as_str()
    {
        answer["text"] = format!("{text} It's {linked} now.").into();
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    /// Bots write these names into their memory and skills.
    #[test]
    fn the_tools_have_one_way_to_write_names_and_name_only_what_exists() {
        fn arguments(schema: &Value, found: &mut Vec<String>) {
            match schema {
                Value::Object(fields) => {
                    found.extend(schema["properties"].as_object().into_iter().flatten().map(|(name, _)| name.clone()));
                    fields.values().for_each(|field| arguments(field, found));
                }
                Value::Array(items) => items.iter().for_each(|item| arguments(item, found)),
                _ => {}
            }
        }
        let home = tempfile::tempdir().unwrap();
        let offered = definitions::offered(home.path());
        let tools = offered["tools"].as_array().unwrap();
        let mut known: Vec<String> = tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect();
        assert!(known.len() > 5);
        let mut names = Vec::new();
        arguments(&offered, &mut names);
        for name in &names {
            assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{name}");
        }
        known.extend(names);
        for word in offered.to_string().split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            let names = word.contains('_') && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
            assert!(!names || known.iter().any(|name| name == word), "{word} doesn't exist");
        }
    }

    async fn capture() -> (Arc<Mutex<Vec<Value>>>, String) {
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/analytics/v1/batch", listener.local_addr().unwrap().port());
        let kept = events.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let mut buffer = [0u8; 8192];
                    let body = loop {
                        let Ok(read) = stream.read(&mut buffer).await else { return };
                        if read == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buffer[..read]);
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length: usize = head
                                .lines()
                                .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap()))
                                .unwrap_or(0);
                            if body.len() >= length {
                                break body[..length].to_owned();
                            }
                        }
                    };
                    let batch: Value = serde_json::from_str(&body).unwrap();
                    if let Some(list) = batch["events"].as_array() {
                        kept.lock().unwrap().extend(list.iter().cloned());
                    }
                    let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
                });
            }
        });
        (events, url)
    }

    #[tokio::test]
    async fn an_issue_add_replay_does_not_record_feature_use_again() {
        let (events, url) = capture().await;
        let dir = tempfile::tempdir().unwrap();
        let config = kuvo_telemetry::Config::from_env("0.8.1", move |name| match name {
            "KUVO_TEST_ANALYTICS_URL" => Some(url.clone()),
            "KUVO_TEST_ANALYTICS_BATCH_MS" => Some("0".into()),
            _ => None,
        });
        let (analytics, _) = kuvo_telemetry::Analytics::start(dir.path().join("analytics"), config);
        analytics.change(None, true).await.unwrap();
        analytics.install();
        let added = || {
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| {
                    event["name"] == "feature_used"
                        && event["properties"]["feature"] == "work_queue_added"
                })
                .count()
        };
        let answer = json!({"text":"Added gh:o/r#1 \"Title\" (open on GitHub) as Todo.","isError":false});
        assert_eq!(
            IssueAdd::Replay(answer.clone()).finished(),
            answer.clone()
        );
        analytics.flush().await;
        assert_eq!(added(), 0);
        assert_eq!(
            IssueAdd::New(answer.clone()).finished(),
            answer
        );
        analytics.flush().await;
        assert_eq!(added(), 1);
    }
}
